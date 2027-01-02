//! The open transaction (staging, then swap) and the LRU eviction that follows it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use feeds::cache::write_atomic;
use feeds::models::{valid_item_id, Book, BookFile, BookPath, BookSection};

use super::gate::{in_use, lru_lock, step};
use super::{dir_bytes, valid_rev, BookStore, Get, GetErr, BOOKS_CAP, MAX_SECTIONS};
use crate::logf;

/// What one rev transaction achieved.
#[derive(Debug, PartialEq, Eq)]
enum Txn {
    Done,
    /// A member answered 404: the index's rev is no longer served.
    Stale,
    Failed(String),
}

impl BookStore {
    // ---- the open transaction ----

    /// User open of book `id`: make the index's rev complete on disk (staging, then swap). Returns
    /// whether a complete rev is readable afterwards (possibly the old one). Runs inside one
    /// Wi-Fi window. A 404 on a member looks the book up once and retries if the rev moved.
    pub fn open(&self, id: &str, get: Get, stop: &AtomicBool) -> bool {
        self.open_capped(id, get, stop, BOOKS_CAP)
    }

    pub(super) fn open_capped(&self, id: &str, get: Get, stop: &AtomicBool, cap: u64) -> bool {
        if !valid_item_id(id) {
            logf!("books: refusing id {id:?}");
            return false;
        }
        let Some(mut rev) = self.index_rev(id) else {
            return self.load_book(id).is_some();
        };
        for attempt in 0..2 {
            if !valid_rev(&rev) {
                break;
            }
            if self.is_complete(id, &rev) {
                self.touch_quiet(id);
                return true;
            }
            match self.fetch_rev(id, &rev, get, stop) {
                Txn::Done => {
                    logf!("books: {id} rev {rev}: complete");
                    self.touch_quiet(id);
                    self.finish_swap(id, &rev, cap);
                    return true;
                }
                Txn::Stale => {
                    self.mark_stale();
                    if attempt == 0 {
                        if let Some(r) = self.lookup_newer(id, &rev, get, stop) {
                            rev = r;
                            continue;
                        }
                    }
                    break;
                }
                Txn::Failed(e) => {
                    logf!("books: {id} rev {rev}: {e}");
                    break;
                }
            }
        }
        let ok = self.load_book(id).is_some();
        if ok {
            self.touch_quiet(id);
        }
        ok
    }

    fn drop_staging(&self, id: &str, rev: &str) {
        let p = self.staging_dir(id, rev);
        let _ = step(|| match std::fs::remove_dir_all(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        });
    }

    fn fetch_rev(&self, id: &str, rev: &str, get: Get, stop: &AtomicBool) -> Txn {
        let stage = self.staging_dir(id, rev);
        let book_dir = self.book_dir(id);
        // Leftover staging of any rev (an earlier cancelled open) goes first.
        if let Err(e) = step(|| {
            if let Ok(rd) = std::fs::read_dir(&book_dir) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with(".staging-") {
                        std::fs::remove_dir_all(e.path())?;
                    }
                }
            }
            std::fs::create_dir_all(&stage)
        }) {
            return Txn::Failed(e);
        }
        match self.fill_staging(id, rev, &stage, get, stop) {
            Txn::Done => {}
            other => {
                self.drop_staging(id, rev);
                return other;
            }
        }
        // Swap: staging -> <rev>/, then `current` (two steps; `current` last makes it complete).
        let dest = self.rev_dir(id, rev);
        let cur = book_dir.join("current");
        let sw = step(|| {
            if dest.exists() {
                std::fs::remove_dir_all(&dest)?;
            }
            std::fs::rename(&stage, &dest)
        })
        .and_then(|()| step(|| write_atomic(&cur, rev.as_bytes())));
        match sw {
            Ok(()) => Txn::Done,
            Err(e) => {
                self.drop_staging(id, rev);
                Txn::Failed(e)
            }
        }
    }

    fn fill_staging(&self, id: &str, rev: &str, stage: &Path, get: Get, stop: &AtomicBool) -> Txn {
        let fetch = |get: Get, file: BookFile| -> Result<Vec<u8>, Txn> {
            let path = BookPath { id, rev, file }.route();
            if stop.load(Ordering::SeqCst) {
                return Err(Txn::Failed("cancelled".into()));
            }
            get(&path).map_err(|e| match e {
                GetErr::NotFound => Txn::Stale,
                GetErr::Unavailable => Txn::Failed(format!("{path}: unavailable")),
                GetErr::Other(s) => Txn::Failed(format!("{path}: {s}")),
            })
        };
        let body = match fetch(get, BookFile::Manifest) {
            Ok(b) => b,
            Err(t) => return t,
        };
        let Ok(book) = serde_json::from_slice::<Book>(&body) else {
            return Txn::Failed("book.json: malformed".into());
        };
        if book.id != id || book.rev != rev || book.sections.len() > MAX_SECTIONS {
            return Txn::Failed("book.json: id/rev mismatch".into());
        }
        if let Err(e) = step(|| std::fs::write(stage.join(BookFile::Manifest.to_string()), &body)) {
            return Txn::Failed(e);
        }
        for n in (0u32..).take(book.sections.len()) {
            let file = BookFile::Section(n);
            let body = match fetch(get, file) {
                Ok(b) => b,
                Err(t) => return t,
            };
            match serde_json::from_slice::<BookSection>(&body) {
                Ok(s) if s.index == n => {}
                _ => return Txn::Failed(format!("{file}: malformed")),
            }
            if let Err(e) = step(|| std::fs::write(stage.join(file.to_string()), &body)) {
                return Txn::Failed(e);
            }
        }
        Txn::Done
    }

    /// After a swap: delete the book's superseded revs, then evict whole books over the cap.
    fn finish_swap(&self, id: &str, rev: &str, cap: u64) {
        let pinned = in_use();
        let dir = self.book_dir(id);
        let _ = step(|| {
            for e in std::fs::read_dir(&dir)?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let keep = name == rev
                    || name == "current"
                    || pinned
                        .as_ref()
                        .is_some_and(|(pi, pr)| pi == id && *pr == name);
                if !keep && e.path().is_dir() {
                    std::fs::remove_dir_all(e.path())?;
                }
            }
            Ok(())
        });
        self.evict(cap, id);
    }

    /// Evict whole books, oldest last-use first, until the store is within `cap` bytes. Never
    /// `keep` (the book just opened) nor the pinned book. Returns the evicted ids.
    pub fn evict(&self, cap: u64, keep: &str) -> Vec<String> {
        let mut gone = Vec::new();
        let lru = self.lru();
        let pinned = in_use().map(|(i, _)| i);
        while dir_bytes(&self.root) > cap {
            let Ok(rd) = std::fs::read_dir(&self.root) else {
                break;
            };
            let victim = rd
                .flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n != keep && pinned.as_deref() != Some(n.as_str()))
                .min_by_key(|n| (lru.get(n).copied().unwrap_or(0), n.clone()));
            let Some(v) = victim else {
                break;
            };
            let p = self.book_dir(&v);
            if step(|| std::fs::remove_dir_all(&p)).is_err() {
                break;
            }
            logf!("books: evicted {v}");
            gone.push(v);
        }
        if !gone.is_empty() {
            let _l = lru_lock();
            let mut m = self.lru();
            m.retain(|k, _| !gone.contains(k));
            let body = serde_json::to_vec(&m).unwrap_or_default();
            let _ = step(|| write_atomic(&self.root.join("lru.json"), &body));
        }
        gone
    }
}
