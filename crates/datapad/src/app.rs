//! `datapad run`: the device session (takeover, input, scheduler, feeds, screens, restore).

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use feeds::cache::{now_secs, Cache, CacheError, Cached};
use feeds::http::get_with;
use feeds::models::parse_daily;
use feeds::wifi::{with_wifi, RealLipc, WifiOpts};
use screen::{Framebuffer, Orientation, Oriented, Rect, Screen, UpdateMode, Waveform};
use ui::{
    CardId, DashboardInput, DeviceStatus, Feed, Fonts, Frame, ReadingIndex, ReadingItem, Target,
};

use crate::clock;
use crate::config::{self, Config};
use crate::input::{decode_event, Gesture, RawEvent, Recogniser, EVENT_SIZE};
use crate::logf;
use crate::sched::{Redraw, Scheduler, Tick};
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

fn input_thread(tx: mpsc::Sender<(Instant, RawEvent)>) {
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
            if tx.send((Instant::now(), decode_event(&b))).is_err() {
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

fn fetch_into(cache: &Cache, key: &str, url: &str, bearer: Option<&str>) {
    let r = get_with(url, FETCH_TIMEOUT, bearer)
        .map_err(|e| e.to_string())
        .and_then(|resp| resp.text().map(str::to_string).map_err(|e| e.to_string()))
        .and_then(|body| cache.write(key, &body).map_err(|e| e.to_string()));
    match r {
        Ok(()) => logf!("fetch {key}: ok"),
        Err(e) => logf!("fetch {key} ({url}): {e}"),
    }
    beat();
}

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Dashboard,
    Index { page: usize },
    Item { item: Box<ReadingItem>, page: usize },
}

struct Session {
    cfg: Config,
    cache: Cache,
    fonts: Fonts,
    view: View,
    pages: usize,
    frame: Option<Frame>,
    wifi_note: String,
    last_refresh: Option<String>,
    battery: Option<u8>,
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
            light: 0,
        }
    }

    fn render(&mut self, now: u64) {
        let (frame, pages) = match &self.view {
            View::Dashboard => (
                ui::dashboard(&self.fonts, &self.dashboard_input(now), ORIENTATION),
                1,
            ),
            View::Index { page } => {
                ui::reading_index(&self.fonts, &self.reading_feed(now), *page, ORIENTATION)
            }
            View::Item { item, page } => ui::reading_item(&self.fonts, item, *page, ORIENTATION),
        };
        self.pages = pages.max(1);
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

    fn refresh(&mut self, now: u64) {
        let l = clock::local(now);
        let jobs = jobs(&self.cfg, &clock::iso_date(&l));
        let cache = &self.cache;
        let r = with_wifi(&RealLipc, Path::new("/"), WifiOpts::default(), || {
            for (k, u, b) in &jobs {
                fetch_into(cache, k, u, b.as_deref());
            }
        });
        match r {
            Ok(()) => self.wifi_note = "off".into(),
            Err(e) => {
                logf!("refresh: wi-fi: {e}");
                self.wifi_note = "refused".into();
            }
        }
        self.last_refresh = Some(clock::hhmm(&clock::local(now_secs())));
    }

    fn open_item(&mut self, id: &str) -> Option<ReadingItem> {
        let key = item_key(id);
        match self.cache.read::<ReadingItem>(&key) {
            Ok(Some(c)) => return Some(c.value),
            Ok(None) => {}
            Err(e) => logf!("item {id}: cache: {e}"),
        }
        let base = self.cfg.reading_base()?.to_string();
        let url = format!("{base}/reading/{id}.json");
        let token = self.cfg.reading.token.clone();
        let cache = &self.cache;
        if let Err(e) = with_wifi(&RealLipc, Path::new("/"), WifiOpts::default(), || {
            fetch_into(cache, &key, &url, token.as_deref())
        }) {
            logf!("item {id}: wi-fi: {e}");
        }
        match self.cache.read::<ReadingItem>(&key) {
            Ok(v) => v.map(|c| c.value),
            Err(e) => {
                logf!("item {id}: {e}");
                None
            }
        }
    }
}

/// What a tap on `target` does to the view; `None` = not a navigation.
pub fn navigate(view: &View, target: &Target, pages: usize) -> Option<View> {
    let last = pages.max(1) - 1;
    match (view, target) {
        (View::Dashboard, Target::Card(CardId::Reading)) => Some(View::Index { page: 0 }),
        (View::Index { .. }, Target::Back) => Some(View::Dashboard),
        (View::Item { .. }, Target::Back) => Some(View::Index { page: 0 }),
        (View::Index { page }, Target::PrevPage) if *page > 0 => {
            Some(View::Index { page: page - 1 })
        }
        (View::Index { page }, Target::NextPage) if *page < last => {
            Some(View::Index { page: page + 1 })
        }
        (View::Item { item, page }, Target::PrevPage) if *page > 0 => Some(View::Item {
            item: item.clone(),
            page: page - 1,
        }),
        (View::Item { item, page }, Target::NextPage) if *page < last => Some(View::Item {
            item: item.clone(),
            page: page + 1,
        }),
        _ => None,
    }
}

/// Fixed until WP-5 wires the rotate toggle and `state.json`.
const ORIENTATION: Orientation = Orientation::Portrait;

struct Display {
    fb: Oriented<Framebuffer>,
    marker: u32,
}

