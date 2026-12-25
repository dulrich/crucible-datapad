//! The device book store (`/mnt/us/datapad/books/`) and the Bookshelf join.
//!
//! Layout (`root` = [`BOOKS_DIR`]; tests use temp dirs):
//! ```text
//! books/index.json              local BookIndex (lookup answers for the rows and stored books)
//! books/collections.json        cached BookCollections
//! books/index.stale             marker: a pinned rev answered 404, the index must be re-read
//! books/lru.json                { "<book id>": last-use epoch secs } (the eviction order)
//! books/<id>/current            small file naming the complete rev (written last)
//! books/<id>/<rev>/book.json    manifest
//! books/<id>/<rev>/<n>.json     section n
//! books/<id>/<rev>/img/<k>.pgm  section images (fetched per section, into the complete rev only)
//! books/<id>/.staging-<rev>/    an open transaction in flight
//! ```
//!
//! # WP-5's API (reads, no network)
//! [`BookStore::load_index`], [`BookStore::load_book`] (`(Book, rev)` of the current complete rev),
//! [`BookStore::load_section`], [`BookStore::load_section_images`], [`BookStore::is_complete`],
//! [`BookStore::touch`] (record a use for the LRU), [`set_in_use`] (pin the open `(id, rev)` so a
//! swap or eviction never deletes it), [`join`] (Bookshelf rows). Network work goes through the
//! worker jobs `Job::BookOpen` and `Job::BookImages`.
//!
//! # Writes and the USB hand-back
//! Every mutation (mkdir, file write, rename, remove) is one [`step`]: it holds [`STORE_GATE`] and
//! first runs through `lifecycle::guarded_write`, abandoning with an error (no further write) once handed back.
//! `lifecycle::mark_handback` takes the gate with a bounded wait ([`gate_wait`], 2 s) before writing
//! the marker, so an in-flight step finishes first; if the wait expires the marker is written anyway
//! and the next step's check abandons. The watchdog is a separate process and does not take the
//! gate: its restore fires only after a >120 s heartbeat stall, and the per-step check bounds the
//! exposure to the single step in flight. `Cache::with_write_guard` guards only `Cache::write_at`,
//! which is why the store does this itself.
//!
//! # LRU
//! Total store bytes are capped at [`BOOKS_CAP`]. Recency is `lru.json` (written on every open and
//! [`BookStore::touch`]); after a successful open/swap whole books are evicted oldest-last-use
//! first (a book missing from `lru.json` counts as oldest) until under the cap, never the book
//! just opened and never the pinned book. A book's superseded revs are deleted once its new rev is
//! current (the pinned rev stays until a later swap).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use feeds::cache::{now_secs, write_atomic};
use feeds::models::{
    book_lookup_path, valid_item_id, BlockKind, Book, BookCollections, BookIndex, BookIndexEntry,
    BookSection, BOOK_COLLECTIONS_PATH, BOOK_LOOKUP_MAX,
};

use crate::logf;

pub const BOOKS_DIR: &str = "/mnt/us/datapad/books/";
/// Total store size cap (`/mnt/us` has ~2.3 GB free).
pub const BOOKS_CAP: u64 = 256 * 1024 * 1024;
/// Sanity bound on a manifest's section count.
const MAX_SECTIONS: usize = 20_000;

mod gate;
#[cfg(test)]
pub(crate) mod test_support;

pub use crate::bookshelf::join;
pub use gate::{gate_wait, set_in_use};
use gate::{in_use, lru_lock, step};

// ---- fetch seam ----

/// Why a fetch gave nothing. `NotFound` (404) on a rev-pinned route means the rev is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetErr {
    NotFound,
    /// 503: the exporter's first scan is still running.
    Unavailable,
    Other(String),
}

/// `get(path)`: the body of exporter route `path` (relative, e.g. `books/<id>/<rev>/book.json`).
pub type Get<'a> = &'a mut dyn FnMut(&str) -> Result<Vec<u8>, GetErr>;

