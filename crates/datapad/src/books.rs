//! The device book store (`/mnt/us/datapad/books/`) and the Bookshelf join.
//!
//! Layout (`root` = [`BOOKS_DIR`]; tests use temp dirs):
//! ```text
//! books/index.json              cached BookIndex (OPF metadata of every exporter book)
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
//! first checks `lifecycle::handed_back()`, abandoning with an error (no further write) when set.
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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use feeds::cache::{now_secs, write_atomic};
use feeds::models::{valid_item_id, BlockKind, Book, BookIndex, BookIndexEntry, BookSection};

use crate::logf;

pub const BOOKS_DIR: &str = "/mnt/us/datapad/books/";
/// Total store size cap (`/mnt/us` has ~2.3 GB free).
pub const BOOKS_CAP: u64 = 256 * 1024 * 1024;
/// Sanity bound on a manifest's section count.
const MAX_SECTIONS: usize = 20_000;

// ---- the store gate (USB hand-back coordination) ----

/// Held for the duration of every store mutation step.
static STORE_GATE: Mutex<()> = Mutex::new(());

/// The `(id, rev)` the session is reading: never superseded-deleted or evicted.
static IN_USE: Mutex<Option<(String, String)>> = Mutex::new(None);

fn plock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pin (or unpin) the book revision in use.
#[allow(dead_code)] // WP-5 consumes
pub fn set_in_use(p: Option<(String, String)>) {
    *plock(&IN_USE) = p;
}

fn in_use() -> Option<(String, String)> {
    plock(&IN_USE).clone()
}

