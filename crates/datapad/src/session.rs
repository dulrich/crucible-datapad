//! The session state and its event handlers. Every handler mutates the session and returns a
//! [`Req`]: the network commands to issue and the draws to make, in order. Only the applier in
//! `event_loop.rs` touches the display or the network worker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use feeds::cache::{now_secs, Cache};
use feeds::models::item_key;
use screen::{Orientation, Rect};
use ui::{
    AwayContent, CardId, Daily, DashboardInput, DeviceStatus, Feed, Fonts, Forecast, Frame,
    ItemLayout, ItemNav, QueueId, RateLimits, ReadingIndex, ReadingItem, Target,
};

/// The default reader text preset (Medium) until WP-5 wires the override.
const PRESET: u8 = 1;

use crate::away;
use crate::clock;
use crate::coalesce;
use crate::config::{self, AwayMode, Config, State};
use crate::light::Light;
use crate::logf;
use crate::net::{self, NetDone, Outbox};
pub use crate::sched::Wave;
use crate::sched::{RedrawPolicy, Scheduler, Tick};
use crate::store::{
    classify, evict_images, item_needs_fetch, load_images, K_DAILY, K_RATE, K_READING, K_WEATHER,
};
use crate::sysops::{SystemOps, POWERD};
use crate::view::{is_stale, View};

/// Consecutive wedge-kind failed windows before the status line turns into a restart hint.
pub const WEDGE_RUN: u32 = 3;
/// The Wi-Fi field of the status line once the wi-fi is judged wedged (`Battery 100% · Wi-Fi <this> ·
/// refreshed 12:34` fits the 850 px status width at 24 px; see the `stuck_hint_fits_the_status_line` test).
pub const STUCK_HINT: &str = "stuck - restart Kindle";

/// A command for the network worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetCmd {
    /// Queue a Refresh (logged "refresh: queued" when it was not already queued).
    Refresh,
    /// A user-requested item fetch.
    Fetch(String),
    /// Prefetch these ids (skipped when empty).
    Prefetch(Vec<String>),
    OutboxChanged,
    DropPrefetch,
}

/// One draw, applied in order after the request's network commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Draw {
    /// Render, then partials of the busy rects only (status GL16, refresh segment DU).
    Busy,
    /// The away screen with this clock, GC16 full; clears the highlight.
    Away { hhmm: String, content: AwayContent },
    /// Render and draw the whole frame; then `drawn_full`, clear the highlight, start the
    /// page-turn quiet window if `turned`, and prefetch a shown index page if `prefetch_index`.
    Whole {
        wave: Wave,
        turned: bool,
        prefetch_index: bool,
    },
    /// Flash the touch-down highlight of the target under this logical point.
    Highlight(i32, i32),
    /// The scheduler's tick redraw, as the policy decided it: the whole frame, or (`dynamic`) only
    /// the frame's dynamic rects (the minute clock partial).
    Tick { wave: Wave, dynamic: bool },
}

/// What a handler asks the applier to do.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Req {
    pub net: Vec<NetCmd>,
    pub draws: Vec<Draw>,
}

