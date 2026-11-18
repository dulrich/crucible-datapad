//! The mark-read outbox: toggle rule, versioned flush settle.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::logf;
use crate::net::lock;

// ---- outbox ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    value: bool,
    /// Bumped on every toggle (process-unique); a flush removes the entry only if unchanged.
    version: u64,
    inflight: bool,
}

/// How the exporter answered one mark write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 2xx: the vault holds the value.
    Sent,
    /// 404: the item left the exported set; nothing to retry.
    Gone,
    /// 409 / 502 / 503 / other / network error: retried next window.
    Kept(String),
}

pub fn outcome(r: &Result<u16, String>) -> Outcome {
    match r {
        Ok(c) if (200..300).contains(c) => Outcome::Sent,
        Ok(404) => Outcome::Gone,
        Ok(c) => Outcome::Kept(format!("status {c}")),
        Err(e) => Outcome::Kept(e.clone()),
    }
}

/// Queued mark-read writes, persisted as `{ "<id>": bool }` (latest value per id), plus the ids the
/// exporter confirmed `true` this session (memory only, hidden until an index no longer lists them).
#[derive(Debug)]
pub struct Outbox {
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
    confirmed: HashSet<String>,
    next: u64,
}

impl Outbox {
    pub fn empty(path: &Path) -> Outbox {
        Outbox {
            path: path.to_path_buf(),
            entries: BTreeMap::new(),
            confirmed: HashSet::new(),
            next: 0,
        }
    }

    /// Load `path`; missing is empty and silent, malformed is empty plus a message for the log.
    pub fn load(path: &Path) -> (Outbox, Option<String>) {
        let mut o = Outbox::empty(path);
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (o, None),
            Err(e) => return (o, Some(format!("{}: {e}", path.display()))),
        };
        match serde_json::from_str::<BTreeMap<String, bool>>(&text) {
            Ok(m) => {
                for (id, value) in m {
                    o.next += 1;
                    o.entries.insert(
                        id,
                        Entry {
                            value,
                            version: o.next,
                            inflight: false,
                        },
                    );
                }
                (o, None)
            }
            Err(e) => (o, Some(format!("{}: malformed: {e}", path.display()))),
        }
    }

    /// Atomic save (tmp + fsync + rename) of `{ "<id>": bool }`.
    pub fn save(&self) -> Result<(), String> {
        // Refused (handed back): a silent `Ok`, nothing written.
        crate::lifecycle::guarded_write(|| {
            let m: BTreeMap<&str, bool> = self
                .entries
                .iter()
                .map(|(k, e)| (k.as_str(), e.value))
                .collect();
            let body = serde_json::to_string(&m).map_err(|e| e.to_string())? + "\n";
            feeds::cache::write_atomic(&self.path, body.as_bytes())
                .map_err(|e| format!("write {}: {e}", self.path.display()))
        })
        .unwrap_or(Ok(()))
    }

    /// The device's view of the mark: the queued value, else the confirmed state.
    pub fn marked(&self, id: &str) -> bool {
        self.entries
            .get(id)
            .map_or_else(|| self.confirmed.contains(id), |e| e.value)
    }

    /// Ids hidden from the index: outbox `true` ∪ confirmed `true` (minus queued `false`).
    pub fn read_set(&self) -> HashSet<String> {
        let mut s: HashSet<String> = self
            .confirmed
            .iter()
            .filter(|id| self.entries.get(*id).is_none_or(|e| e.value))
            .cloned()
            .collect();
        s.extend(
            self.entries
                .iter()
                .filter(|(_, e)| e.value)
                .map(|(k, _)| k.clone()),
        );
        s
    }

    /// Flip the mark of `id`; returns the new mark. Going back to what the exporter already has
    /// (confirmed state) with nothing in flight drops the entry instead of queueing a write.
    pub fn toggle(&mut self, id: &str) -> bool {
        let new = !self.marked(id);
        let base = self.confirmed.contains(id);
        self.next += 1;
        let version = self.next;
        match self.entries.get_mut(id) {
            Some(e) if !e.inflight && new == base => {
                self.entries.remove(id);
            }
            Some(e) => {
                e.value = new;
                e.version = version;
            }
            None => {
                self.entries.insert(
                    id.to_string(),
                    Entry {
                        value: new,
                        version,
                        inflight: false,
                    },
                );
            }
        }
        new
    }

    /// Entries not already being sent.
    pub fn pending(&self) -> bool {
        self.entries.values().any(|e| !e.inflight)
    }

    /// `(id, value, version)` of every entry not in flight, now marked in flight.
    pub fn snapshot(&mut self) -> Vec<(String, bool, u64)> {
        self.entries
            .iter_mut()
            .filter(|(_, e)| !e.inflight)
            .map(|(k, e)| {
                e.inflight = true;
                (k.clone(), e.value, e.version)
            })
            .collect()
    }

    /// Apply the answer to a write of `(id, value, version)`. The entry is removed on Sent/Gone only
    /// if its version is still the sent one (a toggle during the write survives, audit E2).
    pub fn settle(&mut self, id: &str, value: bool, version: u64, o: &Outcome) {
        match o {
            Outcome::Sent if value => {
                self.confirmed.insert(id.to_string());
            }
            Outcome::Sent | Outcome::Gone => {
                self.confirmed.remove(id);
            }
            Outcome::Kept(_) => {}
        }
        let done = !matches!(o, Outcome::Kept(_));
        if let Some(e) = self.entries.get_mut(id) {
            e.inflight = false;
            if done && e.version == version {
                self.entries.remove(id);
            }
        }
    }

    /// A fetched index lists `listed`: confirmed ids it no longer lists are dropped.
    pub fn prune_confirmed(&mut self, listed: &HashSet<String>) {
        self.confirmed.retain(|id| listed.contains(id));
    }
}

