//! The reading store: feed keys and refresh jobs, the item/rev cache, item images and eviction,
//! and [`DeviceNet`] (the device side of [`Net`], run on the network worker).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feeds::cache::{now_secs, Cache};
use feeds::http::{HttpError, Response};
pub use feeds::models::item_key;
use feeds::models::{
    parse_image_src, valid_item_id, AwayIndex, Block, BlockKind, BookIndexEntry, BookList,
    BookListQuery,
};
use ui::{ReadingIndex, ReadingItem};

use crate::away::{self, K_AWAY};
use crate::books::{self, BookStore, GetErr};
use crate::clock;
use crate::config::{AwayMode, Config};
use crate::lifecycle::beat;
use crate::logf;
use crate::net::{self, BrowseErr, Fetched, Net, Transport};
use crate::state::{State, STATE_PATH};

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

pub const K_WEATHER: &str = "weather";
pub const K_RATE: &str = "rate-limits";
pub const K_DAILY: &str = "daily";
pub const K_ASTRO: &str = "astro";
pub const K_READING: &str = "reading-index";

/// Fetch jobs `(cache key, url, bearer)` for one refresh.
pub fn jobs(cfg: &Config, mode: AwayMode, today: &str) -> Vec<(String, String, Option<String>)> {
    let mut v = Vec::new();
    // An unconfigured URL is not fetched.
    if let Some(u) = &cfg.weather_url {
        v.push((K_WEATHER.into(), u.clone(), None));
    }
    if let Some(u) = &cfg.rate_limits_url {
        v.push((K_RATE.into(), u.clone(), None));
    }
    if let Some(u) = &cfg.daily_url {
        v.push((K_DAILY.into(), format!("{u}?from={today}&to={today}"), None));
    }
    if let Some(u) = &cfg.astro_url {
        v.push((K_ASTRO.into(), u.clone(), None));
    }
    if let Some(base) = cfg.reading_base() {
        v.push((
            K_READING.into(),
            format!("{base}/reading/index.json"),
            cfg.reading.token.clone(),
        ));
        if mode != AwayMode::None {
            v.push((
                K_AWAY.into(),
                format!("{base}/away/index.json"),
                cfg.reading.token.clone(),
            ));
        }
    }
    v
}

/// Where one GET goes.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub url: &'a str,
    pub bearer: Option<&'a str>,
    pub timeout: Duration,
}