impl Display {
    fn update(&mut self, surface: &screen::Surface, rect: Rect, wf: Waveform, mode: UpdateMode) {
        self.marker = self.marker.wrapping_add(1).max(1);
        let m = self.marker;
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, mode, m))
            .and_then(|_| self.fb.wait(m, WAIT));
        if let Err(e) = r {
            logf!("display update {rect:?} {wf:?}: {e}");
        }
    }

    fn draw(&mut self, frame: &Frame, how: Redraw) {
        match how {
            Redraw::None => {}
            Redraw::Full => self.update(
                &frame.surface,
                {
                    let (w, h) = frame.size();
                    Rect::new(0, 0, w, h)
                },
                Waveform::Gc16,
                UpdateMode::Full,
            ),
            Redraw::Partial => {
                for r in &frame.dynamic {
                    self.update(&frame.surface, *r, Waveform::Du, UpdateMode::Partial);
                }
            }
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
    if let Err(e) = sysops::takeover(&mut RealOps) {
        logf!("takeover failed: {e}; restoring");
        finish();
        return 1;
    }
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
            fb: Oriented::new(fb, ORIENTATION),
            marker: 0,
        },
    );
    finish();
    logf!("datapad exiting ({code})");
    code
}

fn poll_power(ops: &mut RealOps) -> bool {
    match ops.lipc_get(POWERD, "state") {
        Ok(s) => s.eq_ignore_ascii_case("screenSaver"),
        Err(e) => {
            logf!("powerd state: {e}");
            false
        }
    }
}

fn session(cfg: Config, mut disp: Display) -> i32 {
    let (tx, rx) = mpsc::channel();
    input_thread(tx);
    let t0 = Instant::now();
    let ms = |t: Instant| t.duration_since(t0).as_millis() as u64;
    let mut rec = Recogniser::new(ui::WIDTH, ui::HEIGHT, ui::EXIT_SIZE, ORIENTATION);
    let mut sched = Scheduler::new(cfg.refresh_secs, cfg.full_refresh_every);
    let power_every = Duration::from_secs(cfg.power_poll_secs);
    let mut s = Session {
        cache: Cache::new(feeds::cache::DEFAULT_DIR),
        fonts: Fonts::embedded(),
        cfg,
        view: View::Dashboard,
        pages: 1,
        frame: None,
        wifi_note: "off".into(),
        last_refresh: None,
        battery: None,
    };
    let mut ops = RealOps;
    let mut saver = false;
    let mut last_power: Option<Instant> = None;
    let mut last_beat = Instant::now();
    let mut last_tick: Option<Instant> = None;
    let mut input_alive = true;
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
        if input_alive {
            match rx.recv_timeout(timeout) {
                Ok((t, ev)) => gesture = rec.event(ev, ms(t)),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    logf!("input thread ended; exit only via signal or watchdog");
                    input_alive = false;
                }
            }
        } else {
            std::thread::sleep(timeout);
        }
        let gesture = gesture.or_else(|| rec.poll(ms(Instant::now())));
        let now = now_secs();
        match gesture {
            Some(Gesture::Exit) => {
                logf!("exit gesture");
                return 0;
            }
            Some(Gesture::Tap(x, y)) => {
                let target = s.frame.as_ref().and_then(|f| ui::hit_test(f, x, y));
                logf!("tap {x},{y} -> {target:?}");
                match target {
                    Some(Target::Card(c)) if s.card_needs_refresh(&c, now) && !saver => {
                        s.refresh(now);
                        sched.refreshed(now);
                        sched.screen_changed();
                    }
                    Some(Target::Light(_) | Target::Rotate) => {
                        // Logged above; light and rotation are wired in WP-5.
                    }
                    Some(Target::ReadingRow(id)) => {
                        if let Some(item) = s.open_item(&id) {
                            s.view = View::Item {
                                item: Box::new(item),
                                page: 0,
                            };
                            sched.screen_changed();
                        }
                    }
                    Some(t) => {
                        if let Some(v) = navigate(&s.view, &t, s.pages) {
                            s.view = v;
                            sched.screen_changed();
                        }
                    }
                    None => {}
                }
            }
            None => {}
        }
        if last_beat.elapsed() >= HEARTBEAT_EVERY {
            beat();
            last_beat = Instant::now();
        }
        if last_power.is_none_or(|t| t.elapsed() >= power_every) {
            saver = poll_power(&mut ops);
            last_power = Some(Instant::now());
        }
        if last_tick.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) && gesture.is_none() {
            continue;
        }
        last_tick = Some(Instant::now());
        let plan = sched.tick(Tick {
            mono: t0.elapsed().as_secs_f64(),
            wall: now,
            screensaver: saver,
        });
        if plan.resumed {
            logf!("suspend gap detected; full redraw");
        }
        if plan.refresh_feeds {
            s.battery = ops
                .lipc_get(POWERD, "battLevel")
                .ok()
                .and_then(|v| v.trim().parse().ok());
            s.refresh(now);
        }
        if plan.redraw != Redraw::None {
            s.render(now_secs());
            if let Some(f) = &s.frame {
                disp.draw(f, plan.redraw);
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
        };
        assert_eq!(navigate(&it, &Target::NextPage, 1), None);
        assert_eq!(
            navigate(&it, &Target::Back, 1),
            Some(View::Index { page: 0 })
        );
        assert_eq!(navigate(&it, &Target::Exit, 1), None);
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
}
