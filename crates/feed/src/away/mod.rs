//! Away-screen assets: the gallery (host images encoded to panel-sized 16-gray PGMs in both
//! orientations, cached by file stamp) and quotes extracted from the vault's 3-2-1 notes.
//! Built off the request path by [`run_builder`]; served by `http` from an [`AwaySlot`].

use crate::bundle::{encode_pgm_with, item_id, item_rev, EncodeOpts, Fit};
use crate::manifest::DEFAULT_CROP;
pub use crate::manifest::{read_manifest, GALLERY_MANIFEST};
use crate::timeutil::{local_day, local_utc_offset};
use crate::util::{stamp, Stamp};
use feeds::models::{AwayIndex, GalleryEntry, Orientation, Quote};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod gallery;
mod quotes;

pub use gallery::{
    build_gallery, encode_for, encode_landscape, gallery_files, pgm_header, rotate_pgm,
    GalleryCache, MAX_GALLERY, MAX_GALLERY_BYTES,
};
pub use quotes::{dedupe_key, quote_window, vault_quotes, QuoteScan};

/// Default `--quote-window`: 0 = serve the whole merged pool, so the device's persisted rotation
/// cycles every quote; `--quote-window N` still caps the daily window (the operational fallback if
/// the pool nears the device's body limit).
pub const DEFAULT_QUOTE_WINDOW: usize = 0;

/// How often the away builder rebuilds (gallery stamps + quote notes; cheap when unchanged).
pub const AWAY_POLL: Duration = Duration::from_secs(60);

/// PGM bytes per `(gallery id, orientation)`.
pub type AwayImages = HashMap<(String, Orientation), Arc<Vec<u8>>>;

/// A built away snapshot: the index JSON and the PGM bytes per `(id, orientation)`.
#[derive(Debug, Default)]
pub struct Away {
    pub index: AwayIndex,
    pub index_json: String,
    pub images: AwayImages,
}

impl Away {
    pub fn image(&self, id: &str, o: Orientation) -> Option<&Arc<Vec<u8>>> {
        self.images.get(&(id.to_string(), o))
    }
}

/// The away snapshot requests are answered from (`None` until the first build: 503).
pub type AwaySlot = Arc<Mutex<Option<Arc<Away>>>>;

fn assemble(gallery: Vec<GalleryEntry>, quotes: Vec<Quote>, images: AwayImages) -> Away {
    let index = AwayIndex { gallery, quotes };
    let index_json = serde_json::to_string(&index).unwrap_or_else(|e| {
        eprintln!("datapad-feed: away index encode: {e}");
        "{}".into()
    });
    Away {
        index,
        index_json,
        images,
    }
}

/// The away build rounds: the gallery is rebuilt every round; the quotes are the vault's, except
/// that a round with no vault, or a scan with zero quotes, keeps the previously published quotes
/// (logged once on the transition). Logs a line on the first round and whenever the published
/// index changes, not every round.
pub struct AwayBuilder {
    gallery_dir: PathBuf,
    cache: GalleryCache,
    prev: Option<Arc<Away>>,
    stale: bool,
    quote_window: usize,
    /// The day's window as dedupe keys, pinned at its first pick (in memory only).
    pinned: Option<(i64, Vec<String>)>,
}

impl AwayBuilder {
    pub fn new(gallery_dir: PathBuf) -> AwayBuilder {
        AwayBuilder {
            gallery_dir,
            cache: GalleryCache::default(),
            prev: None,
            stale: false,
            quote_window: DEFAULT_QUOTE_WINDOW,
            pinned: None,
        }
    }

    /// Serves `n` quotes per day from the pool (0 = all).
    pub fn with_quote_window(mut self, n: usize) -> AwayBuilder {
        self.quote_window = n;
        self
    }