/// How [`fetch_to`] names a fetch in the log.
pub enum What<'a> {
    /// A cache key (the URL is logged on a failure only).
    Feed(&'a str),
    /// A kind of image, named by its URL.
    Image(&'a str),
}

/// The one fetch of a file: GET, then `keep` validates the response and writes it; the result is logged. `true` = written.
pub fn fetch_to(
    http: &mut Transport,
    from: Source,
    stop: &AtomicBool,
    what: What,
    keep: impl FnOnce(&Response) -> Result<(), String>,
) -> bool {
    let url = from.url;
    let r = http
        .get(url, from.timeout, from.bearer, stop)
        .map_err(|e| e.to_string())
        .and_then(|resp| keep(&resp));
    match (&what, &r) {
        (What::Feed(key), Ok(())) => logf!("fetch {key}: ok"),
        (What::Feed(key), Err(e)) => logf!("fetch {key} ({url}): {e}"),
        (What::Image(kind), Ok(())) => logf!("{kind} {url}: ok"),
        (What::Image(kind), Err(e)) => logf!("{kind} {url}: {e}"),
    }
    beat();
    r.is_ok()
}

fn fetch_into(
    http: &mut Transport,
    cache: &Cache,
    key: &str,
    url: &str,
    bearer: Option<&str>,
    stop: &AtomicBool,
) -> bool {
    let from = Source {
        url,
        bearer,
        timeout: FETCH_TIMEOUT,
    };
    fetch_to(http, from, stop, What::Feed(key), |resp| {
        let body = resp.text().map_err(|e| e.to_string())?;
        cache.write(key, body).map_err(|e| e.to_string())
    })
}

/// Cache key of the rev store: `{ "<item id>": "<index rev the cached copy was fetched against>" }`.
/// One map (not a key per item: `reading-rev-<64-char id>` would exceed the 64-byte key limit),
/// written only by the network worker, after an item's JSON and all its images succeeded.
pub const K_REVS: &str = "reading-revs";

/// `id -> rev` of the cached reading index (`None` = the exporter sent no rev).
fn index_revs(cache: &Cache) -> Option<HashMap<String, Option<String>>> {
    let index: ReadingIndex = cache.value(K_READING)?;
    Some(index.items.into_iter().map(|e| (e.id, e.rev)).collect())
}

fn stored_revs(cache: &Cache) -> HashMap<String, String> {
    cache.value(K_REVS).unwrap_or_default()
}

fn item_cached(cache: &Cache, id: &str) -> bool {
    cache
        .value::<ReadingItem>(&item_key(id))
        .is_some_and(|i| i.id == id)
}

/// Uncached, or stale by rev ([`net::needs_fetch`]).
pub fn item_needs_fetch(cache: &Cache, id: &str) -> bool {
    let index_rev = index_revs(cache).and_then(|m| m.get(id).cloned().flatten());
    needs_fetch_with(cache, id, index_rev.as_deref(), item_cached(cache, id))
}

/// [`item_needs_fetch`] with the index rev and the cached-ness already known (the session's open
/// path reads the item once and takes the rev from its memoised index).
pub fn needs_fetch_with(cache: &Cache, id: &str, index_rev: Option<&str>, cached: bool) -> bool {
    let stored = stored_revs(cache).remove(id);
    net::needs_fetch(cached, index_rev, stored.as_deref())
}

/// Record the index rev `id` was just fully fetched against (pruned to ids the index lists).
fn record_rev(cache: &Cache, id: &str) {
    let Some(index) = index_revs(cache) else {
        return;
    };
    let mut m = stored_revs(cache);
    m.retain(|k, _| index.contains_key(k));
    match index.get(id).cloned().flatten() {
        Some(r) => m.insert(id.to_string(), r),
        None => m.remove(id),
    };
    let body = serde_json::to_string(&m).unwrap_or_else(|_| "{}".into());
    if let Err(e) = cache.write(K_REVS, &body) {
        logf!("item {id}: rev store: {e}");
    }
}

/// The book ids of the `cc.db` rows, shared by the session (writer) and the network worker.
pub type ShelfIds = Arc<Mutex<Option<Vec<String>>>>;

/// The device side of [`Net`], one per Wi-Fi window: HTTP into the file cache (runs on the worker
/// thread). Every request goes through `http`, the only way off the device.
pub struct DeviceNet {
    cfg: Config,
    cache: Cache,
    http: Transport,
    /// The ids of the `cc.db` rows, set by the session (`None` = never read).
    shelf_ids: ShelfIds,
}

impl DeviceNet {
    pub fn new(cfg: Config, cache: Cache) -> DeviceNet {
        let http = Transport::new(cfg.tunnel.clone());
        DeviceNet {
            cfg,
            cache,
            http,
            shelf_ids: ShelfIds::default(),
        }
    }

    /// Share the session's snapshot of the `cc.db` rows' ids.
    pub fn with_shelf_ids(mut self, ids: ShelfIds) -> DeviceNet {
        self.shelf_ids = ids;
        self
    }

    /// Shorten the timeout of every tunnelled call.
    #[cfg(test)]
    pub fn with_limit(mut self, limit: Duration) -> DeviceNet {
        self.http = self.http.with_limit(limit);
        self
    }

    /// Gallery modes only: after the index is cached, fetch the current orientation's changed
    /// images and evict the ones the (non-empty) gallery list no longer names. The orientation is
    /// read from `state.json` (saved on every rotation), so no session state crosses threads.
    fn refresh_away(&mut self, mode: AwayMode, stop: &AtomicBool) {
        if !mode.wants_image() || stop.load(Ordering::SeqCst) {
            return;
        }
        let Some(base) = self.cfg.reading_base() else {
            return;
        };
        let Some(index) = self.cache.value::<AwayIndex>(K_AWAY) else {
            return;
        };
        let o = State::load(Path::new(STATE_PATH)).0.orientation;
        away::fetch_images(
            &mut self.http,
            &self.cache,
            base,
            self.cfg.reading.token.as_deref(),
            &index,
            o,
            stop,
        );
        away::evict_away(self.cache.dir(), &index);
    }
}

impl DeviceNet {
    /// The exporter fetcher for the book store (bearer, timeout, heartbeat per request); `None`
    /// when reading is not configured. Runs inside the worker's OTA-checked Wi-Fi window.
    fn book_get<'a>(
        &'a mut self,
        stop: &'a AtomicBool,
    ) -> Option<impl FnMut(&str) -> Result<Vec<u8>, GetErr> + 'a> {
        let base = self.cfg.reading_base()?.to_string();
        let token = self.cfg.reading.token.clone();
        let http = &mut self.http;
        Some(move |path: &str| {
            let r = http.get(
                &format!("{base}/{path}"),
                FETCH_TIMEOUT,
                token.as_deref(),
                stop,
            );
            beat();
            match r {
                Ok(resp) => Ok(resp.body),
                Err(HttpError::Status(404)) => Err(GetErr::NotFound),
                Err(HttpError::Status(503)) => Err(GetErr::Unavailable),
                Err(e) => Err(GetErr::Other(e.to_string())),
            }
        })
    }
}