/// `<id>/<rev>/img/<k>.pgm` -> `k`, only for exactly this book's id and rev.
pub fn image_index(id: &str, rev: &str, src: &str) -> Option<u32> {
    let rest = src.strip_prefix(id)?.strip_prefix('/')?;
    let rest = rest.strip_prefix(rev)?.strip_prefix("/img/")?;
    let n = rest.strip_suffix(".pgm")?;
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// Valid `(src, k)` image pairs of a section (foreign srcs are logged and skipped).
fn section_images(id: &str, rev: &str, sec: &BookSection) -> Vec<(String, u32)> {
    let mut v: Vec<(String, u32)> = Vec::new();
    for b in &sec.blocks {
        if b.kind != BlockKind::Image {
            continue;
        }
        let Some(src) = b.src.as_deref() else {
            continue;
        };
        match image_index(id, rev, src) {
            Some(k) => {
                if !v.iter().any(|(_, j)| *j == k) {
                    v.push((src.to_string(), k));
                }
            }
            None => logf!("book {id}: refusing image src {src:?}"),
        }
    }
    v
}

fn valid_rev(rev: &str) -> bool {
    valid_item_id(rev)
}

/// What one rev transaction achieved.
#[derive(Debug, PartialEq, Eq)]
enum Txn {
    Done,
    /// A member answered 404: the index's rev is no longer served.
    Stale,
    Failed(String),
}

// ---- the index lookup ----

/// The ids a refresh asks for, each once, sorted: the rows (`None` = the present index's ids)
/// and the stored books.
fn wanted_ids(rows: Option<&[String]>, old: &BookIndex, stored: &[String]) -> Vec<String> {
    let mut ids: BTreeSet<String> = match rows {
        Some(r) => r.iter().cloned().collect(),
        None => old.books.iter().map(|b| b.id.clone()).collect(),
    };
    ids.extend(stored.iter().cloned());
    ids.into_iter().collect()
}

/// The new index: the answers, plus the old entry of every stored book they leave out.
fn merge_index(answers: Vec<BookIndexEntry>, old: BookIndex, stored: &[String]) -> BookIndex {
    let mut books = answers;
    let seen: HashSet<String> = books.iter().map(|b| b.id.clone()).collect();
    books.extend(
        old.books
            .into_iter()
            .filter(|b| stored.contains(&b.id) && !seen.contains(&b.id)),
    );
    BookIndex { books }
}

/// One lookup request (1 to [`BOOK_LOOKUP_MAX`] ids); `None` on a stop, error or malformed body.
fn lookup(ids: &[String], get: Get, stop: &AtomicBool) -> Option<Vec<BookIndexEntry>> {
    if stop.load(Ordering::SeqCst) {
        return None;
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    match get(&book_lookup_path(&refs)) {
        Ok(b) => match serde_json::from_slice::<BookIndex>(&b) {
            Ok(idx) => Some(idx.books),
            Err(_) => {
                logf!("books: lookup: malformed; keeping the previous index");
                None
            }
        },
        Err(e) => {
            logf!("books: lookup: {e:?}; keeping the previous index");
            None
        }
    }
}

// ---- the store ----

pub struct BookStore {
    root: PathBuf,
}

impl BookStore {
    pub fn new(root: impl Into<PathBuf>) -> BookStore {
        BookStore { root: root.into() }
    }

    fn book_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    fn rev_dir(&self, id: &str, rev: &str) -> PathBuf {
        self.book_dir(id).join(rev)
    }

    fn staging_dir(&self, id: &str, rev: &str) -> PathBuf {
        self.book_dir(id).join(format!(".staging-{rev}"))
    }

    fn current_rev(&self, id: &str) -> Option<String> {
        let s = std::fs::read_to_string(self.book_dir(id).join("current")).ok()?;
        let r = s.trim();
        valid_rev(r).then(|| r.to_string())
    }

    // ---- reads (WP-5) ----

    /// The cached index (`None` = never fetched).
    pub fn load_index(&self) -> Option<BookIndex> {
        let s = std::fs::read_to_string(self.root.join("index.json")).ok()?;
        serde_json::from_str(&s).ok()
    }

    /// The cached index is known stale (a 404 on a pinned rev); the next refresh re-reads it.
    pub fn index_stale(&self) -> bool {
        self.root.join("index.stale").exists()
    }

    /// The current complete rev's manifest with that rev.
    pub fn load_book(&self, id: &str) -> Option<(Book, String)> {
        if !valid_item_id(id) {
            return None;
        }
        let rev = self.current_rev(id)?;
        let s = std::fs::read_to_string(self.rev_dir(id, &rev).join("book.json")).ok()?;
        let b: Book = serde_json::from_str(&s).ok()?;
        (b.id == id && b.rev == rev).then_some((b, rev))
    }

    /// Section `n` of rev `rev` (any rev dir that is still on disk).
    pub fn load_section(&self, id: &str, rev: &str, n: u32) -> Option<BookSection> {
        if !valid_item_id(id) || !valid_rev(rev) {
            return None;
        }
        let s = std::fs::read_to_string(self.rev_dir(id, rev).join(format!("{n}.json"))).ok()?;
        let sec: BookSection = serde_json::from_str(&s).ok()?;
        (sec.index == n).then_some(sec)
    }

    /// The on-disk images of section `n`, keyed by `src` (raw PGM; same shape as
    /// `store::load_images`).
    pub fn load_section_images(&self, id: &str, rev: &str, n: u32) -> HashMap<String, Vec<u8>> {
        let Some(sec) = self.load_section(id, rev, n) else {
            return HashMap::new();
        };
        section_images(id, rev, &sec)
            .into_iter()
            .filter_map(|(src, k)| {
                let p = self.rev_dir(id, rev).join(format!("img/{k}.pgm"));
                let bytes = std::fs::read(p).ok()?;
                ui::parse_pgm(&bytes)?;
                Some((src, bytes))
            })
            .collect()
    }

    /// `rev` is the book's current, fully fetched rev.
    pub fn is_complete(&self, id: &str, rev: &str) -> bool {
        valid_item_id(id)
            && valid_rev(rev)
            && self.current_rev(id).as_deref() == Some(rev)
            && self.rev_dir(id, rev).join("book.json").is_file()
    }

    /// Record a use of `id` for the LRU (the main loop's call); logs the `lru.json` write's duration.
    pub fn touch(&self, id: &str) {
        let t = std::time::Instant::now();
        self.touch_quiet(id);
        logf!("books: lru touch in {} ms", t.elapsed().as_millis());
    }

    /// [`BookStore::touch`] without the log line (the net worker's calls).
    fn touch_quiet(&self, id: &str) {
        self.touch_at(id, now_secs());
    }

    pub fn touch_at(&self, id: &str, at: u64) {
        let _l = lru_lock();
        let mut m = self.lru();
        m.insert(id.to_string(), at);
        let body = serde_json::to_vec(&m).unwrap_or_default();
        let p = self.root.join("lru.json");
        let _ = step(|| {
            std::fs::create_dir_all(&self.root)?;
            write_atomic(&p, &body)
        });
    }

    fn lru(&self) -> HashMap<String, u64> {
        std::fs::read_to_string(self.root.join("lru.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    // ---- the index ----

    /// The cached `collections.json` (`None` = never fetched or unreadable).
    pub fn load_collections(&self) -> Option<BookCollections> {
        let s = std::fs::read_to_string(self.root.join("collections.json")).ok()?;
        serde_json::from_str(&s).ok()
    }

    /// Ids of the books with a complete rev on disk.
    fn stored_ids(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        rd.flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| {
                valid_item_id(id)
                    && self
                        .current_rev(id)
                        .is_some_and(|rev| self.is_complete(id, &rev))
            })
            .collect()
    }

    /// Re-read the local index by lookup: the ids of the `cc.db` rows (`rows`; `None` = never
    /// read, then those of the present index) and of the complete stored books. Every batch must
    /// succeed: any error, 404, 503, malformed body or stop keeps the previous index. A complete
    /// stored book the answers leave out keeps its old entry. `true` = a new index was stored; the
    /// collections are then fetched too (their failure keeps the old file).
    pub fn refresh_index(&self, rows: Option<&[String]>, get: Get, stop: &AtomicBool) -> bool {
        let old = self.load_index().unwrap_or_default();
        let stored = self.stored_ids();
        let ids = wanted_ids(rows, &old, &stored);
        let mut answers = Vec::new();
        for batch in ids.chunks(BOOK_LOOKUP_MAX) {
            match lookup(batch, get, stop) {
                Some(mut b) => answers.append(&mut b),
                None => return false,
            }
        }
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let idx = merge_index(answers, old, &stored);
        if let Err(e) = self.write_index(&idx) {
            logf!("books: index write: {e}");
            return false;
        }
        logf!("books: index: {} books", idx.books.len());
        self.refresh_collections(get, stop);
        true
    }

    /// Store `idx` and clear the stale mark.
    fn write_index(&self, idx: &BookIndex) -> Result<(), String> {
        let out = serde_json::to_vec(idx).unwrap_or_default();
        step(|| {
            std::fs::create_dir_all(&self.root)?;
            write_atomic(&self.root.join("index.json"), &out)?;
            match std::fs::remove_file(self.root.join("index.stale")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        })
    }

    fn refresh_collections(&self, get: Get, stop: &AtomicBool) {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let parsed = get(BOOK_COLLECTIONS_PATH)
            .map_err(|e| format!("{e:?}"))
            .and_then(|b| {
                serde_json::from_slice::<BookCollections>(&b).map_err(|_| "malformed".to_string())
            });
        let r = parsed.and_then(|c| {
            let out = serde_json::to_vec(&c).unwrap_or_default();
            step(|| {
                std::fs::create_dir_all(&self.root)?;
                write_atomic(&self.root.join("collections.json"), &out)
            })
        });
        if let Err(e) = r {
            logf!("books: collections: {e}; keeping the previous ones");
        }
    }

    /// Put `entry` into the local index, replacing the one with its id.
    pub fn upsert_entry(&self, entry: &BookIndexEntry) -> bool {
        let mut idx = self.load_index().unwrap_or_default();
        match idx.books.iter_mut().find(|b| b.id == entry.id) {
            Some(b) => *b = entry.clone(),
            None => idx.books.push(entry.clone()),
        }
        let out = serde_json::to_vec(&idx).unwrap_or_default();
        let r = step(|| {
            std::fs::create_dir_all(&self.root)?;
            write_atomic(&self.root.join("index.json"), &out)
        });
        if let Err(e) = &r {
            logf!("books: index write: {e}");
        }
        r.is_ok()
    }

    /// A pinned `rev` of `id` answered 404: look up that one book. A new rev replaces its entry
    /// (and clears the stale mark) and is returned; a left-out id changes nothing.
    fn lookup_newer(&self, id: &str, rev: &str, get: Get, stop: &AtomicBool) -> Option<String> {
        let entry = lookup(&[id.to_string()], get, stop)?
            .into_iter()
            .find(|b| b.id == id && b.rev != rev)?;
        if !self.upsert_entry(&entry) {
            return None;
        }
        let stale = self.root.join("index.stale");
        let _ = step(|| match std::fs::remove_file(&stale) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        });
        Some(entry.rev)
    }

    fn index_rev(&self, id: &str) -> Option<String> {
        self.load_index()?
            .books
            .into_iter()
            .find(|b| b.id == id)
            .map(|b| b.rev)
    }

    fn mark_stale(&self) {
        let _ = step(|| {
            std::fs::create_dir_all(&self.root)?;
            std::fs::write(self.root.join("index.stale"), b"stale\n")
        });
    }

    // ---- the open transaction ----

    /// User open of book `id`: make the index's rev complete on disk (staging, then swap). Returns
    /// whether a complete rev is readable afterwards (possibly the old one). Runs inside one
    /// Wi-Fi window. A 404 on a member looks the book up once and retries if the rev moved.
    pub fn open(&self, id: &str, get: Get, stop: &AtomicBool) -> bool {
        self.open_capped(id, get, stop, BOOKS_CAP)
    }

    fn open_capped(&self, id: &str, get: Get, stop: &AtomicBool, cap: u64) -> bool {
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
        let fetch = |get: Get, path: String| -> Result<Vec<u8>, Txn> {
            if stop.load(Ordering::SeqCst) {
                return Err(Txn::Failed("cancelled".into()));
            }
            get(&path).map_err(|e| match e {
                GetErr::NotFound => Txn::Stale,
                GetErr::Unavailable => Txn::Failed(format!("{path}: unavailable")),
                GetErr::Other(s) => Txn::Failed(format!("{path}: {s}")),
            })
        };
        let body = match fetch(get, format!("books/{id}/{rev}/book.json")) {
            Ok(b) => b,
            Err(t) => return t,
        };
        let Ok(book) = serde_json::from_slice::<Book>(&body) else {
            return Txn::Failed("book.json: malformed".into());
        };
        if book.id != id || book.rev != rev || book.sections.len() > MAX_SECTIONS {
            return Txn::Failed("book.json: id/rev mismatch".into());
        }
        if let Err(e) = step(|| std::fs::write(stage.join("book.json"), &body)) {
            return Txn::Failed(e);
        }
        for n in 0..book.sections.len() {
            let body = match fetch(get, format!("books/{id}/{rev}/{n}.json")) {
                Ok(b) => b,
                Err(t) => return t,
            };
            match serde_json::from_slice::<BookSection>(&body) {
                Ok(s) if s.index as usize == n => {}
                _ => return Txn::Failed(format!("{n}.json: malformed")),
            }
            if let Err(e) = step(|| std::fs::write(stage.join(format!("{n}.json")), &body)) {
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

    // ---- images ----

    /// Fetch the images of `section` and the next one into the complete rev dir of `rev` only
    /// (skipped when `rev` is no longer current, and per image when already on disk). `true` when
    /// every needed image is on disk afterwards.
    pub fn fetch_images(
        &self,
        id: &str,
        rev: &str,
        section: u32,
        get: Get,
        stop: &AtomicBool,
    ) -> bool {
        if !self.is_complete(id, rev) {
            logf!("books: {id} rev {rev}: not current; image job skipped");
            return false;
        }
        let total = self
            .load_book(id)
            .map_or(0, |(b, _)| u32::try_from(b.sections.len()).unwrap_or(0));
        let mut all = true;
        for n in [section, section.saturating_add(1)] {
            if n >= total {
                continue;
            }
            let Some(sec) = self.load_section(id, rev, n) else {
                all = false;
                continue;
            };
            for (src, k) in section_images(id, rev, &sec) {
                let path = self.rev_dir(id, rev).join(format!("img/{k}.pgm"));
                if path.is_file() {
                    continue;
                }
                if stop.load(Ordering::SeqCst) {
                    return false;
                }
                let body = match get(&format!("books/{src}")) {
                    Ok(b) if ui::parse_pgm(&b).is_some() => b,
                    Ok(_) => {
                        logf!("books: image {src}: not a PGM");
                        all = false;
                        continue;
                    }
                    Err(e) => {
                        logf!("books: image {src}: {e:?}");
                        all = false;
                        continue;
                    }
                };
                // The rev must still be current at the moment of the write (the gate is held).
                let r = step(|| {
                    if self.current_rev(id).as_deref() != Some(rev) {
                        return Err(std::io::Error::other("rev no longer current"));
                    }
                    std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
                    write_atomic(&path, &body)
                });
                if let Err(e) = r {
                    logf!("books: image {src}: {e}");
                    return false;
                }
            }
        }
        all
    }
}

fn dir_bytes(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::test_support::idx;
    use super::*;
    use std::cell::RefCell;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-books-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const PGM: &[u8] = b"P5\n2 1\n255\n\x11\x22";

    /// A fake exporter: path -> body, with a request log.
    struct Fake {
        files: HashMap<String, Vec<u8>>,
        log: RefCell<Vec<String>>,
        /// Answer `Other` for this path.
        fail: Option<String>,
        /// What the lookup knows (`None` = books are not served: 404).
        listed: Option<BookIndex>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                files: HashMap::new(),
                log: RefCell::new(Vec::new()),
                fail: None,
                listed: None,
            }
        }

        fn book(&mut self, id: &str, rev: &str, sections: &[&[u32]]) {
            let infos: Vec<_> = sections
                .iter()
                .map(|s| serde_json::json!({"chars": 1, "images": s.len()}))
                .collect();
            let m = serde_json::json!({"id": id, "rev": rev, "title": "T", "sections": infos});
            self.put(&format!("books/{id}/{rev}/book.json"), m.to_string());
            for (n, imgs) in sections.iter().enumerate() {
                let blocks: Vec<_> = imgs
                    .iter()
                    .map(|k| {
                        serde_json::json!({"kind":"image","level":null,
                            "src": format!("{id}/{rev}/img/{k}.pgm")})
                    })
                    .chain([serde_json::json!({"kind":"paragraph","text":"hi","level":null})])
                    .collect();
                self.put(
                    &format!("books/{id}/{rev}/{n}.json"),
                    serde_json::json!({"index": n, "blocks": blocks}).to_string(),
                );
                for k in imgs.iter() {
                    self.files
                        .insert(format!("books/{id}/{rev}/img/{k}.pgm"), PGM.to_vec());
                }
            }
        }

        fn put(&mut self, p: &str, body: String) {
            self.files.insert(p.to_string(), body.into_bytes());
        }

        fn index(&mut self, v: &[(&str, &str, &str, &str)]) {
            self.listed = Some(idx(v));
        }

        fn get(&self, p: &str) -> Result<Vec<u8>, GetErr> {
            self.log.borrow_mut().push(p.to_string());
            if self.fail.as_deref() == Some(p) {
                return Err(GetErr::Other("boom".into()));
            }
            if let Some(ids) = p.strip_prefix("books/lookup.json?ids=") {
                let all = self.listed.as_ref().ok_or(GetErr::NotFound)?;
                let books = ids
                    .split(',')
                    .filter_map(|id| all.books.iter().find(|b| b.id == id).cloned())
                    .collect();
                return Ok(serde_json::to_vec(&BookIndex { books }).unwrap());
            }
            self.files.get(p).cloned().ok_or(GetErr::NotFound)
        }
    }

    /// A refresh with every listed book as a `cc.db` row.
    fn refresh(s: &BookStore, f: &Fake) -> bool {
        let rows: Vec<String> = f
            .listed
            .iter()
            .flat_map(|i| i.books.iter().map(|b| b.id.clone()))
            .collect();
        s.refresh_index(Some(&rows), &mut |p| f.get(p), &AtomicBool::new(false))
    }

    fn setup(tag: &str, f: &Fake) -> (BookStore, PathBuf) {
        let d = tmp(tag);
        let s = BookStore::new(&d);
        assert!(refresh(&s, f));
        (s, d)
    }

    fn open(s: &BookStore, f: &Fake, id: &str) -> bool {
        s.open(id, &mut |p| f.get(p), &AtomicBool::new(false))
    }

    #[test]
    fn staging_swap_and_reads() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[0], &[]]);
        f.index(&[("b1", "T", "S_1", "r1")]);
        let (s, d) = setup("swap", &f);
        assert!(open(&s, &f, "b1"));
        let (book, rev) = s.load_book("b1").unwrap();
        assert_eq!((book.sections.len(), rev.as_str()), (2, "r1"));
        assert!(s.is_complete("b1", "r1") && !s.is_complete("b1", "r2"));
        assert_eq!(s.load_section("b1", "r1", 1).unwrap().index, 1);
        assert!(s.load_section("b1", "r1", 2).is_none());
        assert!(!d.join("b1/.staging-r1").exists());
        // Second open: already complete, no network.
        let n = f.log.borrow().len();
        assert!(open(&s, &f, "b1"));
        assert_eq!(f.log.borrow().len(), n);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn old_rev_readable_after_failed_refresh() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[], &[]]);
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("failrefresh", &f);
        assert!(open(&s, &f, "b1"));
        f.book("b1", "r2", &[&[], &[], &[]]);
        f.index(&[("b1", "T", "S", "r2")]);
        assert!(refresh(&s, &f));
        f.fail = Some("books/b1/r2/1.json".into());
        assert!(open(&s, &f, "b1"), "the old rev is still readable");
        let (_, rev) = s.load_book("b1").unwrap();
        assert_eq!(rev, "r1", "current unchanged");
        assert!(s.load_section("b1", "r1", 0).is_some());
        assert!(!d.join("b1/.staging-r2").exists(), "staging removed");
        assert!(!d.join("b1/r2").exists());
        // Recovery: the next open swaps and drops the superseded rev.
        f.fail = None;
        assert!(open(&s, &f, "b1"));
        assert_eq!(s.load_book("b1").unwrap().1, "r2");
        assert!(!d.join("b1/r1").exists(), "superseded rev deleted");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pinned_rev_survives_a_swap() {
        let mut f = Fake::new();
        f.book("pin", "r1", &[&[]]);
        f.index(&[("pin", "T", "S", "r1")]);
        let (s, d) = setup("pin", &f);
        assert!(open(&s, &f, "pin"));
        set_in_use(Some(("pin".into(), "r1".into())));
        f.book("pin", "r2", &[&[]]);
        f.index(&[("pin", "T", "S", "r2")]);
        refresh(&s, &f);
        assert!(open(&s, &f, "pin"));
        set_in_use(None);
        assert!(d.join("pin/r1").exists() && d.join("pin/r2").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_rev_404_drops_staging_and_marks_index() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[], &[]]);
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("stale", &f);
        // The exporter moved on: sections of r1 vanish after book.json.
        f.files.remove("books/b1/r1/1.json");
        // The lookup inside the open fails too (books not served): the mark stays.
        f.listed = None;
        assert!(!open(&s, &f, "b1"), "nothing readable");
        assert!(!d.join("b1/.staging-r1").exists());
        assert!(s.index_stale());
        // The lookup of this one book names the new rev; the retry inside open uses it.
        f.book("b1", "r2", &[&[]]);
        f.index(&[("b1", "T", "S", "r2")]);
        f.log.borrow_mut().clear();
        assert!(open(&s, &f, "b1"));
        assert_eq!(s.load_book("b1").unwrap().1, "r2");
        assert!(!s.index_stale());
        let lookups: Vec<String> = f
            .log
            .borrow()
            .iter()
            .filter(|p| p.contains("lookup"))
            .cloned()
            .collect();
        assert_eq!(lookups, ["books/lookup.json?ids=b1"], "one id");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn index_refresh_keeps_previous_on_error_and_allows_empty() {
        let mut f = Fake::new();
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("idx", &f);
        let stop = AtomicBool::new(false);
        let rows = ["b1".to_string()];
        for bad in [
            Err(GetErr::NotFound),
            Err(GetErr::Unavailable),
            Ok(b"nope".to_vec()),
        ] {
            let r = s.refresh_index(Some(&rows), &mut |_| bad.clone(), &stop);
            assert!(!r, "{bad:?}");
            assert_eq!(s.load_index().unwrap().books.len(), 1);
        }
        // No ids at all: an empty index, without a lookup.
        let asked = RefCell::new(Vec::new());
        assert!(s.refresh_index(
            Some(&[]),
            &mut |p| {
                asked.borrow_mut().push(p.to_string());
                Err(GetErr::NotFound)
            },
            &stop
        ));
        assert!(s.load_index().unwrap().books.is_empty());
        assert_eq!(*asked.borrow(), [BOOK_COLLECTIONS_PATH]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lookup_batches_by_64_and_one_failed_batch_keeps_the_old_index() {
        let d = tmp("batches");
        let s = BookStore::new(&d);
        let rows: Vec<String> = (0..130).map(|i| format!("id{i:03}")).collect();
        let doubled: Vec<String> = rows.iter().chain(&rows).cloned().collect();
        let sizes = RefCell::new(Vec::new());
        let stop = AtomicBool::new(false);
        let answer = |p: &str, fail_at: usize| {
            let Some(ids) = p.strip_prefix("books/lookup.json?ids=") else {
                return Err(GetErr::NotFound);
            };
            sizes.borrow_mut().push(ids.split(',').count());
            if sizes.borrow().len() == fail_at {
                return Err(GetErr::Other("boom".into()));
            }
            let books: Vec<(&str, &str, &str, &str)> =
                ids.split(',').map(|i| (i, "T", i, "r")).collect();
            Ok(serde_json::to_vec(&idx(&books)).unwrap())
        };
        assert!(s.refresh_index(Some(&doubled), &mut |p| answer(p, 0), &stop));
        assert_eq!(*sizes.borrow(), [64, 64, 2]);
        assert_eq!(s.load_index().unwrap().books.len(), 130);
        sizes.borrow_mut().clear();
        assert!(!s.refresh_index(Some(&rows[..70]), &mut |p| answer(p, 2), &stop));
        assert_eq!(s.load_index().unwrap().books.len(), 130, "kept");
        // A `cc.db` never read asks for the ids of the present index.
        sizes.borrow_mut().clear();
        assert!(s.refresh_index(None, &mut |p| answer(p, 0), &stop));
        assert_eq!(*sizes.borrow(), [64, 64, 2]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_stored_book_the_lookup_leaves_out_keeps_its_entry_and_opens() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[]]);
        f.index(&[("b1", "T", "S", "r1"), ("gone", "G", "g", "r")]);
        let (s, d) = setup("kept", &f);
        assert!(open(&s, &f, "b1"));
        // The server lost both; only the stored one stays.
        f.index(&[]);
        let rows = ["b1".to_string(), "gone".to_string()];
        let stop = AtomicBool::new(false);
        assert!(s.refresh_index(Some(&rows), &mut |p| f.get(p), &stop));
        let ids: Vec<String> = s
            .load_index()
            .unwrap()
            .books
            .into_iter()
            .map(|b| b.id)
            .collect();
        assert_eq!(ids, ["b1"]);
        assert!(open(&s, &f, "b1"));
        // With no row at all the stored book is still asked for.
        f.log.borrow_mut().clear();
        assert!(s.refresh_index(Some(&[]), &mut |p| f.get(p), &stop));
        assert_eq!(f.log.borrow()[0], "books/lookup.json?ids=b1");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn refresh_stores_the_collections_and_keeps_them_on_failure() {
        let mut f = Fake::new();
        f.index(&[("b1", "T", "S", "r1")]);
        f.put(
            BOOK_COLLECTIONS_PATH,
            r#"{"collections":[{"name":"series","books":3}]}"#.to_string(),
        );
        let (s, d) = setup("collections", &f);
        assert_eq!(s.load_collections().unwrap().collections[0].books, 3);
        f.files.remove(BOOK_COLLECTIONS_PATH);
        assert!(refresh(&s, &f), "the job does not fail");
        assert_eq!(s.load_collections().unwrap().collections.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn concurrent_lru_touches_are_all_kept() {
        // Two stores on one root (the main loop's and the net worker's): no touch is lost.
        let d = tmp("lru-race");
        let (a, b) = (BookStore::new(&d), BookStore::new(&d));
        std::thread::scope(|sc| {
            for (t, s) in [(0, &a), (1, &b), (2, &a), (3, &b)] {
                sc.spawn(move || {
                    for n in 0..25 {
                        s.touch_at(&format!("b{t}-{n}"), 1);
                    }
                });
            }
        });
        assert_eq!(a.lru().len(), 100);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lru_eviction_keeps_the_just_opened_book() {
        let mut f = Fake::new();
        for id in ["old", "mid", "new"] {
            f.book(id, "r", &[&[]]);
        }
        f.index(&[
            ("old", "O", "a", "r"),
            ("mid", "M", "b", "r"),
            ("new", "N", "c", "r"),
        ]);
        let (s, d) = setup("lru", &f);
        let stop = AtomicBool::new(false);
        for id in ["old", "mid", "new"] {
            assert!(s.open_capped(id, &mut |p| f.get(p), &stop, u64::MAX));
        }
        s.touch_at("old", 10);
        s.touch_at("mid", 20);
        s.touch_at("new", 30);
        // Cap 0: everything is over; the kept book survives, the rest go oldest first.
        let gone = s.evict(0, "new");
        assert_eq!(gone, ["old", "mid"]);
        assert!(s.load_book("new").is_some() && !d.join("old").exists());
        assert!(!s.lru().contains_key("old"));
        // A real open under a tiny cap keeps the opened book.
        assert!(s.open_capped("old", &mut |p| f.get(p), &stop, 1));
        assert!(s.load_book("old").is_some(), "just opened survives");
        assert!(!d.join("new").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn images_section_plus_one_skip_present_and_never_other_rev() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[0], &[1], &[2]]);
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("img", &f);
        assert!(open(&s, &f, "b1"));
        let stop = AtomicBool::new(false);
        assert!(s.fetch_images("b1", "r1", 0, &mut |p| f.get(p), &stop));
        assert!(d.join("b1/r1/img/0.pgm").is_file() && d.join("b1/r1/img/1.pgm").is_file());
        assert!(!d.join("b1/r1/img/2.pgm").exists(), "section + one only");
        assert_eq!(s.load_section_images("b1", "r1", 0).len(), 1);
        let n = f.log.borrow().len();
        assert!(s.fetch_images("b1", "r1", 0, &mut |p| f.get(p), &stop));
        assert_eq!(f.log.borrow().len(), n, "present images are skipped");
        // A job for a rev that is not current writes nothing and creates no dir.
        assert!(!s.fetch_images("b1", "r0", 1, &mut |p| f.get(p), &stop));
        assert!(!d.join("b1/r0").exists());
        // A foreign src inside a section is refused (never fetched, never written).
        assert_eq!(image_index("b1", "r1", "b1/r0/img/0.pgm"), None);
        assert_eq!(image_index("b1", "r1", "b2/r1/img/0.pgm"), None);
        assert_eq!(image_index("b1", "r1", "b1/r1/img/../x.pgm"), None);
        assert_eq!(image_index("b1", "r1", "b1/r1/img/7.pgm"), Some(7));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn snap(d: &Path) -> Vec<String> {
        fn walk(p: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(p).unwrap().flatten() {
                out.push(e.path().to_string_lossy().into_owned());
                if e.path().is_dir() {
                    walk(&e.path(), out);
                }
            }
        }
        let mut v = Vec::new();
        walk(d, &mut v);
        v.sort();
        v
    }

    #[test]
    fn handback_between_steps_leaves_no_write_after_the_marker() {
        let mut f = Fake::new();
        f.book("b1", "r1", &[&[], &[], &[]]);
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("handback", &f);
        let marker = d.join("usb-marker");
        crate::lifecycle::test_marker(&marker);
        let listing = RefCell::new(None::<Vec<String>>);
        let ok = s.open(
            "b1",
            &mut |p| {
                if p.ends_with("/1.json") {
                    // Hand-back arrives between two steps (0.json written, 1.json not yet).
                    crate::lifecycle::mark_handback().unwrap();
                    *listing.borrow_mut() = Some(snap(&d));
                }
                f.get(p)
            },
            &AtomicBool::new(false),
        );
        assert!(!ok);
        let before = listing.borrow().clone().unwrap();
        assert_eq!(
            snap(&d),
            before,
            "no file appeared or vanished after the marker"
        );
        assert!(!d.join("b1/.staging-r1/1.json").exists());
        crate::lifecycle::clear_stale_marker();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dir_bytes_counts_files() {
        let d = tmp("bytes");
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/x"), [0u8; 10]).unwrap();
        std::fs::write(d.join("y"), [0u8; 5]).unwrap();
        assert_eq!(dir_bytes(&d), 15);
        let _ = std::fs::remove_dir_all(&d);
    }
}