    /// The window served on `day` from `pool`. The first pick of a day ([`quote_window`]) is
    /// pinned by dedupe key; later rounds that day re-resolve those keys against the new pool,
    /// so notes only being added never move it (even a window that wraps the pool's end). A
    /// pinned quote gone from the pool (removed or its text changed) re-picks; a new day picks
    /// anew. Nothing persists: a restart may pick a different window for the same day.
    fn window(&mut self, pool: &[Quote], day: i64) -> Vec<Quote> {
        let n = self.quote_window;
        if n == 0 || n >= pool.len() {
            self.pinned = None;
            return pool.to_vec();
        }
        if let Some((_, keys)) = self.pinned.as_ref().filter(|(d, _)| *d == day) {
            let by_key: HashMap<String, &Quote> =
                pool.iter().map(|q| (dedupe_key(&q.text), q)).collect();
            let kept: Vec<Quote> = keys
                .iter()
                .filter_map(|k| by_key.get(k).map(|q| (*q).clone()))
                .collect();
            if kept.len() == keys.len() {
                return kept;
            }
        }
        let w = quote_window(pool, n, day);
        self.pinned = Some((day, w.iter().map(|q| dedupe_key(&q.text)).collect()));
        w
    }

    /// One round on the host's current local day; returns the snapshot to publish.
    pub fn step(&mut self, vault: Option<&Path>) -> Arc<Away> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.step_on(vault, local_day(now, local_utc_offset(now)))
    }

    /// One round for local day number `day` (the quote window's rotation).
    pub fn step_on(&mut self, vault: Option<&Path>, day: i64) -> Arc<Away> {
        let (gallery, images) = build_gallery(&self.gallery_dir, &mut self.cache);
        let scan = vault.map(vault_quotes);
        let prev_quotes = self.prev.as_ref().map_or(0, |p| p.index.quotes.len());
        let scan_empty = scan.as_ref().is_none_or(|s| s.quotes.is_empty());
        let keep = scan_empty && prev_quotes > 0;
        if keep && !self.stale {
            eprintln!(
                "datapad-feed: quotes: {} this round; keeping the previous {prev_quotes}",
                if vault.is_none() {
                    "no vault"
                } else {
                    "0 found"
                }
            );
        }
        self.stale = keep;
        let quotes = match (&scan, keep, &self.prev) {
            (_, true, Some(p)) => p.index.quotes.clone(),
            (Some(s), ..) => self.window(&s.quotes, day),
            _ => Vec::new(),
        };
        let served = quotes.len();
        let a = assemble(gallery, quotes, images);
        let changed = self
            .prev
            .as_ref()
            .is_none_or(|p| p.index_json != a.index_json);
        if changed {
            if let Some(s) = scan.as_ref().filter(|_| !keep) {
                eprintln!(
                    "datapad-feed: quotes: {} in pool, {} served, {} skipped from {} notes",
                    s.quotes.len(),
                    served,
                    s.skipped,
                    s.notes
                );
            }
            eprintln!(
                "datapad-feed: away rebuilt: {} gallery ({} reused, {} encoded), {} quotes",
                a.index.gallery.len(),
                self.cache.reused,
                self.cache.encoded,
                a.index.quotes.len()
            );
        }
        let a = Arc::new(a);
        self.prev = Some(a.clone());
        a
    }
}