/// Send every pending entry (lock released during each request), settle, persist. Returns the
/// number of writes attempted. Stop is checked between requests; unsent entries stay queued.
pub fn flush(
    outbox: &Mutex<Outbox>,
    post: &mut dyn FnMut(&str, bool) -> Result<u16, String>,
    stop: &AtomicBool,
) -> usize {
    let snap = lock(outbox).snapshot();
    let mut n = 0;
    for (id, value, version) in snap {
        let o = if stop.load(Ordering::SeqCst) {
            Outcome::Kept("stopping".into())
        } else {
            n += 1;
            let r = post(&id, value);
            let o = outcome(&r);
            logf!("net: flush {id} read={value}: {o:?}");
            o
        };
        lock(outbox).settle(&id, value, version, &o);
    }
    if n > 0 {
        if let Err(e) = lock(outbox).save() {
            logf!("net: outbox save: {e}");
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::test_support::tmp;

    #[test]
    fn outbox_toggle_persist_round_trip() {
        let d = tmp("outbox");
        let p = d.join("outbox.json");
        let (mut o, e) = Outbox::load(&p);
        assert!(e.is_none(), "missing file is silent");
        assert!(o.toggle("a"));
        assert!(o.toggle("b"));
        assert!(!o.toggle("b"), "unsent unmark");
        o.save().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":true}\n");
        let (o2, _) = Outbox::load(&p);
        assert_eq!(o2.read_set(), HashSet::from(["a".to_string()]));
        assert!(o2.marked("a") && !o2.marked("b"));
        std::fs::write(&p, "nope").unwrap();
        let (o3, e) = Outbox::load(&p);
        assert!(e.is_some() && o3.read_set().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unmark_after_confirm_queues_false() {
        let d = tmp("confirm");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        lock(&m).toggle("a");
        let stop = AtomicBool::new(false);
        flush(&m, &mut |_, _| Ok(200), &stop);
        assert!(lock(&m).read_set().contains("a"), "confirmed stays hidden");
        assert!(!lock(&m).pending());
        assert!(!lock(&m).toggle("a"));
        assert!(lock(&m).pending(), "unmark of a sent mark is a false write");
        assert!(lock(&m).read_set().is_empty());
        lock(&m).prune_confirmed(&HashSet::new());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn flush_outcomes() {
        let d = tmp("outcomes");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        for id in ["ok", "gone", "held", "bad", "err", "off"] {
            lock(&m).toggle(id);
        }
        let stop = AtomicBool::new(false);
        let n = flush(
            &m,
            &mut |id, _| match id {
                "ok" => Ok(200),
                "gone" => Ok(404),
                "held" => Ok(409),
                "bad" => Ok(502),
                "off" => Ok(503),
                _ => Err("connect refused".into()),
            },
            &stop,
        );
        assert_eq!(n, 6);
        let o = lock(&m);
        let left: Vec<&String> = o.entries.keys().collect();
        assert_eq!(left, ["bad", "err", "held", "off"]);
        assert!(o.pending(), "kept entries are no longer in flight");
        assert!(o.confirmed.contains("ok") && !o.confirmed.contains("gone"));
        let saved = std::fs::read_to_string(d.join("o.json")).unwrap();
        assert_eq!(
            saved,
            "{\"bad\":true,\"err\":true,\"held\":true,\"off\":true}\n"
        );
        drop(o);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Audit E2: a toggle while the write is in flight survives the 200 and is sent next window.
    #[test]
    fn toggle_during_inflight_write_survives() {
        let d = tmp("e2");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        lock(&m).toggle("a");
        let stop = AtomicBool::new(false);
        flush(
            &m,
            &mut |id, v| {
                assert!(v);
                assert!(!lock(&m).toggle(id), "user unmarks mid-request");
                Ok(200)
            },
            &stop,
        );
        let o = lock(&m);
        assert_eq!(
            o.entries.get("a").map(|e| (e.value, e.inflight)),
            Some((false, false)),
            "the newer false is still queued"
        );
        assert!(!o.marked("a") && o.read_set().is_empty());
        drop(o);
        let mut sent = Vec::new();
        flush(
            &m,
            &mut |id, v| {
                sent.push((id.to_string(), v));
                Ok(200)
            },
            &stop,
        );
        assert_eq!(sent, [("a".to_string(), false)]);
        assert!(lock(&m).entries.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