impl Net for DeviceNet {
    fn refresh(&mut self, stop: &AtomicBool) {
        // The mode is re-read from `state.json` (saved on every mode tap) on each refresh, so a
        // change on the device takes effect for the index and image prefetch without a restart.
        let mode = State::load(Path::new(STATE_PATH))
            .0
            .effective_mode(&self.cfg);
        let jobs = jobs(&self.cfg, mode, &clock::iso_date(&clock::local(now_secs())));
        for (k, u, b) in &jobs {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if k == K_AWAY {
                away::fetch_index(&mut self.http, &self.cache, u, b.as_deref(), stop);
            } else {
                fetch_into(&mut self.http, &self.cache, k, u, b.as_deref(), stop);
            }
        }
        self.refresh_away(mode, stop);
    }

    fn refresh_books(&mut self, stop: &AtomicBool) -> bool {
        let shelf_ids = Arc::clone(&self.shelf_ids);
        let Some(mut get) = self.book_get(stop) else {
            return false;
        };
        let rows = net::lock(&shelf_ids).clone();
        BookStore::new(books::BOOKS_DIR).refresh_index(rows.as_deref(), &mut get, stop)
    }

    fn upsert_book(&mut self, entry: &BookIndexEntry, _stop: &AtomicBool) {
        BookStore::new(books::BOOKS_DIR).upsert_entry(entry);
    }

    fn browse(&mut self, query: &BookListQuery, stop: &AtomicBool) -> Result<BookList, BrowseErr> {
        let Some(mut get) = self.book_get(stop) else {
            return Err(BrowseErr::NotServed);
        };
        let body = get(&query.path()).map_err(|e| {
            logf!("books: list: {e:?}");
            match e {
                GetErr::NotFound | GetErr::Unavailable => BrowseErr::NotServed,
                GetErr::Other(_) => BrowseErr::NoConnection,
            }
        })?;
        serde_json::from_slice(&body).map_err(|_| {
            logf!("books: list: malformed");
            BrowseErr::NoConnection
        })
    }

    fn open_book(&mut self, id: &str, stop: &AtomicBool) -> bool {
        let Some(mut get) = self.book_get(stop) else {
            return false;
        };
        BookStore::new(books::BOOKS_DIR).open(id, &mut get, stop)
    }

    fn book_images(&mut self, id: &str, rev: &str, section: u32, stop: &AtomicBool) {
        let Some(mut get) = self.book_get(stop) else {
            return;
        };
        BookStore::new(books::BOOKS_DIR).fetch_images(id, rev, section, &mut get, stop);
    }