/// The away builder loop (its own thread; never returns): rebuilds every `every`, resolving
/// the vault with `vault` (e.g. `--vault`, else the cv daemon's root; `None` = no quotes this
/// round, the previous ones are kept). The gallery half never depends on the daemon.
pub fn run_builder(
    gallery_dir: PathBuf,
    mut vault: impl FnMut() -> Option<PathBuf>,
    slot: AwaySlot,
    every: Duration,
    quote_window: usize,
) {
    let mut builder = AwayBuilder::new(gallery_dir).with_quote_window(quote_window);
    loop {
        let v = vault();
        let a = builder.step(v.as_deref());
        if let Ok(mut s) = slot.lock() {
            *s = Some(a);
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod testkit;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use testkit::*;

    #[test]
    fn builder_keeps_last_good_quotes_but_rebuilds_the_gallery() {
        let d = tmp("keep");
        let (g, v) = (d.join("g"), d.join("v"));
        fs::create_dir_all(&g).unwrap();
        fs::create_dir_all(v.join("daily/day/2026-01-01")).unwrap();
        fs::write(v.join("daily/day/2026-01-01/3-2-1 N.md"), NOTE).unwrap();
        let empty = d.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let mut b = AwayBuilder::new(g.clone());
        let first = b.step(Some(&v));
        assert_eq!(first.index.quotes.len(), 3);
        fs::write(g.join("a.pgm"), pgm(1072, 1448)).unwrap();
        assess_all(&g, &["a.pgm"]);
        // vault unresolved: quotes kept, gallery rebuilt
        let r = b.step(None);
        assert_eq!(r.index.quotes, first.index.quotes);
        assert_eq!(r.index.gallery.len(), 1);
        // scan yields zero quotes: kept again
        assert_eq!(b.step(Some(&empty)).index.quotes, first.index.quotes);
        // a vault with quotes again replaces them
        fs::write(
            v.join("daily/day/2026-01-01/3-2-1 N.md"),
            "## 2 QUOTES FROM OTHERS\n\nI.\n\n**Z** on z:\n\n“Fresh.”\n",
        )
        .unwrap();
        let r = b.step(Some(&v));
        assert_eq!(r.index.quotes.len(), 1);
        assert_eq!(r.index.quotes[0].who, "Z");
        // the window rotates by day and keeps the previous windowed list when a scan is empty
        let many: String = (0..6)
            .map(|i| format!("I.\n\n**W{i}** on x:\n\n“q{i}”\n\n"))
            .collect();
        fs::write(
            v.join("daily/day/2026-01-01/3-2-1 N.md"),
            format!("## 2 QUOTES FROM OTHERS\n\n{many}"),
        )
        .unwrap();
        let mut w = AwayBuilder::new(g.clone()).with_quote_window(2);
        let whos =
            |a: &Away| -> Vec<String> { a.index.quotes.iter().map(|q| q.who.clone()).collect() };
        assert_eq!(whos(&w.step_on(Some(&v), 0)), ["W0", "W1"]);
        assert_eq!(whos(&w.step_on(Some(&v), 0)), ["W0", "W1"]);
        assert_eq!(whos(&w.step_on(Some(&v), 1)), ["W2", "W3"]);
        assert_eq!(whos(&w.step_on(Some(&empty), 2)), ["W2", "W3"]);
        // never any quotes: stays empty
        assert!(AwayBuilder::new(g).step(None).index.quotes.is_empty());
    }

    #[test]
    fn window_holds_through_a_day_as_notes_are_added_then_moves_next_day() {
        let d = tmp("pin");
        let (g, v) = (d.join("g"), d.join("v"));
        fs::create_dir_all(&g).unwrap();
        let note =
            |i: usize| format!("## 2 QUOTES FROM OTHERS\n\nI.\n\n**W{i}** on x:\n\n“q{i}”\n");
        for i in 0..5 {
            let p = v.join(format!("daily/day/2026-01-0{}", i + 1));
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("3-2-1 N.md"), note(i)).unwrap();
        }
        let whos =
            |a: &Away| -> Vec<String> { a.index.quotes.iter().map(|q| q.who.clone()).collect() };
        let mut b = AwayBuilder::new(g).with_quote_window(3);
        // pool newest first: W4 W3 W2 W1 W0; day 1 starts at 3: wraps the end
        let first = whos(&b.step_on(Some(&v), 1));
        assert_eq!(first, ["W1", "W0", "W4"]);
        let p = v.join("daily/day/2026-02-01");
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("3-2-1 N.md"), note(5)).unwrap();
        assert_eq!(
            whos(&b.step_on(Some(&v), 1)),
            first,
            "a newer note keeps the window"
        );
        assert_ne!(whos(&b.step_on(Some(&v), 2)), first, "a new day picks anew");
    }
}
