//! `datapad run`: the device session (takeover, input, scheduler, feeds, screens, restore).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use feeds::cache::{now_secs, Cache, CacheError, Cached};
use feeds::http::{get_with, post_json_with, HttpError};
use feeds::models::{parse_daily, BlockKind, ReadingRevs};
use screen::{Framebuffer, Orientation, Oriented, Rect, Screen, UpdateMode, Waveform};
use ui::{
    CardId, DashboardInput, DeviceStatus, Feed, Fonts, Frame, ReadingIndex, ReadingItem, Target,
};

use crate::clock;
use crate::coalesce;
use crate::config::{self, clamp_levels, Config, NavPolicy, State, Wf};
use crate::input::{decode_event, is_power_press, Dir, Gesture, RawEvent, Recogniser, EVENT_SIZE};
use crate::logf;
use crate::net::{self, Fetched, Job, Net, NetDone, NetHandle, Outbox, RealWifi};
use crate::sched::{power_press, Redraw, Scheduler, Tick, Turns};
use crate::sysops::{self, RealOps, SystemOps, POWERD};
use crate::watchdog::{clean_marker_path, signal_pid, SIGTERM};

pub const HEARTBEAT: &str = "/tmp/datapad.heartbeat";
const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const WAIT: Duration = Duration::from_secs(5);

/// Process-wide restore state: the panic hook, signal path and normal exit share one flag.
static RESTORED: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static WATCHDOG_PID: AtomicI32 = AtomicI32::new(0);
static HEARTBEAT_N: Mutex<u64> = Mutex::new(0);
static TOOK_OVER: OnceLock<()> = OnceLock::new();

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    fn setsid() -> i32;
}

extern "C" fn on_signal(_sig: i32) {
    // Async-signal-safe: only an atomic store; the main loop restores within a second.
    STOP.store(true, Ordering::SeqCst);
}

fn install_signals() {
    for sig in [1, 2, 15] {
        // SAFETY: `on_signal` is an `extern "C" fn(i32)` that only touches an atomic.
        unsafe {
            signal(sig, on_signal as extern "C" fn(i32) as usize);
        }
    }
}

/// Restore (once), then write the clean marker and stop the watchdog. Safe from the panic hook.
pub fn finish() {
    if TOOK_OVER.get().is_some() {
        sysops::restore(&mut RealOps, &RESTORED);
    }
    let _ = std::fs::write(clean_marker_path(HEARTBEAT), b"clean\n");
    let wd = WATCHDOG_PID.swap(0, Ordering::SeqCst);
    if wd > 0 {
        signal_pid(wd, SIGTERM);
    }
}

fn beat() {
    if let Ok(mut n) = HEARTBEAT_N.try_lock() {
        *n += 1;
        let _ = std::fs::write(HEARTBEAT, format!("{}\n", *n));
    }
}

fn spawn_watchdog() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args([
        "watchdog",
        "--pid",
        &std::process::id().to_string(),
        "--heartbeat",
        HEARTBEAT,
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    // SAFETY: the closure runs in the forked child before exec and only calls setsid(2), which is
    // async-signal-safe; its failure is ignored (the child still runs, just in our session).
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| format!("spawn watchdog: {e}"))?;
    WATCHDOG_PID.store(child.id() as i32, Ordering::SeqCst);
    logf!("watchdog pid {}", child.id());
    // Reap it in the background so a finished watchdog never lingers as a zombie.
    std::thread::spawn(move || {
        let mut c = child;
        let _ = c.wait();
    });
    Ok(())
}

/// What the input threads send to the session loop.
enum In {
    Touch(RawEvent),
    /// event0 KEY_POWER value 1.
    Power,
    /// A network worker result.
    Net(NetDone),
}

fn input_thread(tx: mpsc::Sender<(Instant, In)>) {
    let Some(f) = sysops::touch_file().and_then(|f| f.try_clone().ok()) else {
        logf!("input: touch node not open, no input");
        return;
    };
    std::thread::spawn(move || {
        let mut f: File = f;
        let mut b = [0u8; EVENT_SIZE];
        loop {
            if let Err(e) = f.read_exact(&mut b) {
                logf!("input: read failed: {e}");
                return;
            }
            if tx
                .send((Instant::now(), In::Touch(decode_event(&b))))
                .is_err()
            {
                return;
            }
        }
    });
}

/// The power key node: opened read-only and never grabbed, so powerd keeps seeing the key too.
const POWER_KEY: &str = "/dev/input/event0";

fn power_thread(tx: mpsc::Sender<(Instant, In)>) {
    let mut f = match File::open(POWER_KEY) {
        Ok(f) => f,
        Err(e) => {
            logf!("power key: open {POWER_KEY}: {e}; no away screen this session");
            return;
        }
    };
    logf!("power key: reading {POWER_KEY} (no grab)");
    std::thread::spawn(move || {
        let mut b = [0u8; EVENT_SIZE];
        loop {
            if let Err(e) = f.read_exact(&mut b) {
                logf!("power key: read failed: {e}");
                return;
            }
            if is_power_press(decode_event(&b)) && tx.send((Instant::now(), In::Power)).is_err() {
                return;
            }
        }
    });
}

// ---- feeds ----

pub const K_WEATHER: &str = "weather";
pub const K_RATE: &str = "rate-limits";
pub const K_DAILY: &str = "daily";
pub const K_STATUS: &str = "status";
pub const K_READING: &str = "reading-index";

pub fn classify<T>(r: Result<Option<Cached<T>>, CacheError>, stale_after: u64) -> Feed<T> {
    match r {
        Ok(Some(c)) if c.is_stale(stale_after) => Feed::Stale(c),
        Ok(Some(c)) => Feed::Fresh(c),
        Ok(None) => Feed::Missing(None),
        Err(e) => Feed::Missing(Some(e.to_string())),
    }
}

pub fn item_key(id: &str) -> String {
    format!("reading-item-{id}")
}

/// Fetch jobs `(cache key, url, bearer)` for one refresh.
pub fn jobs(cfg: &Config, today: &str) -> Vec<(String, String, Option<String>)> {
    let mut v = vec![
        (K_WEATHER.into(), cfg.weather_url.clone(), None),
        (K_RATE.into(), cfg.rate_limits_url.clone(), None),
        (
            K_DAILY.into(),
            format!("{}?from={today}&to={today}", cfg.daily_url),
            None,
        ),
        (K_STATUS.into(), cfg.status_url.clone(), None),
    ];
    if let Some(base) = cfg.reading_base() {
        v.push((
            K_READING.into(),
            format!("{base}/reading/index.json"),
            cfg.reading.token.clone(),
        ));
    }
    v
}