    fn needs_fetch(&mut self, id: &str) -> bool {
        item_needs_fetch(&self.cache, id)
    }

    fn fetch_item(&mut self, id: &str, stop: &AtomicBool) -> Fetched {
        let fail = Fetched {
            json: false,
            complete: false,
        };
        let Some(base) = self.cfg.reading_base().map(str::to_string) else {
            return fail;
        };
        if !valid_item_id(id) {
            logf!("item {id:?}: refusing id");
            return fail;
        }
        let token = self.cfg.reading.token.clone();
        let key = item_key(id);
        let url = format!("{base}/reading/{id}.json");
        fetch_into(
            &mut self.http,
            &self.cache,
            &key,
            &url,
            token.as_deref(),
            stop,
        );
        let item = match self.cache.value::<ReadingItem>(&key) {
            Some(i) if i.id == id => i,
            _ => return fail,
        };
        let complete = fetch_item_images(
            &mut self.http,
            &self.cache,
            &base,
            token.as_deref(),
            &item,
            stop,
        );
        if complete {
            record_rev(&self.cache, id);
        }
        Fetched {
            json: true,
            complete,
        }
    }

    fn post_read(&mut self, id: &str, read: bool, stop: &AtomicBool) -> Result<u16, String> {
        let base = self.cfg.reading_base().ok_or("reading not configured")?;
        if !valid_item_id(id) {
            return Ok(404);
        }
        let r = self.http.post_json(
            &format!("{base}/reading/{id}/read"),
            FETCH_TIMEOUT,
            self.cfg.reading.token.as_deref(),
            &format!("{{\"read\":{read}}}"),
            stop,
        );
        beat();
        match r {
            Ok(resp) => Ok(resp.status),
            Err(HttpError::Status(c)) => Ok(c),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Image cache subdirectory of the feed cache: `img/<item id>/<n>.pgm`.
const IMG_DIR: &str = "img";

/// The image index `n` of a wire `src`, only if it parses as `<id>/img/<n>.pgm` ([`parse_image_src`])
/// with `id` equal to the item being opened. Anything else is `None`.
pub fn image_index(item_id: &str, src: &str) -> Option<u32> {
    parse_image_src(src).and_then(|(id, n)| (id == item_id).then_some(n))
}

/// `<cache>/img/<item id>/<n>.pgm`.
fn image_path(cache_dir: &Path, item_id: &str, n: u32) -> PathBuf {
    cache_dir
        .join(IMG_DIR)
        .join(item_id)
        .join(format!("{n}.pgm"))
}

/// The `(src, file)` pairs of the image blocks in `blocks`, each `src` once, in order: the one image lister of notes and books. `file_of` gives the file of a valid `src`; one it refuses is logged under `what` and skipped.
pub fn image_files(
    what: &str,
    blocks: &[Block],
    file_of: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = Vec::new();
    for b in blocks.iter().filter(|b| b.kind == BlockKind::Image) {
        let Some(src) = b.src.as_deref() else {
            continue;
        };
        match file_of(src) {
            Some(_) if v.iter().any(|(s, _)| s == src) => {}
            Some(path) => v.push((src.to_string(), path)),
            None => logf!("{what}: refusing image src {src:?}"),
        }
    }
    v
}

/// [`image_files`] of a note, under the feed cache.
pub fn item_images(cache_dir: &Path, item: &ReadingItem) -> Vec<(String, PathBuf)> {
    image_files(&format!("item {}", item.id), &item.blocks, |src| {
        image_index(&item.id, src).map(|n| image_path(cache_dir, &item.id, n))
    })
}

/// Write an image file (parent dir, tmp + rename): refused once storage was handed back to USB.
pub fn write_image_file(path: &Path, body: &[u8]) -> Result<(), String> {
    // Refused (handed back): `Err("storage handed back to USB")`, nothing created.
    crate::lifecycle::guarded_write(|| {
        let dir = path.parent().ok_or("no parent")?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        feeds::cache::write_atomic(path, body).map_err(|e| e.to_string())
    })
    .map_err(|r| r.to_string())?
}

/// Fetch one image to `path` (tmp + rename); a failed or non-PGM response is logged and skipped.
fn fetch_image(
    http: &mut Transport,
    url: &str,
    bearer: Option<&str>,
    path: &Path,
    stop: &AtomicBool,
) -> bool {
    let from = Source {
        url,
        bearer,
        timeout: FETCH_TIMEOUT,
    };
    fetch_to(http, from, stop, What::Image("image"), |resp| {
        if ui::parse_pgm(&resp.body).is_none() {
            return Err("not a PGM".to_string());
        }
        write_image_file(path, &resp.body)
    })
}

/// Fetch every image of the item, replacing files already on disk (tmp + rename), so a re-fetch
/// for a changed rev never keeps old pixels (audit M1). `true` only if all succeeded (an invalid
/// src is refused and logged, never fetchable, so it does not keep the item stale). Called on the
/// network worker, inside its Wi-Fi window.
fn fetch_item_images(
    http: &mut Transport,
    cache: &Cache,
    base: &str,
    bearer: Option<&str>,
    item: &ReadingItem,
    stop: &AtomicBool,
) -> bool {
    let mut ok = true;
    for (src, path) in item_images(cache.dir(), item) {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        ok &= fetch_image(http, &format!("{base}/reading/{src}"), bearer, &path, stop);
    }
    ok
}

/// What an open reads of one image file: the decoded header size, and whether the whole file is a
/// readable PGM (what [`ui::parse_pgm`] accepts: valid strict header, both sides positive, the
/// raster complete).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImgHead {
    pub w: u32,
    pub h: u32,
    pub readable: bool,
}

/// Largest prefix the header pass reads (a header is ~15 bytes; the strict tokenizer allows any
/// run of whitespace, so a longer one counts as no header).
const HEAD_PREFIX_MAX: usize = 64 * 1024;

/// The header record of one file: a bounded prefix (grown while the header may continue) plus the
/// length from metadata; never the body. `None` = missing or no valid header.
fn head_of(path: &Path) -> Option<ImgHead> {
    use std::io::{Read, Seek};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut want = 64usize;
    loop {
        let mut buf = Vec::new();
        f.seek(std::io::SeekFrom::Start(0)).ok()?;
        let mut r = (&mut f).take(want as u64);
        r.read_to_end(&mut buf).ok()?;
        if let Some((w, h, off)) = feeds::pgm::header(&buf, feeds::pgm::Syntax::Strict) {
            let n = u64::from(w) * u64::from(h);
            let readable = w > 0 && h > 0 && len.saturating_sub(off as u64) >= n;
            return Some(ImgHead { w, h, readable });
        }
        let more = (buf.len() as u64) < len && buf.starts_with(b"P5") && want < HEAD_PREFIX_MAX;
        if !more {
            return None;
        }
        want *= 2;
    }
}

/// The header record of `files` ([`image_files`]), keyed by `src`: a file with a valid header (a missing file or garbage has no entry). Reads headers only.
pub fn image_heads(files: &[(String, PathBuf)]) -> HashMap<String, ImgHead> {
    files
        .iter()
        .filter_map(|(src, path)| Some((src.clone(), head_of(path)?)))
        .collect()
}

#[cfg(test)]
thread_local! {
    /// Image bodies read on this thread ([`read_image_body`]).
    static BODY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Image bodies read so far on this thread (tests).
#[cfg(test)]
pub fn body_reads() -> usize {
    BODY_READS.with(std::cell::Cell::get)
}

/// The whole image file at `path` (one of [`image_files`]); `None` when it cannot be read.
pub fn read_image_body(path: &Path) -> Option<Vec<u8>> {
    #[cfg(test)]
    BODY_READS.with(|c| c.set(c.get() + 1));
    std::fs::read(path).ok()
}

/// Eviction selection: the image directories (names) whose item id is not in `keep`.
pub fn stale_image_dirs(present: &[String], keep: &[String]) -> Vec<String> {
    present
        .iter()
        .filter(|d| !keep.contains(d))
        .cloned()
        .collect()
}

/// Policy: after every finished refresh (success or failure), remove `cache/img/<id>/` for every
/// id not in the cached reading index (the caller runs this whenever that index is readable). Only real (non-symlink) directories directly under `cache/img/` are removed.
pub fn evict_images(cache_dir: &Path, keep: &[String]) {
    // Refused (handed back): return early, nothing removed.
    let _ = crate::lifecycle::guarded_remove(|| evict_stale_images(cache_dir, keep));
}

fn evict_stale_images(cache_dir: &Path, keep: &[String]) {
    let root = cache_dir.join(IMG_DIR);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    let present: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    for d in stale_image_dirs(&present, keep) {
        match std::fs::remove_dir_all(root.join(&d)) {
            Ok(()) => logf!("evicted images of {d}"),
            Err(e) => logf!("evict images of {d}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::cache::{CacheError, Cached};
    use ui::Feed;

    /// The same classification `session::feeds::Outcome::feed` makes, on a fresh read.
    fn classify<T>(r: Result<Option<Cached<T>>, CacheError>, stale_after: u64) -> Feed<T> {
        match r {
            Ok(Some(c)) if c.is_stale(stale_after) => Feed::Stale(c),
            Ok(Some(c)) => Feed::Fresh(c),
            Ok(None) => Feed::Missing(None),
            Err(e) => Feed::Missing(Some(e.to_string())),
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-img-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn image_src_validation() {
        assert_eq!(image_index("abc-1_X", "abc-1_X/img/0.pgm"), Some(0));
        assert_eq!(image_index("abc", "abc/img/12.pgm"), Some(12));
        assert_eq!(image_index("abc", "other/img/0.pgm"), None, "other item");
        assert_eq!(image_index("abc", "abc/img/../../x.pgm"), None, "traversal");
        assert_eq!(image_index("..", "../img/0.pgm"), None, "traversal id");
        assert_eq!(image_index("abc", "../abc/img/0.pgm"), None);
        assert_eq!(image_index("abc", "abc/img/x.pgm"), None, "non-digit");
        assert_eq!(image_index("abc", "abc/img/-1.pgm"), None);
        assert_eq!(image_index("abc", "abc/img/.pgm"), None);
        assert_eq!(image_index("abc", "abc/img/0.png"), None, "extension");
        assert_eq!(image_index("abc", "abc/img/0.pgm/"), None, "trailing");
        assert_eq!(image_index("abc", "/abc/img/0.pgm"), None, "absolute");
        assert_eq!(image_index("abc", "abc/pics/0.pgm"), None);
        let long = "a".repeat(65);
        assert_eq!(image_index(&long, &format!("{long}/img/0.pgm")), None);
        let over = "a".repeat(52);
        assert_eq!(
            image_index(&over, &format!("{over}/img/0.pgm")),
            None,
            "over the id bound"
        );
        assert_eq!(image_index("a b", "a b/img/0.pgm"), None);
    }

    #[test]
    fn image_path_layout() {
        assert_eq!(
            image_path(Path::new("/mnt/us/datapad/cache"), "abc", 3),
            PathBuf::from("/mnt/us/datapad/cache/img/abc/3.pgm")
        );
    }

    #[test]
    fn eviction_selection_and_removal() {
        let present = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let keep = vec!["b".to_string(), "zzz".to_string()];
        assert_eq!(stale_image_dirs(&present, &keep), ["a", "c"]);
        assert!(stale_image_dirs(&present, &present).is_empty());

        let d = tmp("evict");
        for id in ["a", "b"] {
            std::fs::create_dir_all(d.join("img").join(id)).unwrap();
            std::fs::write(d.join("img").join(id).join("0.pgm"), b"x").unwrap();
        }
        std::fs::write(d.join("reading-item-a.json"), b"{}").unwrap();
        std::fs::write(d.join("img").join("stray-file"), b"x").unwrap();
        // Storage handed back to USB: no eviction at all.
        let marker = d.join("usb-marker");
        crate::lifecycle::test_marker(&marker);
        crate::lifecycle::mark_handback().unwrap();
        evict_images(&d, &["b".to_string()]);
        assert!(d.join("img/a").exists(), "marker: no eviction");
        crate::lifecycle::clear_stale_marker();
        evict_images(&d, &["b".to_string()]);
        assert!(!d.join("img/a").exists());
        assert!(d.join("img/b/0.pgm").exists());
        assert!(
            d.join("reading-item-a.json").exists(),
            "outside img/ untouched"
        );
        assert!(
            d.join("img/stray-file").exists(),
            "plain files are not dirs"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn image_heads_record_valid_headers_and_readability() {
        let d = tmp("load");
        let it: ReadingItem = serde_json::from_value(serde_json::json!({
            "id":"abc","title":"t","blocks":[
              {"kind":"image","level":null,"src":"abc/img/0.pgm","w":2,"h":1,"alt":"a"},
              {"kind":"image","level":null,"src":"abc/img/1.pgm","w":2,"h":1,"alt":"b"},
              {"kind":"image","level":null,"src":"abc/img/2.pgm","w":2,"h":1,"alt":"c"},
              {"kind":"image","level":null,"src":"zzz/img/0.pgm","w":2,"h":1,"alt":"d"},
              {"kind":"image","level":null,"src":null,"w":2,"h":1,"alt":"e"},
              {"kind":"image","level":null,"src":"abc/img/3.pgm","w":2,"h":1,"alt":"f"},
              {"kind":"image","level":null,"src":"abc/img/4.pgm","w":2,"h":1,"alt":"g"},
              {"kind":"image","level":null,"src":"abc/img/5.pgm","w":2,"h":1,"alt":"h"}]
        }))
        .unwrap();
        let dir = d.join("img/abc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0.pgm"), b"P5\n2 1\n255\n\x11\x22").unwrap();
        std::fs::write(dir.join("1.pgm"), b"garbage").unwrap();
        // A valid header with a short raster: dims known, not readable.
        std::fs::write(dir.join("3.pgm"), b"P5\n2 1\n255\n\x11").unwrap();
        // A header longer than the first prefix (the strict tokenizer allows any whitespace run).
        let mut long = b"P5".to_vec();
        long.extend(std::iter::repeat_n(b' ', 300));
        long.extend_from_slice(b"2 1 255\n\x11\x22\x33");
        std::fs::write(dir.join("4.pgm"), &long).unwrap();
        // A zero side is never readable.
        std::fs::write(dir.join("5.pgm"), b"P5\n0 1\n255\n").unwrap();
        let m = image_heads(&item_images(&d, &it));
        let head = |w, h, readable| ImgHead { w, h, readable };
        assert_eq!(m.len(), 4, "good, short, long-header and zero-side only");
        assert_eq!(m["abc/img/0.pgm"], head(2, 1, true));
        assert_eq!(m["abc/img/3.pgm"], head(2, 1, false));
        assert_eq!(m["abc/img/4.pgm"], head(2, 1, true));
        assert_eq!(m["abc/img/5.pgm"], head(0, 1, false));
        // Every file agrees with the whole-file parse the layout used before.
        for (src, h) in &m {
            let n = image_index("abc", src).unwrap();
            let bytes = std::fs::read(image_path(&d, "abc", n)).unwrap();
            assert_eq!(ui::parse_pgm(&bytes).is_some(), h.readable, "{src}");
        }
        assert_eq!(body_reads(), 0, "headers never read a body");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn with_urls(c: &mut Config) {
        c.weather_url = Some("http://192.0.2.2:4770/api/forecast/summary".into());
        c.rate_limits_url = Some("http://192.0.2.2:4710/api/rate-limits/current".into());
        c.daily_url = Some("http://192.0.2.2:4710/api/daily".into());
        c.astro_url = Some("http://192.0.2.2:4770/api/forecast".into());
    }

    #[test]
    fn jobs_default_config_has_no_url_jobs() {
        let mut c = Config::default();
        assert!(jobs(&c, AwayMode::None, "2026-11-12").is_empty());
        c.reading.url = Some("http://h:9/".into());
        let j = jobs(&c, AwayMode::None, "2026-11-12");
        assert_eq!(j.len(), 1);
        assert_eq!(j[0].0, K_READING);
    }

    #[test]
    fn jobs_mixed_config_only_configured_in_order() {
        let mut c = Config {
            weather_url: Some("http://192.0.2.2:1/w".into()),
            astro_url: Some("http://192.0.2.2:2/a".into()),
            ..Config::default()
        };
        let j = jobs(&c, AwayMode::None, "2026-11-12");
        let got: Vec<_> = j.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        assert_eq!(
            got,
            [
                (K_WEATHER, "http://192.0.2.2:1/w"),
                (K_ASTRO, "http://192.0.2.2:2/a")
            ]
        );
        // an empty daily URL never becomes a bare "?from=" job
        c.rate_limits_url = Some("http://192.0.2.2:3/r".into());
        let j = jobs(&c, AwayMode::None, "2026-11-12");
        let keys: Vec<_> = j.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(keys, [K_WEATHER, K_RATE, K_ASTRO]);
    }

    #[test]
    fn cached_value_under_disabled_key_still_loads() {
        let dir = std::env::temp_dir().join(format!("datapad-disabled-{}", std::process::id()));
        let cache = Cache::new(&dir);
        cache.write_at(K_ASTRO, r#"{"days":[]}"#, 1000).unwrap();
        let c = Config::default();
        assert!(jobs(&c, AwayMode::None, "2026-11-12")
            .iter()
            .all(|j| j.0 != K_ASTRO));
        let f: Feed<ui::Astro> = classify(cache.read_at(K_ASTRO, 1000 + 10), 3600);
        assert!(matches!(f, Feed::Fresh(_)));
        let f: Feed<ui::Astro> = classify(cache.read_at(K_ASTRO, 1000 + 3601), 3600);
        assert!(matches!(f, Feed::Stale(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jobs_and_reading_config() {
        let mut c = Config::default();
        with_urls(&mut c);
        let j = jobs(&c, AwayMode::None, "2026-11-12");
        assert_eq!(j.len(), 4);
        assert_eq!(
            (j[3].0.as_str(), j[3].1.as_str()),
            (K_ASTRO, "http://192.0.2.2:4770/api/forecast")
        );
        assert_eq!(
            j[2].1,
            "http://192.0.2.2:4710/api/daily?from=2026-11-12&to=2026-11-12"
        );
        c.reading.url = Some("http://h:9/".into());
        c.reading.token = Some("tok".into());
        let j = jobs(&c, AwayMode::None, "2026-11-12");
        assert_eq!(j[4].1, "http://h:9/reading/index.json");
        assert_eq!(j[4].2.as_deref(), Some("tok"));
        assert!(j.iter().all(|x| x.0 != "status" && x.0 != "fleet"));
        assert_eq!(j.len(), 5, "no away job in mode none");
        let j = jobs(&c, AwayMode::Mixed, "2026-11-12");
        assert_eq!(j[5].0, K_AWAY);
        assert_eq!(j[5].1, "http://h:9/away/index.json");
        assert_eq!(j[5].2.as_deref(), Some("tok"));
        assert!(item_key("abc-1").len() <= 64);
    }

    #[test]
    fn classify_fresh_stale_missing() {
        let dir = std::env::temp_dir().join(format!("datapad-app-{}", std::process::id()));
        let cache = Cache::new(&dir);
        cache.write_at(K_ASTRO, r#"{"days":[]}"#, 1000).unwrap();
        let f: Feed<ui::Astro> = classify(cache.read_at(K_ASTRO, 1000 + 3600), 3600);
        assert!(matches!(f, Feed::Fresh(_)));
        let f: Feed<ui::Astro> = classify(cache.read_at(K_ASTRO, 1000 + 3601), 3600);
        assert!(matches!(f, Feed::Stale(_)));
        let f: Feed<ui::Astro> = classify(cache.read_at("nope", 0), 3600);
        assert_eq!(f, Feed::Missing(None));
        let _ = std::fs::remove_dir_all(dir);
    }
}