/// Take the store gate, polling `try_lock` for at most `wait`; `None` on expiry (poison-tolerant).
pub fn gate_wait(wait: Duration) -> Option<MutexGuard<'static, ()>> {
    let deadline = Instant::now() + wait;
    loop {
        match STORE_GATE.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// One store mutation: gate held, hand-back checked first.
fn step<T>(f: impl FnOnce() -> std::io::Result<T>) -> Result<T, String> {
    let _g = plock(&STORE_GATE);
    if crate::lifecycle::handed_back() {
        return Err("storage handed back to USB".to_string());
    }
    f().map_err(|e| e.to_string())
}

// ---- fetch seam ----

/// Why a fetch gave nothing. `NotFound` (404) on a rev-pinned route means the rev is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetErr {
    NotFound,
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
    #[allow(dead_code)] // WP-5 consumes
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
    #[allow(dead_code)] // WP-5 consumes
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

    /// Record a use of `id` for the LRU.
    pub fn touch(&self, id: &str) {
        self.touch_at(id, now_secs());
    }

    pub fn touch_at(&self, id: &str, at: u64) {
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

    /// Fetch `books/index.json` into the store. A 404 or error (an old exporter, no network)
    /// keeps the previous index; an empty index is valid. `true` = a new index was stored.
    pub fn refresh_index(&self, get: Get, stop: &AtomicBool) -> bool {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let body = match get("books/index.json") {
            Ok(b) => b,
            Err(e) => {
                logf!("books: index: {e:?}; keeping the previous one");
                return false;
            }
        };
        let Ok(idx) = serde_json::from_slice::<BookIndex>(&body) else {
            logf!("books: index: malformed; keeping the previous one");
            return false;
        };
        let out = serde_json::to_vec(&idx).unwrap_or_default();
        let r = step(|| {
            std::fs::create_dir_all(&self.root)?;
            write_atomic(&self.root.join("index.json"), &out)?;
            match std::fs::remove_file(self.root.join("index.stale")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        });
        match r {
            Ok(()) => {
                logf!("books: index: {} books", idx.books.len());
                true
            }
            Err(e) => {
                logf!("books: index write: {e}");
                false
            }
        }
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
    /// Wi-Fi window. A 404 on a member re-reads the index once and retries if the rev moved.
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
                self.touch(id);
                return true;
            }
            match self.fetch_rev(id, &rev, get, stop) {
                Txn::Done => {
                    logf!("books: {id} rev {rev}: complete");
                    self.touch(id);
                    self.finish_swap(id, &rev, cap);
                    return true;
                }
                Txn::Stale => {
                    self.mark_stale();
                    if attempt == 0 && self.refresh_index(get, stop) {
                        if let Some(r) = self.index_rev(id).filter(|r| *r != rev) {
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
            self.touch(id);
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

// ---- the Bookshelf join ----

/// One Bookshelf row (WP-5 maps it into ui rows).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // WP-5 consumes
pub struct ShelfRow {
    pub title: String,
    pub author: Option<String>,
    /// The `cc.db` path (`None` = index-only, not on the device's stock library).
    pub path: Option<String>,
    /// The exporter book id (`None` = stock hand-off only).
    pub book: Option<String>,
    pub last_access: Option<i64>,
    pub percent: Option<u8>,
}

/// File stem: basename without its last extension (a leading dot is not an extension).
#[allow(dead_code)] // WP-5 consumes (via join)
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Join the `cc.db` rows to the exporter index by exact (byte) file stem. A matched row carries the
/// book id (the first row per book claims it); unmatched rows keep `book: None`; index entries
/// with no row are listed with `path: None`. Order: datapad last-read desc (books with an entry
/// first, `last_read` is book id -> epoch secs), then `p_lastAccess` desc, then title.
#[allow(dead_code)] // WP-5 consumes
pub fn join(
    cc: &[ui::BookEntry],
    index: &BookIndex,
    last_read: &HashMap<String, u64>,
) -> Vec<ShelfRow> {
    let mut by_stem: HashMap<&str, &BookIndexEntry> = HashMap::new();
    for e in &index.books {
        by_stem.entry(e.stem.as_str()).or_insert(e);
    }
    let mut claimed: Vec<&str> = Vec::new();
    let mut rows: Vec<ShelfRow> = Vec::new();
    for b in cc {
        let m = by_stem
            .get(stem(&b.path))
            .copied()
            .filter(|e| !claimed.contains(&e.id.as_str()));
        if let Some(e) = m {
            claimed.push(e.id.as_str());
        }
        rows.push(ShelfRow {
            title: b.title.clone(),
            author: b.author.clone(),
            path: Some(b.path.clone()),
            book: m.map(|e| e.id.clone()),
            last_access: b.last_access,
            percent: b.percent,
        });
    }
    for e in &index.books {
        if !claimed.contains(&e.id.as_str()) {
            claimed.push(e.id.as_str());
            rows.push(ShelfRow {
                title: e.title.clone(),
                author: e.author.clone(),
                path: None,
                book: Some(e.id.clone()),
                last_access: None,
                percent: None,
            });
        }
    }
    let read = |r: &ShelfRow| r.book.as_ref().and_then(|id| last_read.get(id)).copied();
    rows.sort_by(|a, b| {
        read(b)
            .cmp(&read(a))
            .then(b.last_access.cmp(&a.last_access))
            .then_with(|| a.title.cmp(&b.title))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-books-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const PGM: &[u8] = b"P5\n2 1\n255\n\x11\x22";

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02x}")).collect()
    }

    /// cc.db rows through `bookshelf::parse` (no `BookEntry` literal): (path, title, access, pct).
    fn cc(rows: &[(&str, &str, i64, u8)]) -> Vec<ui::BookEntry> {
        let out: String = rows
            .iter()
            .map(|(p, t, a, pc)| {
                format!(
                    "{}|{}|{}|{a}|{pc}|application/x-kfx-ebook\n",
                    hex(p),
                    hex(t),
                    hex("")
                )
            })
            .collect();
        crate::bookshelf::parse(&out)
    }

    fn idx(v: &[(&str, &str, &str, &str)]) -> BookIndex {
        BookIndex {
            books: v
                .iter()
                .map(|(id, title, stem, rev)| BookIndexEntry {
                    id: id.to_string(),
                    title: title.to_string(),
                    author: None,
                    stem: stem.to_string(),
                    rev: rev.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn join_by_stem_with_awkward_names() {
        let stems = [
            "A_B_B0123",
            "Zen (and the Art), Vol. 2_B0999",
            "It's a Book_B0555",
            "plain name_B0777",
        ];
        let paths: Vec<String> = stems
            .iter()
            .map(|s| format!("/mnt/us/documents/{s}.kfx"))
            .collect();
        let refs: Vec<(&str, &str, i64, u8)> =
            paths.iter().map(|p| (p.as_str(), "t", 1, 5)).collect();
        let index = idx(&[
            ("i1", "One", stems[0], "r"),
            ("i2", "Two", stems[1], "r"),
            ("i3", "Three", stems[2], "r"),
            ("i4", "Four", stems[3], "r"),
        ]);
        let out = join(&cc(&refs), &index, &HashMap::new());
        assert_eq!(out.len(), 4, "no duplicates: {out:?}");
        for r in &out {
            assert!(r.path.is_some() && r.book.is_some(), "{r:?}");
        }
        let mut ids: Vec<_> = out.iter().filter_map(|r| r.book.clone()).collect();
        ids.sort();
        assert_eq!(ids, ["i1", "i2", "i3", "i4"]);
        assert_eq!(stem("/a/b/c.d.kfx"), "c.d");
        assert_eq!(stem("/a/.hid"), ".hid");
        assert_eq!(stem("/a/noext"), "noext");
    }

    #[test]
    fn join_index_only_cc_only_and_order() {
        let c = cc(&[
            ("/mnt/us/documents/Stock_B1.kfx", "Stock", 50, 10),
            ("/mnt/us/documents/Both_B2.kfx", "Both", 10, 20),
            ("/mnt/us/documents/Zed_B3.kfx", "Zed", 90, 30),
        ]);
        let index = idx(&[("b", "Both", "Both_B2", "r"), ("o", "Only", "Only_B9", "r")]);
        let lr = HashMap::from([("b".to_string(), 1000u64)]);
        let out = join(&c, &index, &lr);
        let titles: Vec<&str> = out.iter().map(|r| r.title.as_str()).collect();
        // read first; then last_access desc (Zed 90, Stock 50); index-only (none) last.
        assert_eq!(titles, ["Both", "Zed", "Stock", "Only"]);
        let stock = out.iter().find(|r| r.title == "Stock").unwrap();
        assert_eq!((stock.book.clone(), stock.path.is_some()), (None, true));
        let only = out.iter().find(|r| r.title == "Only").unwrap();
        assert_eq!(only.path, None);
        assert_eq!(only.book.as_deref(), Some("o"));
        let both = &out[0];
        assert_eq!((both.percent, both.last_access), (Some(20), Some(10)));
    }

    /// A fake exporter: path -> body, with a request log.
    struct Fake {
        files: HashMap<String, Vec<u8>>,
        log: RefCell<Vec<String>>,
        /// Answer `Other` for this path.
        fail: Option<String>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake {
                files: HashMap::new(),
                log: RefCell::new(Vec::new()),
                fail: None,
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
            self.put("books/index.json", serde_json::to_string(&idx(v)).unwrap());
        }

        fn get(&self, p: &str) -> Result<Vec<u8>, GetErr> {
            self.log.borrow_mut().push(p.to_string());
            if self.fail.as_deref() == Some(p) {
                return Err(GetErr::Other("boom".into()));
            }
            self.files.get(p).cloned().ok_or(GetErr::NotFound)
        }
    }

    fn setup(tag: &str, f: &Fake) -> (BookStore, PathBuf) {
        let d = tmp(tag);
        let s = BookStore::new(&d);
        assert!(s.refresh_index(&mut |p| f.get(p), &AtomicBool::new(false)));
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
        assert!(s.refresh_index(&mut |p| f.get(p), &AtomicBool::new(false)));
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
        s.refresh_index(&mut |p| f.get(p), &AtomicBool::new(false));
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
        // The re-read inside the open fails too (index route gone): the mark stays.
        f.files.remove("books/index.json");
        assert!(!open(&s, &f, "b1"), "nothing readable");
        assert!(!d.join("b1/.staging-r1").exists());
        assert!(s.index_stale());
        // A fresh index with the new rev clears the mark; the retry inside open uses it.
        f.book("b1", "r2", &[&[]]);
        f.index(&[("b1", "T", "S", "r2")]);
        assert!(open(&s, &f, "b1"));
        assert_eq!(s.load_book("b1").unwrap().1, "r2");
        assert!(!s.index_stale());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn index_refresh_keeps_previous_on_error_and_allows_empty() {
        let mut f = Fake::new();
        f.index(&[("b1", "T", "S", "r1")]);
        let (s, d) = setup("idx", &f);
        let stop = AtomicBool::new(false);
        assert!(!s.refresh_index(&mut |_| Err(GetErr::NotFound), &stop));
        assert!(!s.refresh_index(&mut |_| Ok(b"nope".to_vec()), &stop));
        assert_eq!(s.load_index().unwrap().books.len(), 1);
        assert!(s.refresh_index(&mut |_| Ok(b"{\"books\":[]}".to_vec()), &stop));
        assert!(s.load_index().unwrap().books.is_empty());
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
    fn gate_wait_is_bounded() {
        let g = gate_wait(Duration::from_millis(500)).unwrap();
        let t = Instant::now();
        assert!(gate_wait(Duration::from_millis(60)).is_none());
        assert!(t.elapsed() >= Duration::from_millis(55));
        drop(g);
        assert!(gate_wait(Duration::from_millis(500)).is_some());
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
