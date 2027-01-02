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
    book_lookup_path, valid_item_id, BlockKind, Book, BookCollections, BookFile, BookIndex,
    BookIndexEntry, BookPath, BookSection, BOOK_COLLECTIONS_PATH, BOOK_LOOKUP_MAX,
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
mod txn;

pub use crate::bookshelf::join;
pub use gate::{gate_wait, set_in_use};
use gate::{lru_lock, step};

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
    match BookPath::file_in(id, rev, src)? {
        BookFile::Image(k) => Some(k),
        BookFile::Manifest | BookFile::Section(_) => None,
    }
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

/// Safe as a directory name; the exporter's revs are hex, which is narrower.
fn valid_rev(rev: &str) -> bool {
    valid_item_id(rev)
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

    /// `file` in the complete rev dir; the store mirrors the exporter's paths.
    fn file_path(&self, id: &str, rev: &str, file: BookFile) -> PathBuf {
        self.root.join(BookPath { id, rev, file }.to_string())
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
        let s = std::fs::read_to_string(self.file_path(id, &rev, BookFile::Manifest)).ok()?;
        let b: Book = serde_json::from_str(&s).ok()?;
        (b.id == id && b.rev == rev).then_some((b, rev))
    }

    /// Section `n` of rev `rev` (any rev dir that is still on disk).
    pub fn load_section(&self, id: &str, rev: &str, n: u32) -> Option<BookSection> {
        if !valid_item_id(id) || !valid_rev(rev) {
            return None;
        }
        let s = std::fs::read_to_string(self.file_path(id, rev, BookFile::Section(n))).ok()?;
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
                let bytes = std::fs::read(self.file_path(id, rev, BookFile::Image(k))).ok()?;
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
            && self.file_path(id, rev, BookFile::Manifest).is_file()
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
                let file = BookFile::Image(k);
                let path = self.file_path(id, rev, file);
                if path.is_file() {
                    continue;
                }
                if stop.load(Ordering::SeqCst) {
                    return false;
                }
                let body = match get(&BookPath { id, rev, file }.route()) {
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
mod tests;