pub struct Session {
    pub cfg: Config,
    pub cache: Cache,
    pub fonts: Fonts,
    pub view: View,
    /// Raw PGM bytes of the open item's images, keyed by wire `src` (loaded when it is opened).
    pub images: HashMap<String, Vec<u8>>,
    /// The open item laid out once for `orientation`; rebuilt on every open and on rotation.
    pub layout: Option<ItemLayout>,
    pub frame: Option<Frame>,
    pub wifi_note: String,
    /// Consecutive failed windows of the wedge kind ([`net::is_wedge`]); a success resets it.
    pub wifi_wedged: u32,
    pub last_refresh: Option<String>,
    pub battery: Option<u8>,
    pub orientation: Orientation,
    pub light: Light,
    pub ops: Box<dyn SystemOps>,
    /// Mark-read outbox, shared with the network worker.
    pub outbox: Arc<Mutex<Outbox>>,
    /// A Refresh is queued or running.
    pub busy: bool,
    /// An uncached open waiting on its `Fetch` (index row drawn busy).
    pub pending: Option<String>,
    /// The USB button was tapped (button mode, host online): the event loop hands back and relaunches.
    pub usb_requested: bool,
    pub sched: Scheduler,
    /// Every redraw's waveform and mode (nav, page-turn and minute cadences).
    pub policy: RedrawPolicy,
    /// The flashed touch-down highlight, until a redraw replaces or clears it.
    pub highlighted: Option<Rect>,
    /// A page turn redraw blocks the loop; page input touched down before it finished is stale
    /// (hammering the zone) and dropped rather than queued into more turns.
    pub turn_quiet: Option<Instant>,
    /// A whole-frame redraw that a power press caused blocks the loop; power presses made before it
    /// finished queue up and would replay as a burst of away toggles, so they are dropped instead.
    /// Other whole-frame redraws (refresh results, ticks, navigation) do not stamp it.
    pub power_quiet: Option<Instant>,
    /// Away exit asked for a redraw (the scheduler's next tick, not a draw the handler returns): the
    /// whole-frame draws up to and including that tick's count as power-caused.
    pub power_redraw: bool,
    /// Away rotation index (persisted in `state.json`).
    pub away_next: u32,
    /// The mode picked on the dashboard control (persisted); overrides `cfg.away.mode`.
    pub away_mode: Option<AwayMode>,
    pub state_path: PathBuf,
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: Config,
        cache: Cache,
        state: &State,
        light: Light,
        ops: Box<dyn SystemOps>,
        outbox: Arc<Mutex<Outbox>>,
        state_path: PathBuf,
    ) -> Session {
        Session {
            cache,
            fonts: Fonts::embedded().with_unsupported(cfg.unsupported_glyphs),
            sched: Scheduler::new(cfg.refresh_secs),
            policy: RedrawPolicy::new(cfg.waveforms, cfg.full_refresh_every),
            cfg,
            view: View::Dashboard,
            images: HashMap::new(),
            layout: None,
            frame: None,
            wifi_note: "off".into(),
            wifi_wedged: 0,
            last_refresh: None,
            battery: None,
            orientation: state.orientation,
            light,
            ops,
            outbox,
            busy: false,
            pending: None,
            usb_requested: false,
            highlighted: None,
            turn_quiet: None,
            power_quiet: None,
            power_redraw: false,
            away_next: state.away_next,
            away_mode: state.away_mode,
            state_path,
        }
    }

    pub fn reading_feed(&self, now: u64) -> Feed<ReadingIndex> {
        if self.cfg.reading_base().is_none() {
            return Feed::Missing(Some("not configured".into()));
        }
        classify(self.cache.read_at(K_READING, now), self.cfg.stale_after())
    }

    fn weather_feed(&self, now: u64) -> Feed<Forecast> {
        classify(self.cache.read_at(K_WEATHER, now), self.cfg.stale_after())
    }

    fn rate_feed(&self, now: u64) -> Feed<RateLimits> {
        classify(self.cache.read_at(K_RATE, now), self.cfg.stale_after())
    }

    fn daily_feed(&self, now: u64) -> Feed<Daily> {
        classify(
            self.cache.read_at::<Daily>(K_DAILY, now),
            self.cfg.stale_after(),
        )
    }

    fn dashboard_input(&self, now: u64) -> DashboardInput {
        let l = clock::local(now);
        DashboardInput {
            clock: clock::hhmm(&l),
            date: clock::long_date(&l),
            device: DeviceStatus {
                battery_pct: self.battery,
                wifi: self.wifi_note.clone(),
                last_refresh: self.last_refresh.clone(),
            },
            weather: self.weather_feed(now),
            rate_limits: self.rate_feed(now),
            astro: Feed::Missing(None),
            daily: self.daily_feed(now),
            reading: self.reading_feed(now),
            bookshelf: Vec::new(),
            queue_tab: QueueId::Today,
            density: 1,
            light: self.light.selected(),
            busy: self.busy,
            usb: crate::usb::link().control(self.cfg.usb),
        }
    }

    /// The away mode in force: the dashboard pick, else `config.json`'s default.
    pub fn effective_mode(&self) -> AwayMode {
        self.away_mode.unwrap_or(self.cfg.away.mode)
    }

    pub fn read_set(&self) -> HashSet<String> {
        net::lock(&self.outbox).read_set()
    }

    /// Page count of the frame on screen (1 before the first render).
    pub fn pages(&self) -> usize {
        self.frame.as_ref().map_or(1, |f| f.pages)
    }

    pub fn render(&mut self, now: u64) {
        let frame = match &self.view {
            View::Dashboard => {
                self.layout = None;
                ui::dashboard(&self.fonts, &self.dashboard_input(now), self.orientation)
            }
            View::Index { page } => {
                self.layout = None;
                ui::reading_index(
                    &self.fonts,
                    &self.reading_feed(now),
                    None,
                    *page,
                    self.orientation,
                    &self.read_set(),
                    self.pending.as_deref(),
                )
            }
            View::Item { item, page, .. } => {
                // The layout is per orientation; an open drops it (`open_item`), so a present
                // one is for this item.
                if self
                    .layout
                    .as_ref()
                    .is_none_or(|l| l.orientation() != self.orientation || l.preset() != PRESET)
                {
                    let images = &self.images;
                    let look = |src: &str| {
                        let (w, h, data) = ui::parse_pgm(images.get(src)?)?;
                        Some(ui::Gray { w, h, data })
                    };
                    self.layout = Some(ItemLayout::new(
                        &self.fonts,
                        item,
                        self.orientation,
                        PRESET,
                        &look,
                    ));
                }
                let marked = net::lock(&self.outbox).marked(&item.id);
                match &self.layout {
                    Some(l) => l.page_frame(&self.fonts, *page, marked, &ItemNav::default()),
                    None => unreachable!("layout built above"),
                }
            }
        };
        self.view = std::mem::replace(&mut self.view, View::Dashboard).clamp_index(frame.pages);
        self.frame = Some(frame);
    }

    /// Only the feeds of `card` are read (a non-fresh one asks for a refresh).
    fn card_needs_refresh(&self, card: &CardId, now: u64) -> bool {
        match card {
            CardId::Weather => self.weather_feed(now).note().is_some(),
            CardId::TokenBurn => {
                self.rate_feed(now).note().is_some() || self.daily_feed(now).note().is_some()
            }
            CardId::Clock => false,
        }
    }

    /// A finished Refresh (worker result): clear busy, note Wi-Fi, set `last_refresh`, evict images
    /// the cached index no longer lists (on every outcome, success or failure), and on success
    /// prune confirmed marks it no longer lists. Returns the index ids in order.
    fn refresh_done(&mut self, r: &Result<(), String>) -> Vec<String> {
        self.busy = false;
        match r {
            Ok(()) => {
                self.wifi_wedged = 0;
                self.wifi_note = "off".into();
            }
            Err(e) => {
                logf!("refresh: wi-fi: {e}");
                // Other errors (OTA, cancel, unexpected prior) neither count nor reset.
                if net::is_wedge(e) {
                    self.wifi_wedged += 1;
                }
                self.wifi_note = if self.wifi_wedged >= WEDGE_RUN {
                    STUCK_HINT.into()
                } else {
                    "refused".into()
                };
            }
        }
        let mut ids = Vec::new();
        if let Ok(Some(c)) = self.cache.read::<ReadingIndex>(K_READING) {
            ids = c.value.items.into_iter().map(|e| e.id).collect();
            evict_images(self.cache.dir(), &ids);
            if r.is_ok() {
                let listed: HashSet<String> = ids.iter().cloned().collect();
                net::lock(&self.outbox).prune_confirmed(&listed);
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
    pub fn visible_rows(&self) -> Vec<String> {
        self.frame
            .iter()
            .flat_map(|f| f.targets.iter())
            .filter_map(|(_, t)| match t {
                Target::ReadingRow(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    fn persist(&self) {
        let st = State {
            orientation: self.orientation,
            light: self.light.selected(),
            away_next: self.away_next,
            away_mode: self.away_mode,
        };
        // State::save itself is silent once storage was handed back to USB.
        match st.save(Path::new(&self.state_path)) {
            Ok(()) => logf!("state saved: {st:?}"),
            Err(e) => logf!("state save: {e}"),
        }
    }

    /// Open a cached item from the current index page.
    fn open_item(&mut self, item: ReadingItem) {
        let from = self.view.page();
        self.layout = None;
        self.view = View::Item {
            item: Box::new(item),
            page: 0,
            from,
        };
        self.policy.view_changed();
    }

    /// Queue a Refresh on the worker and show busy at once (partials of the busy rects only).
    fn start_refresh(&mut self, req: &mut Req) {
        req.net.push(NetCmd::Refresh);
        if self.busy {
            return;
        }
        self.busy = true;
        if matches!(self.view, View::Dashboard) {
            req.draws.push(Draw::Busy);
        }
    }

    /// The away screen was drawn (only a power press entering away draws it).
    pub fn drawn_away(&mut self, at: Instant) {
        self.power_quiet = Some(at);
    }

    /// A whole-frame redraw finished at `at` (`tick`: the scheduler's tick, which is where the away-exit
    /// redraw lands). Only draws a power press caused stamp `power_quiet`; the tick ends that run.
    pub fn drawn_whole(&mut self, at: Instant, tick: bool) {
        if self.power_redraw {
            self.power_quiet = Some(at);
            self.power_redraw &= !tick;
        }
    }

    /// A power-key press: toggle away (light, prefetch) and draw the away screen on entry.
    pub fn on_power(&mut self, now: u64) -> Req {
        let mut req = Req::default();
        let step = self.light.power(self.ops.as_mut());
        if self.light.away() {
            req.net.push(NetCmd::DropPrefetch);
        }
        if step.draw_away {
            self.power_redraw = false;
            let mode = self.effective_mode();
            let content = away::load_content(
                mode,
                &self.cache,
                self.orientation,
                self.away_next,
                &self.fonts,
            );
            if mode != AwayMode::None {
                self.away_next = self.away_next.wrapping_add(1);
                self.persist();
            }
            req.draws.push(Draw::Away {
                hhmm: clock::hhmm(&clock::local(now)),
                content,
            });
        } else {
            // The scheduler's first tick out of the pause is the single full redraw.
            self.sched.screen_changed();
            self.power_redraw = true;
        }
        req
    }

    /// A network worker result.
    pub fn on_net(&mut self, done: NetDone) -> Req {
        let mut req = Req::default();
        let away = self.light.away();
        let whole = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        match done {
            NetDone::Refreshed(r) => {
                let ids = self.refresh_done(&r);
                req.net.push(NetCmd::Prefetch(net::prefetch_ids(
                    ids,
                    &self.read_set(),
                    self.cfg.prefetch_top,
                    away,
                )));
                if !away && matches!(self.view, View::Dashboard | View::Index { .. }) {
                    req.draws.push(whole);
                }
            }
            NetDone::Fetched { id, ok } => {
                if self.pending.as_deref() == Some(id.as_str()) {
                    self.pending = None;
                    let item = if ok { self.open_cached(&id) } else { None };
                    if item.is_none() {
                        logf!("item {id}: fetch failed; open abandoned");
                    }
                    if let (Some(item), View::Index { .. }) = (item, &self.view) {
                        self.open_item(item);
                    }
                    if !away {
                        req.draws.push(whole);
                    }
                } else if !ok {
                    logf!("item {id}: fetch failed");
                }
            }
        }
        req
    }

    /// A touch-down at `at`: highlight its target unless it is stale page input.
    pub fn on_down(&mut self, x: i32, y: i32, at: Instant) -> Req {
        let mut req = Req::default();
        if !is_stale(self.turn_quiet, at) {
            req.draws.push(Draw::Highlight(x, y));
        }
        req
    }

    /// A tap or swipe resolved to `target` (touched down at `t_down`). A page turn calls
    /// `drain(self, first)` to fold the already-queued turns: it returns `(net delta, turns)`.
    pub fn on_tap(
        &mut self,
        target: Option<&Target>,
        t_down: Instant,
        now: u64,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Req {
        let mut req = Req::default();
        let mut draw = None;
        let mut turned = false;
        // Any tap abandons a pending uncached open (a row tap below may set a new one).
        let abandoned = self.pending.take();
        match target {
            Some(Target::Card(c)) if self.card_needs_refresh(c, now) => {
                self.start_refresh(&mut req);
                self.sched.refreshed(now);
            }
            Some(Target::Refresh) => {
                self.start_refresh(&mut req);
                self.sched.refreshed(now);
            }
            Some(Target::MarkRead) => {
                if let View::Item { item, .. } = &self.view {
                    let mut o = net::lock(&self.outbox);
                    let m = o.toggle(&item.id);
                    if let Err(e) = o.save() {
                        logf!("outbox save: {e}");
                    }
                    drop(o);
                    logf!("mark-read {}: {m}", item.id);
                    req.net.push(NetCmd::OutboxChanged);
                    draw = Some(Wave::Nav);
                }
            }
            Some(Target::Light(i)) if *i <= 2 => {
                self.light.select(self.ops.as_mut(), *i);
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::AwayMode(i)) if AwayMode::from_index(*i).is_some() => {
                self.away_mode = AwayMode::from_index(*i);
                logf!(
                    "away mode: {:?} (segment {})",
                    self.effective_mode(),
                    self.effective_mode().index()
                );
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::Rotate) => {
                self.orientation = self.orientation.toggled();
                self.view = std::mem::replace(&mut self.view, View::Dashboard).first_page();
                logf!("rotate: now {:?}", self.orientation);
                self.persist();
                draw = Some(self.policy.rotate());
            }
            Some(Target::ReadingRow(id)) => {
                let stale = item_needs_fetch(&self.cache, id);
                if let Some(item) = self.open_cached(id) {
                    if stale {
                        // Shown as cached now; refreshed in the background (no hot swap).
                        req.net.push(NetCmd::Prefetch(vec![id.clone()]));
                    }
                    self.open_item(item);
                    draw = Some(Wave::Nav);
                } else if self.cfg.reading_base().is_some() {
                    self.pending = Some(id.clone());
                    req.net.push(NetCmd::Fetch(id.clone()));
                    draw = Some(Wave::Nav);
                } else {
                    logf!("item {id}: not cached and reading not configured");
                }
            }
            Some(Target::Usb) => {
                if crate::usb::button_acts(self.cfg.usb, crate::usb::link()) {
                    self.usb_requested = true;
                } else {
                    logf!(
                        "usb button: ignored (mode {:?}, link {:?})",
                        self.cfg.usb,
                        crate::usb::link()
                    );
                }
            }
            Some(t) => {
                if coalesce::turn_of(t).is_some() && is_stale(self.turn_quiet, t_down) {
                    logf!("page turn: dropped (touched during redraw)");
                } else if let (Some(_), Some(first)) =
                    (self.view.turned_page(t, self.pages()), coalesce::turn_of(t))
                {
                    // Fold the already-queued page turns, then render once.
                    let p0 = self.view.page();
                    let (delta, n) = drain(self, first);
                    let p = coalesce::final_page(p0, delta, self.pages());
                    if n > 1 {
                        logf!("page turn: coalesced {n} -> page {p}");
                    }
                    if p != p0 {
                        self.view = std::mem::replace(&mut self.view, View::Dashboard).with_page(p);
                        turned = true;
                        // Full-cadence page turns never touch the nav cadence.
                        draw = Some(self.policy.page_turn());
                    }
                } else if let Some(v) = self.view.navigate(t, self.pages()) {
                    self.view = v;
                    self.policy.view_changed();
                    draw = Some(Wave::Nav);
                }
            }
            None => {}
        }
        if draw.is_none() && abandoned.is_some() && self.pending.is_none() {
            draw = Some(Wave::Nav); // clear the abandoned row's busy state
        }
        if let Some(wave) = draw {
            req.draws.push(Draw::Whole {
                wave,
                turned,
                prefetch_index: true,
            });
        }
        req
    }

    /// A scheduler tick: battery and refresh start when due, then the tick's redraw.
    pub fn on_tick(&mut self, now: u64, mono: f64) -> Req {
        let mut req = Req::default();
        let plan = self.sched.tick(Tick {
            mono,
            wall: now,
            screensaver: self.light.away(),
        });
        if plan.resumed {
            logf!("suspend gap detected; full redraw");
        }
        if plan.refresh_feeds {
            self.battery = self
                .ops
                .lipc_get(POWERD, "battLevel")
                .ok()
                .and_then(|v| v.trim().parse().ok());
            self.start_refresh(&mut req);
        }
        if let Some(due) = plan.due {
            let (wave, dynamic) = self.policy.due(due);
            req.draws.push(Draw::Tick { wave, dynamic });
        }
        req
    }
}

/// The config state path (a constant on the device; tests use a temp file).
pub fn state_path() -> PathBuf {
    PathBuf::from(config::STATE_PATH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysops::tests::Fake;
    use screen::UpdateMode;

    struct T {
        s: Session,
        dir: PathBuf,
    }

    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn session(tag: &str) -> T {
        let dir = std::env::temp_dir().join(format!("datapad-sess-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.reading.url = Some("http://h:9/".into());
        let mut ops = Fake::default();
        let light = Light::new(&mut ops, true, cfg.light_levels, 1);
        let (outbox, _) = Outbox::load(&dir.join("outbox.json"));
        let s = Session::new(
            cfg,
            Cache::new(dir.join("cache")),
            &State::default(),
            light,
            Box::new(ops),
            Arc::new(Mutex::new(outbox)),
            dir.join("state.json"),
        );
        T { s, dir }
    }

    /// A frame that only carries a page count (page-turn tests that never render).
    fn paged_frame(pages: usize) -> Frame {
        Frame {
            orientation: Orientation::Portrait,
            surface: screen::Surface::new(1, 1, 255),
            dynamic: Vec::new(),
            targets: Vec::new(),
            pages,
        }
    }

    fn cache_item(s: &Session, id: &str) {
        let body = serde_json::json!({"id": id, "title": "t", "blocks": []}).to_string();
        s.cache.write(&item_key(id), &body).unwrap();
    }

    fn whole(wave: Wave, turned: bool) -> Draw {
        Draw::Whole {
            wave,
            turned,
            prefetch_index: true,
        }
    }

    fn no_drain(_: &Session, first: i32) -> (i32, usize) {
        (first, 1)
    }

    #[test]
    fn nav_dashboard_index_reader_and_back() {
        let mut t = session("nav");
        let s = &mut t.s;
        let now = Instant::now();
        let r = s.on_tap(Some(&Target::Queue(QueueId::Today)), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, View::Index { page: 0 });
        cache_item(s, "a");
        let r = s.on_tap(Some(&Target::ReadingRow("a".into())), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert!(r.net.is_empty(), "cached, no rev store, not stale");
        assert!(matches!(
            s.view,
            View::Item {
                page: 0,
                from: 0,
                ..
            }
        ));
        let r = s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, View::Index { page: 0 });
        let r = s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, View::Dashboard);
        assert_eq!(s.on_tap(None, now, 0, no_drain), Req::default());
    }

    #[test]
    fn mode_tap_persists_overrides_config_and_feeds_the_dashboard() {
        let mut t = session("mode");
        let s = &mut t.s;
        let now = Instant::now();
        assert_eq!(s.effective_mode(), AwayMode::None, "config default");
        let r = s.on_tap(Some(&Target::AwayMode(4)), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.effective_mode(), AwayMode::Mixed);
        assert_eq!(s.effective_mode().index(), 4);
        let (st, err) = State::load(&s.state_path);
        assert_eq!((st.away_mode, err), (Some(AwayMode::Mixed), None));
        s.on_tap(Some(&Target::AwayMode(1)), now, 0, no_drain);
        assert_eq!(
            State::load(&s.state_path).0.away_mode,
            Some(AwayMode::Gallery)
        );
        // A segment the control does not have changes nothing.
        s.on_tap(Some(&Target::AwayMode(9)), now, 0, no_drain);
        assert_eq!(s.effective_mode(), AwayMode::Gallery);
    }

    #[test]
    fn page_turn_cadence_coalescing_and_stale_drop() {
        let mut t = session("turn");
        let s = &mut t.s;
        s.view = View::Index { page: 0 };
        s.frame = Some(paged_frame(5));
        let now = Instant::now();
        let r = s.on_tap(Some(&Target::NextPage), now, 0, no_drain);
        let partial = Wave::Fixed(s.cfg.waveforms.page_turn, UpdateMode::Partial);
        assert_eq!(r.draws, [whole(partial, true)]);
        assert_eq!(s.view, View::Index { page: 1 });
        // Two more folded in by the drain: one render to page 3.
        let r = s.on_tap(Some(&Target::NextPage), now, 0, |_, f| (f + 2, 3));
        assert_eq!(r.draws.len(), 1);
        assert_eq!(s.view, View::Index { page: 4 });
        // Clamped at the end: no draw, the drain is never run.
        let r = s.on_tap(Some(&Target::NextPage), now, 0, |_, _| unreachable!());
        assert!(r.draws.is_empty());
        // Touched down before the last turn's redraw finished: dropped.
        s.turn_quiet = Some(now + std::time::Duration::from_secs(1));
        let r = s.on_tap(Some(&Target::PrevPage), now, 0, |_, _| unreachable!());
        assert!(r.draws.is_empty());
        assert_eq!(s.view, View::Index { page: 4 });
        assert!(s.on_down(5, 5, now).draws.is_empty(), "stale highlight");
        s.turn_quiet = None;
        assert_eq!(s.on_down(5, 5, now).draws, [Draw::Highlight(5, 5)]);
    }

    #[test]
    fn full_cadence_turn_uses_nav_full() {
        let mut t = session("turnfull");
        let s = &mut t.s;
        s.policy = RedrawPolicy::new(
            config::Waveforms {
                page_full_every: 1,
                ..s.cfg.waveforms
            },
            s.cfg.full_refresh_every,
        );
        s.view = View::Index { page: 0 };
        s.frame = Some(paged_frame(2));
        let r = s.on_tap(Some(&Target::NextPage), Instant::now(), 0, no_drain);
        assert_eq!(
            r.draws,
            [whole(
                Wave::Fixed(s.cfg.waveforms.nav, UpdateMode::Full),
                true
            )]
        );
    }

    #[test]
    fn mark_read_toggles_and_redraws_nav() {
        let mut t = session("mark");
        let s = &mut t.s;
        s.view = View::Item {
            item: crate::view::tests::item(),
            page: 0,
            from: 0,
        };
        let r = s.on_tap(Some(&Target::MarkRead), Instant::now(), 0, no_drain);
        assert_eq!(r.net, [NetCmd::OutboxChanged]);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert!(s.outbox.lock().unwrap().marked("a"));
    }

    #[test]
    fn item_layout_is_per_orientation_and_dropped_on_open() {
        let mut t = session("layout");
        let s = &mut t.s;
        let para =
            "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.";
        let blocks: Vec<_> = (0..40)
            .map(|_| serde_json::json!({"kind": "paragraph", "text": para}))
            .collect();
        let body = serde_json::json!({"id": "long", "title": "t", "blocks": blocks}).to_string();
        s.cache.write(&item_key("long"), &body).unwrap();
        let item = s.open_cached("long").unwrap();
        s.open_item(item.clone());
        assert!(s.layout.is_none(), "an open drops the layout");
        s.render(0);
        let pages = s.pages();
        assert!(pages > 1, "multi-page fixture");
        assert_eq!(
            s.layout.as_ref().unwrap().orientation(),
            Orientation::Portrait
        );
        // Rotation: page 0 and a layout for the new orientation; the frame matches a fresh render.
        s.orientation = Orientation::Landscape;
        s.view = std::mem::replace(&mut s.view, View::Dashboard).first_page();
        s.render(0);
        assert_eq!(
            s.layout.as_ref().unwrap().orientation(),
            Orientation::Landscape
        );
        let f = s.frame.as_ref().unwrap();
        assert_eq!(f.orientation, Orientation::Landscape);
        let fresh = ui::ItemLayout::new(&s.fonts, &item, Orientation::Landscape, PRESET, &|_| None)
            .page_frame(&s.fonts, 0, false, &ItemNav::default());
        assert_eq!(f.surface.data(), fresh.surface.data());
        assert_eq!(f.pages, fresh.pages);
        // Opening again (even the same id) rebuilds.
        s.open_item(item);
        assert!(s.layout.is_none());
        s.view = View::Dashboard;
        s.render(0);
        assert!(s.layout.is_none(), "leaving the item frees it");
    }

    #[test]
    fn uncached_row_fetches_then_opens_or_abandons() {
        let mut t = session("fetch");
        let s = &mut t.s;
        s.view = View::Index { page: 0 };
        let now = Instant::now();
        let r = s.on_tap(Some(&Target::ReadingRow("b".into())), now, 0, no_drain);
        assert_eq!(r.net, [NetCmd::Fetch("b".into())]);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.pending.as_deref(), Some("b"));
        // The fetch lands: the item opens with a nav redraw.
        cache_item(s, "b");
        let r = s.on_net(NetDone::Fetched {
            id: "b".into(),
            ok: true,
        });
        let done = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        assert_eq!(r.draws, [done]);
        assert!(matches!(&s.view, View::Item { item, .. } if item.id == "b"));
        // Abandoned: a tap on nothing while pending clears the busy row with a nav redraw.
        s.view = View::Index { page: 0 };
        s.on_tap(Some(&Target::ReadingRow("c".into())), now, 0, no_drain);
        let r = s.on_tap(None, now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.pending, None);
        // Its late result is ignored.
        let r = s.on_net(NetDone::Fetched {
            id: "c".into(),
            ok: false,
        });
        assert_eq!(r, Req::default());
    }

    #[test]
    fn refresh_start_and_completion() {
        let mut t = session("refresh");
        let s = &mut t.s;
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!(r.net, [NetCmd::Refresh]);
        assert_eq!(r.draws, [Draw::Busy]);
        assert!(s.busy);
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!((r.net, r.draws), (vec![NetCmd::Refresh], vec![]));
        let r = s.on_net(NetDone::Refreshed(Err("ota".into())));
        assert!(!s.busy);
        assert_eq!(s.wifi_note, "refused");
        assert_eq!(r.net, [NetCmd::Prefetch(vec![])]);
        assert_eq!(
            r.draws,
            [Draw::Whole {
                wave: Wave::Nav,
                turned: false,
                prefetch_index: false
            }]
        );
    }

    #[test]
    fn away_power_and_card_refresh() {
        let mut t = session("away");
        let s = &mut t.s;
        let r = s.on_power(0);
        assert_eq!(r.net, [NetCmd::DropPrefetch]);
        assert!(matches!(r.draws.as_slice(), [Draw::Away { .. }]));
        let r = s.on_net(NetDone::Refreshed(Ok(())));
        assert!(r.draws.is_empty(), "no redraw while away");
        let r = s.on_power(0);
        assert!(r.net.is_empty() && r.draws.is_empty());
        // Empty cache: the weather card is not fresh, so a tap refreshes.
        assert!(s.card_needs_refresh(&CardId::Weather, 0));
        assert!(!s.card_needs_refresh(&CardId::Clock, 0));
    }

    #[test]
    fn post_resume_press_is_fresh_and_exits_away_once() {
        use crate::suspend::{Suspender, AWAY_GRACE, DRIVER_MARGIN};
        use crate::view::is_stale;
        let mut t = session("resume");
        let s = &mut t.s;
        s.ops = Box::new(Fake {
            values: vec![("wirelessEnable", "0")],
            ..Fake::default()
        });
        s.on_power(0);
        s.power_quiet = Some(Instant::now()); // the away draw, as `apply` sets it
        let mut z = Suspender::new(true);
        let t0 = Instant::now();
        z.track(s.ops.as_mut(), s.light.away(), t0, 0);
        // The driver reads unloaded: seen once, then asleep after the teardown margin.
        let seen = t0 + AWAY_GRACE;
        assert!(!z.step(s.ops.as_mut(), true, true, seen, &|| 0, &|| {}));
        assert!(z.step(
            s.ops.as_mut(),
            true,
            true,
            seen + DRIVER_MARGIN,
            &|| 0,
            &|| {}
        ));
        let press = Instant::now();
        assert!(!is_stale(s.power_quiet, press), "the wake press is fresh");
        s.on_power(0);
        assert!(!s.light.away(), "one press exits away");
        z.track(s.ops.as_mut(), s.light.away(), press, 0);
        assert!(!z.step(
            s.ops.as_mut(),
            true,
            true,
            press + AWAY_GRACE,
            &|| 0,
            &|| {}
        ));
    }

    fn wedge(s: &mut Session, e: &str) {
        s.on_net(NetDone::Refreshed(Err(e.into())));
    }

    #[test]
    fn stuck_hint_after_three_wedge_failures_cleared_by_success() {
        let mut t = session("stuck");
        let s = &mut t.s;
        for n in 1..=2 {
            wedge(s, "lipc: cmState");
            assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("refused", n));
        }
        // OTA / cancel / unexpected prior neither count nor reset.
        wedge(s, "cancelled");
        wedge(s, "unexpected wirelessEnable value \"x\"");
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("refused", 2));
        wedge(s, "timed out waiting for CONNECTED");
        assert_eq!(s.wifi_note, STUCK_HINT);
        wedge(s, "cancelled");
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), (STUCK_HINT, 3));
        s.on_net(NetDone::Refreshed(Ok(())));
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("off", 0));
        wedge(s, "lipc: cmState");
        assert_eq!(s.wifi_note, "refused", "the run starts over");
    }

    #[test]
    fn stuck_hint_fits_the_status_line() {
        let t = session("fit");
        let line = format!("Battery 100% \u{b7} Wi-Fi {STUCK_HINT} \u{b7} refreshed 12:34");
        let w = t.s.fonts.measure(ui::Weight::Regular, &line, 24.0);
        // The status line is ellipsized at 850 px in both orientations (ui `dashboard`).
        assert!(w <= 850, "{line:?} is {w} px");
    }

    #[test]
    fn press_during_a_refresh_result_redraw_is_honored_once() {
        let mut t = session("honor");
        let s = &mut t.s;
        let press = Instant::now();
        let r = s.on_net(NetDone::Refreshed(Ok(())));
        assert!(matches!(r.draws.as_slice(), [Draw::Whole { .. }]));
        s.drawn_whole(Instant::now(), false);
        s.drawn_whole(Instant::now(), true);
        assert!(!is_stale(s.power_quiet, press), "not a power-caused redraw");
        s.on_power(0);
        assert!(s.light.away(), "one toggle");
    }

    #[test]
    fn presses_queued_during_power_redraws_are_dropped() {
        let mut t = session("drop");
        let s = &mut t.s;
        // Away entry: the away draw stamps.
        let before = Instant::now();
        s.on_power(0);
        assert!(s.light.away());
        s.drawn_away(Instant::now());
        assert!(is_stale(s.power_quiet, before));
        // Away exit: the redraw is a later tick; a refresh result may be drawn first.
        s.power_quiet = None;
        s.on_power(0);
        assert!(!s.light.away());
        let queued = Instant::now();
        s.drawn_whole(Instant::now(), false); // refresh result applied before the tick
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the result redraw"
        );
        let queued = Instant::now();
        s.drawn_whole(Instant::now(), true); // the exit redraw itself
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the exit redraw"
        );
        // The run is over: later redraws no longer stamp.
        let stamp = s.power_quiet;
        s.drawn_whole(Instant::now(), true);
        assert_eq!(s.power_quiet, stamp);
    }
}