fn fetch_into(cache: &Cache, key: &str, url: &str, bearer: Option<&str>) -> bool {
    let r = get_with(url, FETCH_TIMEOUT, bearer)
        .map_err(|e| e.to_string())
        .and_then(|resp| resp.text().map(str::to_string).map_err(|e| e.to_string()))
        .and_then(|body| cache.write(key, &body).map_err(|e| e.to_string()));
    let ok = r.is_ok();
    match r {
        Ok(()) => logf!("fetch {key}: ok"),
        Err(e) => logf!("fetch {key} ({url}): {e}"),
    }
    beat();
    ok
}

/// Cache key of the rev store: `{ "<item id>": "<index rev the cached copy was fetched against>" }`.
/// One map (not a key per item: `reading-rev-<64-char id>` would exceed the 64-byte key limit),
/// written only by the network worker, after an item's JSON and all its images succeeded.
pub const K_REVS: &str = "reading-revs";

/// `id -> rev` of the cached reading index (`None` = the exporter sent no rev).
fn index_revs(cache: &Cache) -> Option<HashMap<String, Option<String>>> {
    let c = cache.read::<ReadingRevs>(K_READING).ok().flatten()?;
    Some(c.value.items.into_iter().map(|e| (e.id, e.rev)).collect())
}

fn stored_revs(cache: &Cache) -> HashMap<String, String> {
    cache
        .read::<HashMap<String, String>>(K_REVS)
        .ok()
        .flatten()
        .map(|c| c.value)
        .unwrap_or_default()
}

fn item_cached(cache: &Cache, id: &str) -> bool {
    matches!(cache.read::<ReadingItem>(&item_key(id)), Ok(Some(c)) if c.value.id == id)
}

/// Uncached, or stale by rev ([`net::needs_fetch`]).
fn item_needs_fetch(cache: &Cache, id: &str) -> bool {
    let index_rev = index_revs(cache).and_then(|m| m.get(id).cloned().flatten());
    let stored = stored_revs(cache).remove(id);
    net::needs_fetch(
        item_cached(cache, id),
        index_rev.as_deref(),
        stored.as_deref(),
    )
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

/// The device side of [`Net`]: plain HTTP into the file cache (runs on the worker thread).
struct DeviceNet {
    cfg: Config,
    cache: Cache,
}

impl Net for DeviceNet {
    fn refresh(&mut self, stop: &AtomicBool) {
        let jobs = jobs(&self.cfg, &clock::iso_date(&clock::local(now_secs())));
        for (k, u, b) in &jobs {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            fetch_into(&self.cache, k, u, b.as_deref());
        }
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
        if !id_ok(id) {
            logf!("item {id:?}: refusing id");
            return fail;
        }
        let token = self.cfg.reading.token.clone();
        let key = item_key(id);
        let url = format!("{base}/reading/{id}.json");
        fetch_into(&self.cache, &key, &url, token.as_deref());
        let item = match self.cache.read::<ReadingItem>(&key) {
            Ok(Some(c)) if c.value.id == id => c.value,
            _ => return fail,
        };
        let complete = fetch_item_images(&self.cache, &base, token.as_deref(), &item, stop);
        if complete {
            record_rev(&self.cache, id);
        }
        Fetched {
            json: true,
            complete,
        }
    }

    fn post_read(&mut self, id: &str, read: bool) -> Result<u16, String> {
        let base = self.cfg.reading_base().ok_or("reading not configured")?;
        if !id_ok(id) {
            return Ok(404);
        }
        let r = post_json_with(
            &format!("{base}/reading/{id}/read"),
            FETCH_TIMEOUT,
            self.cfg.reading.token.as_deref(),
            &format!("{{\"read\":{read}}}"),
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

fn id_ok(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The image index `n` of a wire `src`, only if it is exactly `<item_id>/img/<digits>.pgm` for the
/// item being opened and `item_id` is `[0-9a-zA-Z_-]{1,64}`. Anything else is `None`.
pub fn image_index(item_id: &str, src: &str) -> Option<u32> {
    if !id_ok(item_id) {
        return None;
    }
    let mut it = src.split('/');
    let (id, img, file) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || id != item_id || img != "img" {
        return None;
    }
    let n = file.strip_suffix(".pgm")?;
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// `<cache>/img/<item id>/<n>.pgm`.
fn image_path(cache_dir: &Path, item_id: &str, n: u32) -> PathBuf {
    cache_dir
        .join(IMG_DIR)
        .join(item_id)
        .join(format!("{n}.pgm"))
}

/// Valid `(src, n)` pairs of an item's image blocks (invalid srcs are logged and skipped).
fn item_images(item: &ReadingItem) -> Vec<(String, u32)> {
    let mut v = Vec::new();
    for b in &item.blocks {
        if b.kind != BlockKind::Image {
            continue;
        }
        let Some(src) = b.src.as_deref() else {
            continue;
        };
        match image_index(&item.id, src) {
            Some(n) => v.push((src.to_string(), n)),
            None => logf!("item {}: refusing image src {src:?}", item.id),
        }
    }
    v
}

/// Fetch one image to `path` (tmp + rename); a failed or non-PGM response is logged and skipped.
fn fetch_image(url: &str, bearer: Option<&str>, path: &Path) -> bool {
    let r = get_with(url, FETCH_TIMEOUT, bearer)
        .map_err(|e| e.to_string())
        .and_then(|resp| {
            if ui::parse_pgm(&resp.body).is_none() {
                return Err("not a PGM".to_string());
            }
            let dir = path.parent().ok_or("no parent")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let tmp = path.with_extension("pgm.tmp");
            let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&resp.body)
                .and_then(|()| f.sync_all())
                .map_err(|e| e.to_string())?;
            std::fs::rename(&tmp, path).map_err(|e| e.to_string())
        });
    let ok = r.is_ok();
    match r {
        Ok(()) => logf!("image {url}: ok"),
        Err(e) => logf!("image {url}: {e}"),
    }
    beat();
    ok
}

/// Fetch every image of the item, replacing files already on disk (tmp + rename), so a re-fetch
/// for a changed rev never keeps old pixels (audit M1). `true` only if all succeeded (an invalid
/// src is refused and logged, never fetchable, so it does not keep the item stale). Called on the
/// network worker, inside its Wi-Fi window.
fn fetch_item_images(
    cache: &Cache,
    base: &str,
    bearer: Option<&str>,
    item: &ReadingItem,
    stop: &AtomicBool,
) -> bool {
    let mut ok = true;
    for (src, n) in item_images(item) {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let path = image_path(cache.dir(), &item.id, n);
        ok &= fetch_image(&format!("{base}/reading/{src}"), bearer, &path);
    }
    ok
}

/// The item's on-disk images keyed by `src` (raw PGM bytes; the reader validates sizes).
fn load_images(cache_dir: &Path, item: &ReadingItem) -> HashMap<String, Vec<u8>> {
    item_images(item)
        .into_iter()
        .filter_map(|(src, n)| {
            let bytes = std::fs::read(image_path(cache_dir, &item.id, n)).ok()?;
            ui::parse_pgm(&bytes)?;
            Some((src, bytes))
        })
        .collect()
}

/// Eviction selection: the image directories (names) whose item id is not in `keep`.
pub fn stale_image_dirs(present: &[String], keep: &[String]) -> Vec<String> {
    present
        .iter()
        .filter(|d| !keep.contains(d))
        .cloned()
        .collect()
}

/// Policy: after a successful reading-index refresh, remove `cache/img/<id>/` for every id not in
/// the new index. Only real (non-symlink) directories directly under `cache/img/` are removed.
fn evict_images(cache_dir: &Path, keep: &[String]) {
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

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Dashboard,
    Index {
        page: usize,
    },
    /// `from` is the index page the item was opened from (Back returns there).
    Item {
        item: Box<ReadingItem>,
        page: usize,
        from: usize,
    },
}

struct Session {
    cfg: Config,
    cache: Cache,
    fonts: Fonts,
    view: View,
    /// Raw PGM bytes of the open item's images, keyed by wire `src` (loaded when it is opened).
    images: HashMap<String, Vec<u8>>,
    pages: usize,
    frame: Option<Frame>,
    wifi_note: String,
    last_refresh: Option<String>,
    battery: Option<u8>,
    orientation: Orientation,
    /// Selected light segment 0..=2.
    light: u8,
    /// Mark-read outbox, shared with the network worker.
    outbox: Arc<Mutex<Outbox>>,
    /// A Refresh is queued or running.
    busy: bool,
    /// An uncached open waiting on its `Fetch` (index row drawn busy).
    pending: Option<String>,
}

impl Session {
    fn reading_feed(&self, now: u64) -> Feed<ReadingIndex> {
        if self.cfg.reading_base().is_none() {
            return Feed::Missing(Some("not configured".into()));
        }
        classify(self.cache.read_at(K_READING, now), self.cfg.stale_after())
    }

    fn dashboard_input(&self, now: u64) -> DashboardInput {
        let l = clock::local(now);
        let sa = self.cfg.stale_after();
        DashboardInput {
            clock: clock::hhmm(&l),
            date: clock::long_date(&l),
            device: DeviceStatus {
                battery_pct: self.battery,
                wifi: self.wifi_note.clone(),
                last_refresh: self.last_refresh.clone(),
            },
            weather: classify(self.cache.read_at(K_WEATHER, now), sa),
            rate_limits: classify(self.cache.read_at(K_RATE, now), sa),
            daily: classify(
                self.cache
                    .read_with(K_DAILY, now, |v| parse_daily(&v.to_string())),
                sa,
            ),
            status: classify(self.cache.read_at(K_STATUS, now), sa),
            reading: self.reading_feed(now),
            light: self.light,
            busy: self.busy,
        }
    }

    fn read_set(&self) -> HashSet<String> {
        self.outbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read_set()
    }

    fn render(&mut self, now: u64) {
        let (frame, pages) = match &self.view {
            View::Dashboard => (
                ui::dashboard(&self.fonts, &self.dashboard_input(now), self.orientation),
                1,
            ),
            View::Index { page } => ui::reading_index(
                &self.fonts,
                &self.reading_feed(now),
                *page,
                self.orientation,
                &self.read_set(),
                self.pending.as_deref(),
            ),
            View::Item { item, page, .. } => {
                let images = &self.images;
                let look = |src: &str| {
                    let (w, h, data) = ui::parse_pgm(images.get(src)?)?;
                    Some(ui::Gray { w, h, data })
                };
                let marked = self
                    .outbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .marked(&item.id);
                ui::reading_item_with(&self.fonts, item, *page, self.orientation, marked, &look)
            }
        };
        self.pages = pages.max(1);
        self.view = clamp_index(
            std::mem::replace(&mut self.view, View::Dashboard),
            self.pages,
        );
        self.frame = Some(frame);
    }

    fn card_needs_refresh(&self, card: &CardId, now: u64) -> bool {
        let d = self.dashboard_input(now);
        let fresh = |n: Option<String>| n.is_none();
        match card {
            CardId::Weather => !fresh(d.weather.note()),
            CardId::TokenBurn => !fresh(d.rate_limits.note()) || !fresh(d.daily.note()),
            CardId::Fleet => !fresh(d.status.note()),
            CardId::Clock | CardId::Reading => false,
        }
    }

    /// A finished Refresh (worker result): clear busy, note Wi-Fi, set `last_refresh`, evict images
    /// and confirmed marks the new index no longer lists. Returns the index ids in order.
    fn refresh_done(&mut self, r: &Result<(), String>) -> Vec<String> {
        self.busy = false;
        match r {
            Ok(()) => self.wifi_note = "off".into(),
            Err(e) => {
                logf!("refresh: wi-fi: {e}");
                self.wifi_note = "refused".into();
            }
        }
        let mut ids = Vec::new();
        if let Ok(Some(c)) = self.cache.read::<ReadingIndex>(K_READING) {
            ids = c.value.items.into_iter().map(|e| e.id).collect();
            evict_images(self.cache.dir(), &ids);
            if r.is_ok() {
                let listed: HashSet<String> = ids.iter().cloned().collect();
                self.outbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .prune_confirmed(&listed);
            }
        }
        self.last_refresh = Some(clock::hhmm(&clock::local(now_secs())));
        ids
    }

    /// Open `id` from the cache only (never brings Wi-Fi up). Images on disk are shown, the rest
    /// are placeholders. `None` = not cached.
    fn open_cached(&mut self, id: &str) -> Option<ReadingItem> {
        let item = match self.cache.read::<ReadingItem>(&item_key(id)) {
            Ok(Some(c)) => c.value,
            Ok(None) => return None,
            Err(e) => {
                logf!("item {id}: cache: {e}");
                return None;
            }
        };
        // Images are keyed to the id that was opened, never to an id the payload claims.
        self.images = if item.id == id {
            load_images(self.cache.dir(), &item)
        } else {
            logf!("item {id}: payload id {:?} differs; no images", item.id);
            HashMap::new()
        };
        Some(item)
    }

    /// Item ids of the reading rows on the frame (the visible index page).
    fn visible_rows(&self) -> Vec<String> {
        self.frame
            .iter()
            .flat_map(|f| f.targets.iter())
            .filter_map(|(_, t)| match t {
                Target::ReadingRow(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }
}

/// A semantic event set aside by the page-turn drain, processed first on the next loop iteration.
enum Held {
    Gesture(Gesture, Instant),
    Power,
    Net(NetDone),
}

/// The page-turn target a swipe maps to (index and item views only).
fn swipe_target(view: &View, d: Dir) -> Option<Target> {
    match (view, d) {
        (View::Index { .. } | View::Item { .. }, Dir::Left) => Some(Target::NextPage),
        (View::Index { .. } | View::Item { .. }, Dir::Right) => Some(Target::PrevPage),
        _ => None,
    }
}

/// The current page of a paged view.
fn page_of(view: &View) -> usize {
    match view {
        View::Index { page } | View::Item { page, .. } => *page,
        View::Dashboard => 0,
    }
}

/// The same view at `page` (the dashboard has none).
fn with_page(view: View, page: usize) -> View {
    match view {
        View::Index { .. } => View::Index { page },
        View::Item { item, from, .. } => View::Item { item, page, from },
        v => v,
    }
}

/// An index view's page clamped to the rendered page count (other views unchanged).
pub fn clamp_index(view: View, pages: usize) -> View {
    match view {
        View::Index { page } => View::Index {
            page: page.min(pages.max(1) - 1),
        },
        v => v,
    }
}

/// What a tap on `target` does to the view; `None` = not a navigation.
pub fn navigate(view: &View, target: &Target, pages: usize) -> Option<View> {
    let last = pages.max(1) - 1;
    match (view, target) {
        (View::Dashboard, Target::Card(CardId::Reading)) => Some(View::Index { page: 0 }),
        (View::Index { .. }, Target::Back) => Some(View::Dashboard),
        (View::Item { from, .. }, Target::Back) => Some(View::Index { page: *from }),
        (View::Index { page }, Target::PrevPage) if *page > 0 => {
            Some(View::Index { page: page - 1 })
        }
        (View::Index { page }, Target::NextPage) if *page < last => {
            Some(View::Index { page: page + 1 })
        }
        (View::Item { item, page, from }, Target::PrevPage) if *page > 0 => Some(View::Item {
            item: item.clone(),
            page: page - 1,
            from: *from,
        }),
        (View::Item { item, page, from }, Target::NextPage) if *page < last => Some(View::Item {
            item: item.clone(),
            page: page + 1,
            from: *from,
        }),
        _ => None,
    }
}

struct Display {
    fb: Oriented<Framebuffer>,
    marker: u32,
    /// Waveform of the minute partials (config `waveforms.clock`).
    clock: Waveform,
}

/// When an update was submitted and (if waited on) completed.
#[derive(Clone, Copy, Default)]
struct Timing {
    submitted: Option<Instant>,
    complete: Option<Instant>,
}

impl Display {
    fn update(
        &mut self,
        surface: &screen::Surface,
        rect: Rect,
        wf: Waveform,
        mode: UpdateMode,
    ) -> Timing {
        self.marker = self.marker.wrapping_add(1).max(1);
        let m = self.marker;
        let mut t = Timing::default();
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, mode, m))
            .and_then(|_| {
                t.submitted = Some(Instant::now());
                self.fb.wait(m, WAIT)
            });
        match r {
            Ok(_) => t.complete = Some(Instant::now()),
            Err(e) => logf!("display update {rect:?} {wf:?}: {e}"),
        }
        t
    }

    /// Present and submit without waiting on the marker (the touch-down highlight).
    fn flash(&mut self, surface: &screen::Surface, rect: Rect, wf: Waveform) {
        self.marker = self.marker.wrapping_add(1).max(1);
        let m = self.marker;
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, UpdateMode::Partial, m));
        if let Err(e) = r {
            logf!("display flash {rect:?} {wf:?}: {e}");
        }
    }

    /// The whole frame in one update.
    fn whole(&mut self, frame: &Frame, wf: Waveform, mode: UpdateMode) -> Timing {
        let (w, h) = frame.size();
        self.update(&frame.surface, Rect::new(0, 0, w, h), wf, mode)
    }

    fn draw(&mut self, frame: &Frame, how: Redraw) {
        match how {
            Redraw::None => {}
            Redraw::Full => {
                self.whole(frame, Waveform::Gc16, UpdateMode::Full);
            }
            Redraw::Partial => {
                for r in &frame.dynamic {
                    self.update(&frame.surface, *r, self.clock, UpdateMode::Partial);
                }
            }
        }
    }
}

/// The next nav redraw's waveform and mode, logged so device observations match the log.
fn nav_redraw(p: &mut NavPolicy) -> (Waveform, UpdateMode) {
    let r = p.next();
    match r.1 {
        UpdateMode::Full => logf!("nav redraw: full {:?}", r.0),
        UpdateMode::Partial => logf!("nav redraw: partial {:?}", r.0),
    }
    r
}

/// Invert a `border`-px outline of `r` in place (clipped to the surface). Inversion is its own
/// inverse, so a second call restores the surface.
pub fn invert_outline(s: &mut screen::Surface, r: Rect, border: u32) {
    let (sw, sh) = (s.width() as i32, s.height() as i32);
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = (r.x + r.w as i32).min(sw);
    let y1 = (r.y + r.h as i32).min(sh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let b = border as i32;
    for y in y0..y1 {
        let edge_row = y < r.y + b || y >= r.y + r.h as i32 - b;
        let xs: Vec<i32> = if edge_row {
            (x0..x1).collect()
        } else {
            (x0..x1)
                .filter(|x| *x < r.x + b || *x >= r.x + r.w as i32 - b)
                .collect()
        };
        // Runs of consecutive x, inverted pixel by pixel through one blit per run.
        let mut i = 0;
        while i < xs.len() {
            let start = xs[i];
            let mut row = Vec::new();
            while i < xs.len() && xs[i] == start + row.len() as i32 {
                row.push(255 - s.pixel(xs[i] as u32, y as u32).unwrap_or(255));
                i += 1;
            }
            let _ = s.blit(&row, row.len() as u32, 1, start, y);
        }
    }
}

/// Logs what the device offers for local time, then applies the configured `TZ` override. Runs before
/// any thread or child is spawned (the watchdog inherits the environment).
fn apply_tz(tz: Option<&str>) {
    let env_tz = std::env::var("TZ").unwrap_or_else(|_| "<unset>".into());
    let etc = std::fs::read_link("/etc/localtime")
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| {
            std::fs::metadata("/etc/localtime")
                .map_or_else(|_| "<absent>".into(), |m| format!("<file {} B>", m.len()))
        });
    logf!("tz: env TZ={env_tz}, /etc/localtime -> {etc}");
    if let Some(tz) = tz.map(str::trim).filter(|t| !t.is_empty()) {
        clock::set_tz(tz);
        logf!("tz: config tz={tz} applied");
    }
    let now = now_secs();
    let l = clock::local(now);
    let utc_min = (now / 60) % (24 * 60);
    logf!(
        "tz: local {:02}:{:02}, utc {:02}:{:02}",
        l.hour,
        l.minute,
        utc_min / 60,
        utc_min % 60
    );
}

pub fn run() -> i32 {
    crate::log::init("datapad");
    logf!("datapad {} starting", env!("FLEET_BUILD_ID"));
    let (cfg, err) = Config::load(config::DEFAULT_PATH);
    if let Some(e) = err {
        logf!("config: {e}; running on defaults");
    }
    apply_tz(cfg.tz.as_deref());
    let _ = std::fs::remove_file(clean_marker_path(HEARTBEAT));
    beat();
    let (state, err) = State::load(Path::new(config::STATE_PATH));
    if let Some(e) = err {
        logf!("state: {e}; using defaults");
    }
    logf!(
        "state: orientation {:?}, light {}",
        state.orientation,
        state.light
    );
    let (wf, errs) = cfg.waveforms.resolve();
    for e in errs {
        logf!("config: {e}");
    }
    logf!(
        "waveforms: {wf:?} (nav_mode {:?}, nav_full_every {})",
        wf.nav_mode,
        wf.nav_full_every
    );
    let (glyphs, gerr) = cfg.unsupported_glyphs_policy();
    if let Some(e) = gerr {
        logf!("config: {e}");
    }
    logf!("unsupported_glyphs: {glyphs:?}");

    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        logf!("PANIC: {info}");
        finish();
        prev(info);
    }));
    install_signals();

    if let Err(e) = spawn_watchdog() {
        logf!("{e}; refusing to take over without a watchdog");
        finish();
        return 1;
    }
    let _ = TOOK_OVER.set(());
    let light_ok = match sysops::takeover(&mut RealOps) {
        Ok(l) => l,
        Err(e) => {
            logf!("takeover failed: {e}; restoring");
            finish();
            return 1;
        }
    };
    let fb = match Framebuffer::open(sysops::FB) {
        Ok(f) => f,
        Err(e) => {
            logf!("framebuffer: {e}; restoring");
            finish();
            return 1;
        }
    };
    let code = session(
        cfg,
        Display {
            fb: Oriented::new(fb, state.orientation),
            marker: 0,
            clock: wf.clock,
        },
        wf,
        state,
        light_ok,
    );
    finish();
    logf!("datapad exiting ({code})");
    code
}

/// The same view at page 0 (pagination changes with orientation).
pub fn first_page(view: View) -> View {
    match view {
        View::Index { .. } => View::Index { page: 0 },
        View::Item { item, from, .. } => View::Item {
            item,
            page: 0,
            from,
        },
        v => v,
    }
}

/// The highlightable target rect under a logical touch-down. The exit corner and the page-turn
/// zones are never highlighted (a page-turn zone is a whole side; the turn is its own feedback).
pub fn target_rect(frame: &Frame, x: i32, y: i32) -> Option<Rect> {
    let inside = |r: &Rect| x >= r.x && y >= r.y && x < r.x + r.w as i32 && y < r.y + r.h as i32;
    if inside(&ui::exit_rect(frame.size().0)) {
        return None;
    }
    frame
        .targets
        .iter()
        .find(|(r, _)| inside(r))
        .filter(|(_, t)| !matches!(t, Target::PrevPage | Target::NextPage))
        .map(|(r, _)| *r)
}

/// Milliseconds from `from` to `to`, or "-" when that stage did not happen.
fn ms_since(from: Instant, to: Option<Instant>) -> String {
    to.map_or_else(
        || "-".into(),
        |t| t.saturating_duration_since(from).as_millis().to_string(),
    )
}

fn set_light(ops: &mut dyn SystemOps, ok: bool, level: u8) {
    // Level 0 (the dark preset) is fully off, like away.
    sysops::apply_away_light(ops, ok, false, level);
}

fn persist(s: &Session) {
    let st = State {
        orientation: s.orientation,
        light: s.light,
    };
    match st.save(Path::new(config::STATE_PATH)) {
        Ok(()) => logf!("state saved: {st:?}"),
        Err(e) => logf!("state save: {e}"),
    }
}

const HIGHLIGHT_PX: u32 = 4;

/// Queue a Refresh on the worker and show busy at once (partials of the busy rects only).
fn start_refresh(s: &mut Session, net: &NetHandle, disp: &mut Display) {
    if net.enqueue(Job::Refresh) {
        logf!("refresh: queued");
    }
    if s.busy {
        return;
    }
    s.busy = true;
    if matches!(s.view, View::Dashboard) {
        s.render(now_secs());
        if let Some(f) = &s.frame {
            // Status line is antialiased gray text: DU (2-level) garbles and ghosts it, so it
            // takes GL16; the refresh segment is pure black/white and keeps the fast DU.
            let [status, button] = ui::busy_rects(s.orientation);
            disp.update(&f.surface, status, Waveform::Gl16, UpdateMode::Partial);
            disp.update(&f.surface, button, Waveform::Du, UpdateMode::Partial);
        }
    }
}

/// Queue a prefetch of `ids` (already filtered by [`net::prefetch_ids`]).
fn prefetch(net: &NetHandle, ids: Vec<String>) {
    if !ids.is_empty() {
        net.enqueue(Job::Prefetch(ids));
    }
}

fn session(cfg: Config, mut disp: Display, wf: Wf, state: State, light_ok: bool) -> i32 {
    let (tx, rx) = mpsc::channel();
    input_thread(tx.clone());
    power_thread(tx.clone());
    let (outbox, err) = Outbox::load(Path::new(config::OUTBOX_PATH));
    if let Some(e) = err {
        logf!("outbox: {e}; starting empty");
    }
    let outbox = Arc::new(Mutex::new(outbox));
    let linger = Duration::from_secs(cfg.net_linger_secs);
    // Owned here: dropped (cancel + join, so Wi-Fi is restored) on every return from session(),
    // before run() calls finish().
    let tx = Mutex::new(tx);
    let net = NetHandle::spawn(
        DeviceNet {
            cfg: cfg.clone(),
            cache: Cache::new(feeds::cache::DEFAULT_DIR),
        },
        RealWifi,
        Arc::clone(&outbox),
        linger,
        move |d| {
            let _ = tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .send((Instant::now(), In::Net(d)));
        },
    );
    let t0 = Instant::now();
    let ms = |t: Instant| t.duration_since(t0).as_millis() as u64;
    let mut rec = Recogniser::new(ui::WIDTH, ui::HEIGHT, ui::EXIT_SIZE, state.orientation);
    let mut sched = Scheduler::new(cfg.refresh_secs, cfg.full_refresh_every);
    let mut ops = RealOps;
    let fl_max = ops
        .lipc_get(POWERD, "flMaxIntensity")
        .ok()
        .and_then(|v| v.trim().parse::<u8>().ok())
        .unwrap_or_else(|| {
            logf!("light: flMaxIntensity unreadable, using {}", sysops::FL_MAX);
            sysops::FL_MAX
        });
    let levels = clamp_levels(cfg.light_levels, fl_max);
    logf!(
        "light: levels {levels:?} (max {fl_max}), control {}",
        if light_ok { "on" } else { "off" }
    );
    let mut s = Session {
        cache: Cache::new(feeds::cache::DEFAULT_DIR),
        fonts: Fonts::embedded().with_unsupported(cfg.unsupported_glyphs_policy().0),
        cfg,
        view: View::Dashboard,
        images: HashMap::new(),
        pages: 1,
        frame: None,
        wifi_note: "off".into(),
        last_refresh: None,
        battery: None,
        orientation: state.orientation,
        light: state.light.min(2),
        outbox,
        busy: false,
        pending: None,
    };
    set_light(&mut ops, light_ok, levels[s.light as usize]);
    // First paint from the file cache, before the scheduler's first tick brings Wi-Fi up for the
    // initial refresh (which then redraws): the dashboard appears in ~1 s, not after the fetches.
    s.render(now_secs());
    if let Some(f) = &s.frame {
        disp.draw(f, Redraw::Full);
        logf!("first paint (cached): {} ms", t0.elapsed().as_millis());
    }
    let mut away = false;
    let mut turns = Turns::new(wf.page_full_every);
    let mut navp = NavPolicy::new(&wf);
    let mut down_at: Option<Instant> = None;
    let mut highlighted: Option<Rect> = None;
    let mut last_beat = Instant::now();
    let mut last_tick: Option<Instant> = None;
    let mut input_alive = true;
    let mut held: Option<Held> = None;
    // A page turn redraw blocks the loop; page input touched down before it finished is stale
    // (hammering the zone) and dropped rather than queued into more turns.
    let mut turn_quiet: Option<Instant> = None;
    loop {
        if STOP.load(Ordering::SeqCst) {
            logf!("signal received, exiting");
            return 0;
        }
        let timeout = if rec.is_down() {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(500)
        };
        let mut gesture = None;
        let mut power = false;
        let mut net_done = None;
        let mut ev_at = Instant::now();
        if let Some(h) = held.take() {
            match h {
                Held::Gesture(g, t) => {
                    ev_at = t;
                    gesture = Some(g);
                }
                Held::Power => power = true,
                Held::Net(d) => net_done = Some(d),
            }
        } else if input_alive {
            match rx.recv_timeout(timeout) {
                Ok((t, In::Touch(ev))) => {
                    ev_at = t;
                    gesture = rec.event(ev, ms(t));
                }
                Ok((_, In::Power)) => power = true,
                Ok((_, In::Net(d))) => net_done = Some(d),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    logf!("input threads ended; exit only via signal or watchdog");
                    input_alive = false;
                }
            }
        } else {
            std::thread::sleep(timeout);
        }
        let gesture = gesture.or_else(|| rec.poll(ms(Instant::now())));
        let now = now_secs();
        if power {
            let step = power_press(away, levels[s.light as usize]);
            away = step.away;
            logf!("power key: {}", if away { "away" } else { "back" });
            sysops::apply_away_light(&mut ops, light_ok, away, step.light);
            if away {
                net.drop_prefetch();
            }
            if step.draw_away {
                let f = ui::away(&s.fonts, s.orientation, &clock::hhmm(&clock::local(now)));
                disp.whole(&f, Waveform::Gc16, UpdateMode::Full);
                highlighted = None;
            } else {
                // The scheduler's first tick out of the pause is the single full redraw.
                sched.screen_changed();
            }
        }
        match net_done {
            Some(NetDone::Refreshed(r)) => {
                let ids = s.refresh_done(&r);
                prefetch(
                    &net,
                    net::prefetch_ids(ids, &s.read_set(), s.cfg.prefetch_top, away),
                );
                if !away && matches!(s.view, View::Dashboard | View::Index { .. }) {
                    s.render(now_secs());
                    if let Some(f) = &s.frame {
                        let (w, m) = nav_redraw(&mut navp);
                        disp.whole(f, w, m);
                    }
                    sched.drawn_full();
                    highlighted = None;
                }
            }
            Some(NetDone::Fetched { id, ok }) => {
                if s.pending.as_deref() == Some(id.as_str()) {
                    s.pending = None;
                    let item = if ok { s.open_cached(&id) } else { None };
                    if item.is_none() {
                        logf!("item {id}: fetch failed; open abandoned");
                    }
                    if let (Some(item), View::Index { .. }) = (item, &s.view) {
                        let from = page_of(&s.view);
                        s.view = View::Item {
                            item: Box::new(item),
                            page: 0,
                            from,
                        };
                        turns.reset();
                    }
                    if !away {
                        s.render(now_secs());
                        if let Some(f) = &s.frame {
                            let (w, m) = nav_redraw(&mut navp);
                            disp.whole(f, w, m);
                        }
                        sched.drawn_full();
                        highlighted = None;
                    }
                } else if !ok {
                    logf!("item {id}: fetch failed");
                }
            }
            None => {}
        }
        match gesture {
            // The exit corner stays live while away: it is the safety hatch.
            Some(Gesture::Exit) => {
                logf!("exit gesture");
                return 0;
            }
            Some(g) if away => logf!("away: ignoring {g:?}"),
            Some(Gesture::Down(x, y)) => {
                down_at = Some(ev_at);
                let stale = turn_quiet.is_some_and(|q| ev_at < q);
                if let Some(f) = s.frame.as_mut().filter(|_| !stale) {
                    if let Some(r) = target_rect(f, x, y) {
                        invert_outline(&mut f.surface, r, HIGHLIGHT_PX);
                        disp.flash(&f.surface, r, wf.highlight);
                        invert_outline(&mut f.surface, r, HIGHLIGHT_PX);
                        highlighted = Some(r);
                    }
                }
            }
            Some(g @ (Gesture::Tap(..) | Gesture::Swipe(_))) => {
                let t_down = down_at.take().unwrap_or(ev_at);
                // A swipe maps to a page turn and never activates the target under its start;
                // like a tap it abandons a pending uncached open.
                let (x, y, target) = match g {
                    Gesture::Tap(x, y) => {
                        (x, y, s.frame.as_ref().and_then(|f| ui::hit_test(f, x, y)))
                    }
                    Gesture::Swipe(d) => (0, 0, swipe_target(&s.view, d)),
                    _ => unreachable!("matched Tap | Swipe"),
                };
                // Full-cadence page turns keep this tuple and never touch the nav policy.
                let nav = (wf.nav, UpdateMode::Full);
                let mut draw = None;
                let mut turned = false;
                // Any tap abandons a pending uncached open (a row tap below may set a new one).
                let abandoned = s.pending.take();
                match &target {
                    Some(Target::Card(c)) if s.card_needs_refresh(c, now) => {
                        start_refresh(&mut s, &net, &mut disp);
                        sched.refreshed(now);
                    }
                    Some(Target::Refresh) => {
                        start_refresh(&mut s, &net, &mut disp);
                        sched.refreshed(now);
                    }
                    Some(Target::MarkRead) => {
                        if let View::Item { item, .. } = &s.view {
                            let mut o = s.outbox.lock().unwrap_or_else(|e| e.into_inner());
                            let m = o.toggle(&item.id);
                            if let Err(e) = o.save() {
                                logf!("outbox save: {e}");
                            }
                            drop(o);
                            logf!("mark-read {}: {m}", item.id);
                            net.outbox_changed();
                            draw = Some(nav_redraw(&mut navp));
                        }
                    }
                    Some(Target::Light(i)) if *i <= 2 => {
                        s.light = *i;
                        set_light(&mut ops, light_ok, levels[*i as usize]);
                        persist(&s);
                        draw = Some(nav_redraw(&mut navp));
                    }
                    Some(Target::Rotate) => {
                        s.orientation = s.orientation.toggled();
                        disp.fb.set_orientation(s.orientation);
                        rec.set_orientation(s.orientation);
                        s.view = first_page(std::mem::replace(&mut s.view, View::Dashboard));
                        logf!("rotate: now {:?}", s.orientation);
                        persist(&s);
                        turns.reset();
                        draw = Some((Waveform::Gc16, UpdateMode::Full));
                    }
                    Some(Target::ReadingRow(id)) => {
                        let stale = item_needs_fetch(&s.cache, id);
                        if let Some(item) = s.open_cached(id) {
                            if stale {
                                // Shown as cached now; refreshed in the background (no hot swap).
                                prefetch(&net, vec![id.clone()]);
                            }
                            let from = page_of(&s.view);
                            s.view = View::Item {
                                item: Box::new(item),
                                page: 0,
                                from,
                            };
                            turns.reset();
                            draw = Some(nav_redraw(&mut navp));
                        } else if s.cfg.reading_base().is_some() {
                            s.pending = Some(id.clone());
                            net.enqueue(Job::Fetch(id.clone()));
                            draw = Some(nav_redraw(&mut navp));
                        } else {
                            logf!("item {id}: not cached and reading not configured");
                        }
                    }
                    Some(t) => {
                        if coalesce::turn_of(t).is_some() && turn_quiet.is_some_and(|q| t_down < q)
                        {
                            logf!("page turn: dropped (touched during redraw)");
                        } else if let (Some(v), Some(first)) =
                            (navigate(&s.view, t, s.pages), coalesce::turn_of(t))
                        {
                            // Fold the already-queued page turns, then render once.
                            let p0 = page_of(&s.view);
                            let frame = &s.frame;
                            let stale = |at: Instant| turn_quiet.is_some_and(|q| at < q);
                            let dr = coalesce::drain(
                                first,
                                || rx.try_recv().ok(),
                                |(at, item)| match item {
                                    In::Touch(ev) => match rec.event(ev, ms(at)) {
                                        None | Some(Gesture::Down(..)) => coalesce::Step::Skip,
                                        Some(g @ Gesture::Tap(x, y)) => {
                                            let hit =
                                                frame.as_ref().and_then(|f| ui::hit_test(f, x, y));
                                            match hit.as_ref().and_then(coalesce::turn_of) {
                                                Some(n) => {
                                                    if stale(at) {
                                                        coalesce::Step::Skip
                                                    } else {
                                                        coalesce::Step::Turn(n)
                                                    }
                                                }
                                                None => {
                                                    coalesce::Step::Barrier(Held::Gesture(g, at))
                                                }
                                            }
                                        }
                                        Some(Gesture::Swipe(_)) if stale(at) => {
                                            coalesce::Step::Skip
                                        }
                                        Some(Gesture::Swipe(Dir::Left)) => coalesce::Step::Turn(1),
                                        Some(Gesture::Swipe(Dir::Right)) => {
                                            coalesce::Step::Turn(-1)
                                        }
                                        Some(g @ Gesture::Exit) => {
                                            coalesce::Step::Barrier(Held::Gesture(g, at))
                                        }
                                    },
                                    In::Power => coalesce::Step::Barrier(Held::Power),
                                    In::Net(d) => coalesce::Step::Barrier(Held::Net(d)),
                                },
                            );
                            held = dr.barrier;
                            let p = coalesce::final_page(p0, dr.delta, s.pages);
                            if dr.turns > 1 {
                                logf!("page turn: coalesced {} -> page {p}", dr.turns);
                            }
                            if p != p0 {
                                s.view = with_page(v, p);
                                turned = true;
                                draw = Some(if turns.turn() {
                                    nav
                                } else {
                                    (wf.page_turn, UpdateMode::Partial)
                                });
                            }
                        } else if let Some(v) = navigate(&s.view, t, s.pages) {
                            s.view = v;
                            turns.reset();
                            draw = Some(nav_redraw(&mut navp));
                        }
                    }
                    None => {}
                }
                if draw.is_none() && abandoned.is_some() && s.pending.is_none() {
                    draw = Some(nav_redraw(&mut navp)); // clear the abandoned row's busy state
                }
                let (mut rendered, mut timing) = (None, Timing::default());
                if let Some((w, mode)) = draw {
                    s.render(now_secs());
                    rendered = Some(Instant::now());
                    if let Some(f) = &s.frame {
                        timing = disp.whole(f, w, mode);
                    }
                    if turned {
                        turn_quiet = Some(Instant::now());
                    }
                    sched.drawn_full();
                    highlighted = None;
                    if matches!(s.view, View::Index { .. }) {
                        // Every index page show prefetches that page (never while away: taps
                        // are ignored then).
                        let ids = s.visible_rows();
                        let n = ids.len();
                        prefetch(&net, net::prefetch_ids(ids, &s.read_set(), n, away));
                    }
                }
                logf!(
                    "tap {x},{y} {target:?} recognized={} rendered={} submitted={} complete={} ms",
                    ms_since(t_down, Some(ev_at)),
                    ms_since(t_down, rendered),
                    ms_since(t_down, timing.submitted),
                    ms_since(t_down, timing.complete),
                );
            }
            None => {}
        }
        if let Some(r) = highlighted.filter(|_| !rec.is_down()) {
            // No redraw replaced the highlight (drag, or a tap that changed nothing): clear it.
            if let Some(f) = &s.frame {
                disp.update(&f.surface, r, wf.page_turn, UpdateMode::Partial);
            }
            highlighted = None;
        }
        if last_beat.elapsed() >= HEARTBEAT_EVERY {
            beat();
            last_beat = Instant::now();
        }
        if last_tick.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            && gesture.is_none()
            && !power
        {
            continue;
        }
        last_tick = Some(Instant::now());
        let plan = sched.tick(Tick {
            mono: t0.elapsed().as_secs_f64(),
            wall: now,
            screensaver: away,
        });
        if plan.resumed {
            logf!("suspend gap detected; full redraw");
        }
        if plan.refresh_feeds {
            s.battery = ops
                .lipc_get(POWERD, "battLevel")
                .ok()
                .and_then(|v| v.trim().parse().ok());
            start_refresh(&mut s, &net, &mut disp);
        }
        if plan.redraw != Redraw::None {
            s.render(now_secs());
            if let Some(f) = &s.frame {
                if plan.refresh_full {
                    let (w, m) = nav_redraw(&mut navp);
                    disp.whole(f, w, m);
                } else {
                    disp.draw(f, plan.redraw);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> Box<ReadingItem> {
        Box::new(
            serde_json::from_value(serde_json::json!({"id":"a","title":"t","blocks":[]}))
                .expect("ReadingItem shape"),
        )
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
    fn load_images_reads_valid_pgm_only() {
        let d = tmp("load");
        let it: ReadingItem = serde_json::from_value(serde_json::json!({
            "id":"abc","title":"t","blocks":[
              {"kind":"image","level":null,"src":"abc/img/0.pgm","w":2,"h":1,"alt":"a"},
              {"kind":"image","level":null,"src":"abc/img/1.pgm","w":2,"h":1,"alt":"b"},
              {"kind":"image","level":null,"src":"abc/img/2.pgm","w":2,"h":1,"alt":"c"},
              {"kind":"image","level":null,"src":"zzz/img/0.pgm","w":2,"h":1,"alt":"d"},
              {"kind":"image","level":null,"src":null,"w":2,"h":1,"alt":"e"}]
        }))
        .unwrap();
        let dir = d.join("img/abc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0.pgm"), b"P5\n2 1\n255\n\x11\x22").unwrap();
        std::fs::write(dir.join("1.pgm"), b"garbage").unwrap();
        let m = load_images(&d, &it);
        assert_eq!(m.len(), 1, "only the good, on-disk, valid image");
        assert!(m.contains_key("abc/img/0.pgm"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn navigation() {
        let d = View::Dashboard;
        assert_eq!(
            navigate(&d, &Target::Card(CardId::Reading), 1),
            Some(View::Index { page: 0 })
        );
        assert_eq!(navigate(&d, &Target::Back, 1), None);
        let i = View::Index { page: 0 };
        assert_eq!(navigate(&i, &Target::PrevPage, 3), None, "clamped at start");
        assert_eq!(
            navigate(&i, &Target::NextPage, 3),
            Some(View::Index { page: 1 })
        );
        assert_eq!(
            navigate(&View::Index { page: 2 }, &Target::NextPage, 3),
            None
        );
        assert_eq!(navigate(&i, &Target::Back, 3), Some(View::Dashboard));
        let it = View::Item {
            item: item(),
            page: 0,
            from: 0,
        };
        assert_eq!(navigate(&it, &Target::NextPage, 1), None);
        assert_eq!(
            navigate(&it, &Target::Back, 1),
            Some(View::Index { page: 0 })
        );
        assert_eq!(navigate(&it, &Target::Exit, 1), None);
        let from2 = View::Item {
            item: item(),
            page: 1,
            from: 2,
        };
        let back = navigate(&from2, &Target::Back, 4);
        assert_eq!(back, Some(View::Index { page: 2 }));
        let next = navigate(&from2, &Target::NextPage, 4).unwrap();
        assert_eq!(navigate(&next, &Target::Back, 4), back);
        // A remembered page beyond the (re-paginated) index clamps to the last real page.
        let far = navigate(
            &View::Item {
                item: item(),
                page: 0,
                from: 5,
            },
            &Target::Back,
            1,
        )
        .unwrap();
        assert_eq!(clamp_index(far, 3), View::Index { page: 2 });
        assert_eq!(
            clamp_index(View::Index { page: 1 }, 3),
            View::Index { page: 1 }
        );
        assert_eq!(clamp_index(View::Dashboard, 3), View::Dashboard);
    }

    #[test]
    fn jobs_and_reading_config() {
        let mut c = Config::default();
        let j = jobs(&c, "2026-11-12");
        assert_eq!(j.len(), 4);
        assert_eq!(
            j[2].1,
            "http://192.0.2.10:4710/api/daily?from=2026-11-12&to=2026-11-12"
        );
        c.reading.url = Some("http://h:9/".into());
        c.reading.token = Some("tok".into());
        let j = jobs(&c, "2026-11-12");
        assert_eq!(j[4].1, "http://h:9/reading/index.json");
        assert_eq!(j[4].2.as_deref(), Some("tok"));
        assert!(item_key("abc-1").len() <= 64);
    }

    #[test]
    fn classify_fresh_stale_missing() {
        let dir = std::env::temp_dir().join(format!("datapad-app-{}", std::process::id()));
        let cache = Cache::new(&dir);
        cache.write_at(K_STATUS, r#"{"hosts":[]}"#, 1000).unwrap();
        let f: Feed<ui::Status> = classify(cache.read_at(K_STATUS, 1000 + 3600), 3600);
        assert!(matches!(f, Feed::Fresh(_)));
        let f: Feed<ui::Status> = classify(cache.read_at(K_STATUS, 1000 + 3601), 3600);
        assert!(matches!(f, Feed::Stale(_)));
        let f: Feed<ui::Status> = classify(cache.read_at("nope", 0), 3600);
        assert_eq!(f, Feed::Missing(None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rotate_resets_pages() {
        assert_eq!(first_page(View::Index { page: 3 }), View::Index { page: 0 });
        let v = first_page(View::Item {
            item: item(),
            page: 5,
            from: 2,
        });
        assert!(matches!(
            v,
            View::Item {
                page: 0,
                from: 2,
                ..
            }
        ));
        assert_eq!(first_page(View::Dashboard), View::Dashboard);
    }

    #[test]
    fn highlight_target_and_outline() {
        let r = Rect::new(10, 10, 20, 12);
        let f = Frame {
            orientation: Orientation::Portrait,
            surface: screen::Surface::new(ui::WIDTH, ui::HEIGHT, 255),
            dynamic: Vec::new(),
            targets: vec![
                (r, Target::Back),
                (Rect::new(0, 100, 50, 50), Target::PrevPage),
                (ui::exit_rect(ui::WIDTH), Target::Rotate),
            ],
        };
        assert_eq!(target_rect(&f, 15, 15), Some(r));
        assert_eq!(target_rect(&f, 500, 500), None);
        assert_eq!(target_rect(&f, 20, 120), None, "page-turn zone");
        assert_eq!(
            target_rect(&f, ui::WIDTH as i32 - 5, 5),
            None,
            "exit corner"
        );
        let mut s = f.surface;
        invert_outline(&mut s, r, 4);
        assert_eq!(s.pixel(10, 10), Some(0), "corner");
        assert_eq!(s.pixel(29, 21), Some(0), "far corner");
        assert_eq!(s.pixel(13, 15), Some(0), "left border");
        assert_eq!(s.pixel(14, 15), Some(255), "interior untouched");
        assert_eq!(s.pixel(30, 10), Some(255), "outside untouched");
        invert_outline(&mut s, r, 4);
        assert!(s.data().iter().all(|p| *p == 255), "second call restores");
    }
}
