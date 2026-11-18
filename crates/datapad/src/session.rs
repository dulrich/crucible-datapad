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
    Astro, AwayContent, CardId, Daily, DashboardInput, DeviceStatus, Feed, Fonts, Forecast, Frame,
    ItemLayout, ItemNav, QueueId, RateLimits, ReadingIndex, ReadingItem, SettingsInput, Target,
    REFRESH_CHOICES_MIN,
};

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
    classify, evict_images, item_needs_fetch, load_images, K_ASTRO, K_DAILY, K_RATE, K_READING,
    K_WEATHER,
};
use crate::sysops::{SystemOps, POWERD};
use crate::view::{is_stale, Origin, View};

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
    /// A Bookshelf book was tapped: the event loop ends the session and `run` opens it.
    pub book_requested: Option<String>,
    /// The Bookshelf list (`cc.db`), read at session start and when the Bookshelf opens.
    pub books: Vec<ui::BookEntry>,
    /// The Bookshelf note when the last read failed.
    pub books_note: Option<String>,
    /// A list read failure was logged (logged once per session).
    pub books_err_logged: bool,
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
    /// The dashboard's selected queue tab (not persisted).
    pub queue_tab: QueueId,
    /// The Settings overrides as loaded and changed (the orientation, light and away fields of
    /// this copy are not authoritative; the session's own fields are, see `persist`).
    pub prefs: State,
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
        let mut s = Session {
            cache,
            fonts: Fonts::embedded().with_unsupported(cfg.unsupported_glyphs),
            sched: Scheduler::new(state.refresh_secs(&cfg)),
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
            book_requested: None,
            books: Vec::new(),
            books_note: None,
            books_err_logged: false,
            highlighted: None,
            turn_quiet: None,
            power_quiet: None,
            power_redraw: false,
            away_next: state.away_next,
            away_mode: state.away_mode,
            state_path,
            queue_tab: QueueId::Today,
            prefs: state.clone(),
        };
        s.load_books();
        s
    }

    /// (Re)read the Bookshelf list; a failure empties it, sets the note and logs once.
    pub fn load_books(&mut self) {
        match crate::bookshelf::load(self.ops.as_mut()) {
            Ok(b) => {
                logf!("bookshelf: {} books", b.len());
                self.books = b;
                self.books_note = None;
            }
            Err(e) => {
                if !self.books_err_logged {
                    logf!("bookshelf: list unavailable: {e}");
                    self.books_err_logged = true;
                }
                self.books.clear();
                self.books_note = Some("Bookshelf unavailable".into());
            }
        }
    }

    /// The feed refresh interval in force (Settings override, else `config.json`).
    pub fn refresh_secs(&self) -> u64 {
        self.prefs.refresh_secs(&self.cfg)
    }

    /// Cached feeds older than this are Stale: twice the effective refresh interval, so a
    /// Settings change moves it too.
    pub fn stale_after(&self) -> u64 {
        self.refresh_secs() * 2
    }

    /// Suspend while away, as in force from the next away entry.
    pub fn suspend_enabled(&self) -> bool {
        self.prefs.suspend_enabled(&self.cfg)
    }

    pub fn reading_feed(&self, now: u64) -> Feed<ReadingIndex> {
        if self.cfg.reading_base().is_none() {
            return Feed::Missing(Some("not configured".into()));
        }
        classify(self.cache.read_at(K_READING, now), self.stale_after())
    }

    fn weather_feed(&self, now: u64) -> Feed<Forecast> {
        classify(self.cache.read_at(K_WEATHER, now), self.stale_after())
    }

    fn astro_feed(&self, now: u64) -> Feed<Astro> {
        classify(self.cache.read_at(K_ASTRO, now), self.stale_after())
    }

    fn rate_feed(&self, now: u64) -> Feed<RateLimits> {
        classify(self.cache.read_at(K_RATE, now), self.stale_after())
    }

    fn daily_feed(&self, now: u64) -> Feed<Daily> {
        classify(
            self.cache.read_at::<Daily>(K_DAILY, now),
            self.stale_after(),
        )
    }

    /// The ids the queue's index lists, in index order: the queue's entries minus the locally
    /// read ones (what `reading_index` shows), plus `keep` (the open item, so marking it read
    /// does not lose its neighbours).
    fn queue_order(&self, queue: QueueId, keep: Option<&str>, now: u64) -> Vec<String> {
        let read = self.read_set();
        match self.reading_feed(now).value() {
            Some(idx) if queue != QueueId::Bookshelf => ui::queue_entries(idx, queue)
                .into_iter()
                .filter(|e| !read.contains(&e.id) || keep == Some(e.id.as_str()))
                .map(|e| e.id.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The reader bar state of the open item: neighbours in its queue's filtered order. An item
    /// that is not in the queue at all (the index refreshed it away) has neither neighbour and
    /// no position.
    fn item_nav(&self, queue: QueueId, id: &str, now: u64) -> ItemNav {
        let order = self.queue_order(queue, Some(id), now);
        match order.iter().position(|x| x == id) {
            Some(i) => ItemNav {
                prev: i > 0,
                next: i + 1 < order.len(),
                position: Some((i + 1, order.len())),
                progress: None,
            },
            None => ItemNav::default(),
        }
    }

    /// The neighbour of the open item (`step` -1 / +1) in its queue's order.
    fn neighbour(&self, step: i32, now: u64) -> Option<String> {
        let View::Item { item, queue, .. } = &self.view else {
            return None;
        };
        let order = self.queue_order(*queue, Some(&item.id), now);
        let i = order.iter().position(|x| *x == item.id)?;
        let j = if step < 0 { i.checked_sub(1)? } else { i + 1 };
        order.get(j).cloned()
    }

    /// The frame of one index page (a queue's reading rows, or the empty Bookshelf).
    fn index_frame(&self, queue: QueueId, page: usize, now: u64) -> Frame {
        if queue == QueueId::Bookshelf {
            return ui::bookshelf_index(
                &self.fonts,
                &self.books,
                page,
                self.orientation,
                self.books_note.as_deref(),
            );
        }
        ui::reading_index(
            &self.fonts,
            &self.reading_feed(now),
            Some(queue),
            page,
            self.orientation,
            &self.read_set(),
            self.pending.as_deref(),
            &std::collections::HashMap::new(),
        )
    }

    /// The index page that lists `id` (Back from an item that next/prev moved); `fallback` when
    /// the id is not listed (marked read meanwhile).
    fn index_page_of(&self, queue: QueueId, id: &str, fallback: usize, now: u64) -> usize {
        let pages = self.index_frame(queue, 0, now).pages;
        for p in 0..pages {
            let f = self.index_frame(queue, p, now);
            if f.targets
                .iter()
                .any(|(_, t)| matches!(t, Target::ReadingRow(r) if r == id))
            {
                return p;
            }
        }
        fallback.min(pages.max(1) - 1)
    }

    fn settings_input(&self) -> SettingsInput {
        let mins = self.refresh_secs() / 60;
        let refresh = (0..REFRESH_CHOICES_MIN.len())
            .min_by_key(|&i| u64::from(REFRESH_CHOICES_MIN[i]).abs_diff(mins))
            .unwrap_or(0);
        // The USB mode shown is the one for the next launch (override, else the launch value).
        let usb = self
            .prefs
            .usb_mode
            .as_deref()
            .and_then(config::UsbMode::parse)
            .unwrap_or(self.cfg.usb);
        SettingsInput {
            away_mode: self.effective_mode().index(),
            light: self.light.selected(),
            orientation: u8::from(self.orientation == Orientation::Landscape),
            reader_size: self.prefs.reader_preset(),
            density: self.prefs.density_preset(),
            refresh: refresh as u8,
            suspend: self.suspend_enabled(),
            usb_mode: u8::from(usb == config::UsbMode::Handback),
            burn_style: self.prefs.burn_style().index(),
        }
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
            astro: self.astro_feed(now),
            daily: self.daily_feed(now),
            reading: self.reading_feed(now),
            bookshelf: self.books.clone(),
            progress: std::collections::HashMap::new(),
            queue_tab: self.queue_tab,
            density: self.prefs.density_preset(),
            light: self.light.selected(),
            busy: self.busy,
            usb: crate::usb::link().control(self.cfg.usb),
            utc_offset: clock::utc_offset(now),
            burn_style: self.prefs.burn_style(),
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
            View::Index { queue, page } => {
                self.layout = None;
                self.index_frame(*queue, *page, now)
            }
            View::Settings { .. } => {
                self.layout = None;
                ui::settings(&self.fonts, &self.settings_input(), self.orientation)
            }
            View::Item {
                item, page, queue, ..
            } => {
                let preset = self.prefs.reader_preset();
                // The layout is per orientation; an open drops it (`open_item`), so a present
                // one is for this item.
                if self
                    .layout
                    .as_ref()
                    .is_none_or(|l| l.orientation() != self.orientation || l.preset() != preset)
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
                        preset,
                        &look,
                    ));
                }
                let marked = net::lock(&self.outbox).marked(&item.id);
                let nav = self.item_nav(*queue, &item.id, now);
                match &self.layout {
                    Some(l) => l.page_frame(&self.fonts, *page, marked, &nav),
                    None => unreachable!("layout built above"),
                }
            }
        };
        // The page is clamped here, where the page count is known: a remembered page opens
        // unclamped (`open_item`) and lands on the last page when the item got shorter.
        self.view = std::mem::replace(&mut self.view, View::Dashboard).clamp_page(frame.pages);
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

    /// Record the open item's page in the page memory (a no-op on any other view). Called when
    /// the item is left; the caller persists.
    fn remember_item_page(&mut self) {
        if let View::Item { item, page, .. } = &self.view {
            let memo = config::PageMemo {
                id: item.id.clone(),
                page: *page,
                orientation: self.orientation,
                preset: self.prefs.reader_preset(),
            };
            self.prefs.remember_page(memo);
        }
    }

    /// The open item is being left (Back, next/prev, Settings, rotation): remember its page and
    /// persist once. Page turns inside an item never come here.
    fn leave_item(&mut self) {
        if matches!(self.view, View::Item { .. }) {
            self.remember_item_page();
            self.persist();
        }
    }

    /// The session is ending: persist the open item's page with the rest of the state.
    pub fn on_exit(&mut self) {
        self.leave_item();
    }

    fn persist(&self) {
        let st = State {
            orientation: self.orientation,
            light: self.light.selected(),
            away_next: self.away_next,
            away_mode: self.away_mode,
            ..self.prefs.clone()
        };
        // State::save itself is silent once storage was handed back to USB.
        match st.save(Path::new(&self.state_path)) {
            Ok(()) => logf!("state saved: {st:?}"),
            Err(e) => logf!("state save: {e}"),
        }
    }

    /// Open a cached item from the current index page or the dashboard, or from the open item
    /// (next/prev keeps its queue and origin). The page is the remembered one when it was left
    /// under this orientation and reader preset, else 0; `render` clamps it to the page count.
    fn open_item(&mut self, item: ReadingItem) {
        let (queue, origin) = match &self.view {
            View::Index { queue, page } => (*queue, Origin::Index(*page)),
            View::Item { queue, origin, .. } => (*queue, *origin),
            _ => (self.queue_tab, Origin::Dashboard),
        };
        // Next/prev leaves the open item.
        self.leave_item();
        let page = self
            .prefs
            .recall_page(&item.id, self.orientation, self.prefs.reader_preset())
            .unwrap_or(0);
        self.layout = None;
        self.view = View::Item {
            item: Box::new(item),
            page,
            origin,
            queue,
        };
        self.policy.view_changed();
    }

    /// Open `id` as a tapped index row does: from the cache (refreshing a stale copy in the
    /// background), else an item fetch with the row pending. The wave to redraw with.
    fn open_row(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        let stale = item_needs_fetch(&self.cache, id);
        if let Some(item) = self.open_cached(id) {
            if stale {
                // Shown as cached now; refreshed in the background (no hot swap).
                req.net.push(NetCmd::Prefetch(vec![id.to_string()]));
            }
            self.open_item(item);
            Some(Wave::Nav)
        } else if self.cfg.reading_base().is_some() {
            self.pending = Some(id.to_string());
            req.net.push(NetCmd::Fetch(id.to_string()));
            Some(Wave::Nav)
        } else {
            logf!("item {id}: not cached and reading not configured");
            None
        }
    }

    /// A rotation: toggle the orientation, restart pagination, persist.
    fn rotate(&mut self) -> Wave {
        // The page the item was left on, under the orientation that paginated it.
        self.remember_item_page();
        self.orientation = self.orientation.toggled();
        self.view = std::mem::replace(&mut self.view, View::Dashboard).first_page();
        logf!("rotate: now {:?}", self.orientation);
        self.persist();
        self.policy.rotate()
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
                    // A row tapped on the dashboard opens too (the view is still the dashboard).
                    if let (Some(item), View::Dashboard | View::Index { .. } | View::Item { .. }) =
                        (item, &self.view)
                    {
                        self.open_item(item);
                    }
                    if !away {
                        req.draws.push(whole);
                    }
                } else if !ok {
                    logf!("item {id}: fetch failed");
                }
            }
            // WP-5: open on completion (the store itself is already current on disk).
            NetDone::BookOpened { id, ok } => {
                logf!("book {id}: open job done ok={ok}");
            }
            // WP-5: open on completion (re-join the Bookshelf from the refreshed index).
            NetDone::BookIndex => {}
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
            Some(Target::Rotate) => draw = Some(self.rotate()),
            Some(Target::SetOrientation(i))
                if *i <= 1 && (*i == 1) != (self.orientation == Orientation::Landscape) =>
            {
                draw = Some(self.rotate());
            }
            Some(Target::ReadingRow(id)) => draw = self.open_row(id, &mut req),
            Some(t @ (Target::PrevItem | Target::NextItem)) => {
                let step = if *t == Target::PrevItem { -1 } else { 1 };
                match self.neighbour(step, now) {
                    Some(id) => draw = self.open_row(&id, &mut req),
                    None => logf!("item nav: no neighbour"),
                }
            }
            Some(Target::Queue(q)) if matches!(self.view, View::Dashboard) => {
                if *q == self.queue_tab {
                    // The selected tab (or its "open list" affordance) opens the list.
                    if *q == QueueId::Bookshelf {
                        self.load_books();
                    }
                    self.view = View::Index { queue: *q, page: 0 };
                    self.policy.view_changed();
                } else {
                    self.queue_tab = *q;
                }
                draw = Some(Wave::Nav);
            }
            Some(Target::Back) if matches!(self.view, View::Item { .. }) => {
                // The item last shown may sit on another index page than the one it was
                // opened from (next/prev), so find its page in the queue's current index.
                self.leave_item();
                if let View::Item {
                    item,
                    origin,
                    queue,
                    ..
                } = &self.view
                {
                    self.view = match origin {
                        Origin::Dashboard => View::Dashboard,
                        Origin::Index(from) => View::Index {
                            queue: *queue,
                            page: self.index_page_of(*queue, &item.id, *from, now),
                        },
                    };
                    self.policy.view_changed();
                    draw = Some(Wave::Nav);
                }
            }
            Some(Target::SetReaderSize(i)) if usize::from(*i) < ui::READER_SIZES.len() => {
                self.prefs.reader_size = Some(*i);
                self.layout = None;
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::SetDensity(i)) if usize::from(*i) < ui::DENSITIES.len() => {
                self.prefs.density = Some(*i);
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::SetRefresh(i)) if usize::from(*i) < REFRESH_CHOICES_MIN.len() => {
                self.prefs.refresh_min = Some(REFRESH_CHOICES_MIN[usize::from(*i)]);
                self.sched.set_refresh_secs(self.refresh_secs());
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::SetSuspend(on)) => {
                self.prefs.suspend = Some(*on);
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::SetBurnStyle(i)) if ui::BurnStyle::from_index(*i).is_some() => {
                self.prefs.burn_style = Some(*i);
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::SetUsbMode(i)) if *i <= 1 => {
                // Persisted only: the running session keeps the mode it launched with.
                let name = if *i == 1 { "handback" } else { "button" };
                self.prefs.usb_mode = Some(name.to_string());
                self.persist();
                draw = Some(Wave::Nav);
            }
            Some(Target::Book(path)) => {
                // The event loop ends the session; `run` opens the book after the restore.
                logf!("bookshelf: open requested {path}");
                self.book_requested = Some(path.clone());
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
                    if matches!(v, View::Settings { .. }) {
                        self.leave_item();
                    }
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
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Today,
                page: 0
            }
        );
        cache_item(s, "a");
        let r = s.on_tap(Some(&Target::ReadingRow("a".into())), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert!(r.net.is_empty(), "cached, no rev store, not stale");
        assert!(matches!(
            s.view,
            View::Item {
                page: 0,
                origin: Origin::Index(0),
                queue: QueueId::Today,
                ..
            }
        ));
        let r = s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Today,
                page: 0
            }
        );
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
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        s.frame = Some(paged_frame(5));
        let now = Instant::now();
        let r = s.on_tap(Some(&Target::NextPage), now, 0, no_drain);
        let partial = Wave::Fixed(s.cfg.waveforms.page_turn, UpdateMode::Partial);
        assert_eq!(r.draws, [whole(partial, true)]);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Today,
                page: 1
            }
        );
        // Two more folded in by the drain: one render to page 3.
        let r = s.on_tap(Some(&Target::NextPage), now, 0, |_, f| (f + 2, 3));
        assert_eq!(r.draws.len(), 1);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Today,
                page: 4
            }
        );
        // Clamped at the end: no draw, the drain is never run.
        let r = s.on_tap(Some(&Target::NextPage), now, 0, |_, _| unreachable!());
        assert!(r.draws.is_empty());
        // Touched down before the last turn's redraw finished: dropped.
        s.turn_quiet = Some(now + std::time::Duration::from_secs(1));
        let r = s.on_tap(Some(&Target::PrevPage), now, 0, |_, _| unreachable!());
        assert!(r.draws.is_empty());
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Today,
                page: 4
            }
        );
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
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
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
            origin: Origin::Index(0),
            queue: QueueId::Today,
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
        let fresh = ui::ItemLayout::new(
            &s.fonts,
            &item,
            Orientation::Landscape,
            config::READER_DEFAULT,
            &|_| None,
        )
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
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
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
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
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

    /// A reading index of `n` entries `e00..`, queue-tagged by `queue(i)`, written to the cache.
    fn cache_index(s: &Session, n: usize, queue: impl Fn(usize) -> Option<&'static str>) {
        let items: Vec<_> = (0..n)
            .map(|i| {
                let mut e = serde_json::json!({
                    "id": format!("e{i:02}"),
                    "title": format!("Entry number {i}"),
                    "fetchedAt": "2026-11-17T00:00:00Z",
                });
                if let Some(q) = queue(i) {
                    e["queue"] = q.into();
                }
                e
            })
            .collect();
        let body = serde_json::json!({ "items": items }).to_string();
        s.cache.write(K_READING, &body).unwrap();
    }

    fn open(s: &mut Session, id: &str) {
        let now = Instant::now();
        s.view = View::Index {
            queue: QueueId::Backlog,
            page: 0,
        };
        // Keep an item the test cached itself (a long one).
        if !matches!(s.cache.read::<ReadingItem>(&item_key(id)), Ok(Some(_))) {
            cache_item(s, id);
        }
        s.on_tap(
            Some(&Target::ReadingRow(id.into())),
            now,
            now_secs(),
            no_drain,
        );
    }

    fn item_id(s: &Session) -> &str {
        match &s.view {
            View::Item { item, .. } => &item.id,
            v => panic!("not an item: {v:?}"),
        }
    }

    #[test]
    fn dashboard_tab_select_vs_open_and_back() {
        let mut t = session("tabs");
        let s = &mut t.s;
        let now = Instant::now();
        assert_eq!(s.queue_tab, QueueId::Today);
        // Another tab only selects it: a dashboard redraw, no navigation.
        let r = s.on_tap(Some(&Target::Queue(QueueId::Works)), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!((&s.view, s.queue_tab), (&View::Dashboard, QueueId::Works));
        // The selected tab (or "open list") opens that queue's index.
        s.on_tap(Some(&Target::Queue(QueueId::Works)), now, 0, no_drain);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Works,
                page: 0
            }
        );
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(s.view, View::Dashboard);
        assert_eq!(s.queue_tab, QueueId::Works, "the tab stays selected");
        for q in QueueId::ALL {
            s.queue_tab = q;
            s.on_tap(Some(&Target::Queue(q)), now, 0, no_drain);
            assert_eq!(s.view, View::Index { queue: q, page: 0 });
            s.render(0);
            s.on_tap(Some(&Target::Back), now, 0, no_drain);
        }
        // Bookshelf: the fake's list read fails → an empty list with its note; tapping a book
        // records the open request and draws nothing.
        assert_eq!(s.books_note.as_deref(), Some("Bookshelf unavailable"));
        assert!(s.books_err_logged);
        s.view = View::Index {
            queue: QueueId::Bookshelf,
            page: 0,
        };
        s.render(0);
        let r = s.on_tap(Some(&Target::Book("/x".into())), now, 0, no_drain);
        assert_eq!(r, Req::default());
        assert_eq!(s.book_requested.as_deref(), Some("/x"));
    }

    #[test]
    fn bookshelf_reloads_on_open_and_lists_books() {
        let mut t = session("books");
        let s = &mut t.s;
        assert!(s.books.is_empty());
        let hex = |v: &str| v.bytes().map(|b| format!("{b:02X}")).collect::<String>();
        let row = format!(
            "{}|{}||1|50|application/x-kfx-ebook\n",
            hex("/mnt/us/documents/A.kfx"),
            hex("A")
        );
        s.ops = Box::new(Fake {
            books: Some(row),
            ..Fake::default()
        });
        let now = Instant::now();
        s.queue_tab = QueueId::Bookshelf;
        s.on_tap(Some(&Target::Queue(QueueId::Bookshelf)), now, 0, no_drain);
        assert_eq!(s.books.len(), 1);
        assert_eq!(s.books_note, None);
        s.render(0);
        assert!(s
            .frame
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .any(|(_, t)| *t == Target::Book("/mnt/us/documents/A.kfx".into())));
    }

    #[test]
    fn settings_round_trip_from_dashboard_and_item() {
        let mut t = session("setrt");
        let s = &mut t.s;
        let now = Instant::now();
        s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        assert!(matches!(&s.view, View::Settings { from } if **from == View::Dashboard));
        s.render(0);
        assert!(s.frame.is_some());
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(s.view, View::Dashboard);
        // From an item on page 1: Back returns to that very page.
        cache_index(s, 3, |_| None);
        open(s, "e01");
        s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(1);
        let before = s.view.clone();
        s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        assert!(matches!(s.view, View::Settings { .. }));
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(s.view, before);
        assert_eq!(s.view.page(), 1);
    }

    #[test]
    fn item_next_prev_ends_position_and_uncached_neighbour() {
        let mut t = session("nextprev");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        // Queue tags: e00 e02 e04 today; e01 e03 works; e05 untagged (backlog).
        cache_index(s, 6, |i| match i {
            0 | 2 | 4 => Some("today"),
            1 | 3 => Some("works"),
            _ => None,
        });
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        cache_item(s, "e00");
        cache_item(s, "e04");
        s.on_tap(Some(&Target::ReadingRow("e00".into())), now, wall, no_drain);
        let nav = s.item_nav(QueueId::Today, "e00", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 3)))
        );
        // Prev at the start is a no-op.
        let r = s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
        assert_eq!((item_id(s), r), ("e00", Req::default()));
        // Next neighbour (e02) is not cached: it behaves like tapping its row.
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(r.net, [NetCmd::Fetch("e02".into())]);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.pending.as_deref(), Some("e02"));
        assert_eq!(
            item_id(s),
            "e00",
            "still the old item until the fetch lands"
        );
        cache_item(s, "e02");
        s.on_net(NetDone::Fetched {
            id: "e02".into(),
            ok: true,
        });
        assert_eq!(item_id(s), "e02");
        let nav = s.item_nav(QueueId::Today, "e02", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (true, true, Some((2, 3)))
        );
        // A cached neighbour opens directly; at the end Next does nothing.
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!((item_id(s), r.net.is_empty()), ("e04", true));
        let nav = s.item_nav(QueueId::Today, "e04", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (true, false, Some((3, 3)))
        );
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!((item_id(s), r), ("e04", Req::default()));
        let r = s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
        assert_eq!(item_id(s), "e02");
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        s.render(wall);
        assert!(s.frame.is_some());
    }

    #[test]
    fn item_nav_follows_read_marks_and_missing_items() {
        let mut t = session("navread");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index(s, 4, |_| None);
        for i in 0..4 {
            cache_item(s, &format!("e{i:02}"));
        }
        open(s, "e01");
        // e00 is read elsewhere: the index hides it, so e01 is the first of three.
        s.outbox.lock().unwrap().toggle("e00");
        let nav = s.item_nav(QueueId::Backlog, "e01", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 3)))
        );
        // Marking the open item read keeps its place and neighbours (it is kept in the order).
        s.on_tap(Some(&Target::MarkRead), now, wall, no_drain);
        let nav = s.item_nav(QueueId::Backlog, "e01", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 3)))
        );
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!((item_id(s), r.net.is_empty()), ("e02", true));
        // Next never lands on a read item: e01 (read) is skipped going back.
        let nav = s.item_nav(QueueId::Backlog, "e02", wall);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 2)))
        );
        // An item the index no longer lists has no neighbours and no position.
        let gone = s.item_nav(QueueId::Backlog, "zzz", wall);
        assert_eq!((gone.prev, gone.next, gone.position), (false, false, None));
        let other = s.item_nav(QueueId::Works, "e02", wall);
        assert_eq!(other.position, None, "not in that queue");
    }

    #[test]
    fn back_from_item_after_next_crosses_index_pages() {
        let mut t = session("backpage");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        let n = 60;
        cache_index(s, n, |_| None);
        for i in 0..n {
            cache_item(s, &format!("e{i:02}"));
        }
        open(s, "e00");
        for _ in 0..30 {
            s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        }
        assert_eq!(item_id(s), "e30");
        assert!(
            matches!(
                &s.view,
                View::Item {
                    origin: Origin::Index(0),
                    ..
                }
            ),
            "opened from page 0"
        );
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        let View::Index { queue, page } = s.view.clone() else {
            panic!("not an index: {:?}", s.view)
        };
        assert_eq!(queue, QueueId::Backlog);
        assert!(page > 0, "the original page 0 would be wrong");
        s.render(wall);
        assert!(
            s.visible_rows().contains(&"e30".to_string()),
            "page {page} shows the item last shown"
        );
        // Back again leaves for the dashboard.
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        assert_eq!(s.view, View::Dashboard);
    }

    #[test]
    fn settings_taps_persist_overrides_and_apply() {
        let mut t = session("setovr");
        let s = &mut t.s;
        let now = Instant::now();
        s.view = View::Settings {
            from: Box::new(View::Dashboard),
        };
        assert_eq!(s.refresh_secs(), 1800);
        let stale = s.stale_after();
        assert_eq!(stale, 3600);
        let tap = |s: &mut Session, t: Target| s.on_tap(Some(&t), now, 0, no_drain);
        let r = tap(s, Target::SetReaderSize(2));
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        tap(s, Target::SetDensity(0));
        tap(s, Target::SetRefresh(0));
        tap(s, Target::SetSuspend(false));
        tap(s, Target::SetUsbMode(1));
        assert_eq!(s.settings_input().burn_style, 0, "default Arc");
        let r = tap(s, Target::SetBurnStyle(2));
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.dashboard_input(0).burn_style, ui::BurnStyle::Bars);
        let launch_usb = s.cfg.usb;
        assert_eq!(s.refresh_secs(), 900, "15 min");
        assert_eq!(
            s.stale_after(),
            1800,
            "stale follows the effective interval"
        );
        assert!(!s.suspend_enabled());
        assert_eq!(
            s.cfg.usb, launch_usb,
            "the running session keeps its launch USB mode"
        );
        // Out-of-range indices change nothing.
        tap(s, Target::SetReaderSize(3));
        tap(s, Target::SetRefresh(3));
        tap(s, Target::SetUsbMode(2));
        let r = tap(s, Target::SetBurnStyle(3));
        assert!(r.draws.is_empty(), "out of range burn style");
        assert_eq!(s.prefs.burn_style, Some(2));
        assert_eq!(s.prefs.reader_size, Some(2));
        assert_eq!(s.prefs.refresh_min, Some(15));
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(
            (st.reader_size, st.density, st.refresh_min, st.suspend),
            (Some(2), Some(0), Some(15), Some(false))
        );
        assert_eq!(st.usb_mode.as_deref(), Some("handback"));
        assert_eq!(st.burn_style, Some(2), "burn style persisted");
        // The Settings frame shows the new values.
        let i = s.settings_input();
        assert_eq!(
            (i.reader_size, i.density, i.refresh, i.suspend, i.usb_mode),
            (2, 0, 0, false, 1)
        );
        // The orientation segment and the shared handlers work from Settings.
        tap(s, Target::SetOrientation(1));
        assert_eq!(s.orientation, Orientation::Landscape);
        let r = tap(s, Target::SetOrientation(1));
        assert!(r.draws.is_empty(), "already landscape");
        tap(s, Target::Light(2));
        assert_eq!(s.light.selected(), 2);
        // A new session on the saved state starts with the overrides.
        let (outbox, _) = Outbox::load(&t.dir.join("outbox2.json"));
        let mut ops = Fake::default();
        let light = Light::new(&mut ops, true, [0, 4, 8], 1);
        let s2 = Session::new(
            Config::default(),
            Cache::new(t.dir.join("cache")),
            &st,
            light,
            Box::new(ops),
            Arc::new(Mutex::new(outbox)),
            t.dir.join("state.json"),
        );
        assert_eq!((s2.prefs.reader_preset(), s2.refresh_secs()), (2, 900));
        assert!(!s2.suspend_enabled());
        assert_eq!(s2.settings_input().burn_style, 2, "burn style round trip");
        assert_eq!(s2.dashboard_input(0).burn_style, ui::BurnStyle::Bars);
    }

    /// A reading index written to the cache: each entry `(id, queues)` lists every queue it is
    /// in (`queue` is the first, as the exporter sets it).
    fn cache_index_sets(s: &Session, entries: &[(&str, &[&str])]) {
        let items: Vec<_> = entries
            .iter()
            .map(|(id, qs)| {
                serde_json::json!({
                    "id": id,
                    "title": format!("Title {id}"),
                    "fetchedAt": "2026-11-17T00:00:00Z",
                    "queue": qs[0],
                    "queues": qs,
                })
            })
            .collect();
        s.cache
            .write(
                K_READING,
                &serde_json::json!({ "items": items }).to_string(),
            )
            .unwrap();
    }

    fn cache_long_item(s: &Session, id: &str, paragraphs: usize) {
        let para =
            "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.";
        let blocks: Vec<_> = (0..paragraphs)
            .map(|_| serde_json::json!({"kind": "paragraph", "text": para}))
            .collect();
        let body = serde_json::json!({"id": id, "title": "t", "blocks": blocks}).to_string();
        s.cache.write(&item_key(id), &body).unwrap();
    }

    /// A new session on the state file the first one saved (a relaunch), same cache.
    fn relaunch(t: &T) -> Session {
        let (st, err) = State::load(&t.dir.join("state.json"));
        assert_eq!(err, None, "state.json loads");
        let mut cfg = Config::default();
        cfg.reading.url = Some("http://h:9/".into());
        let mut ops = Fake::default();
        let light = Light::new(&mut ops, true, cfg.light_levels, 1);
        let (outbox, _) = Outbox::load(&t.dir.join("outbox.json"));
        Session::new(
            cfg,
            Cache::new(t.dir.join("cache")),
            &st,
            light,
            Box::new(ops),
            Arc::new(Mutex::new(outbox)),
            t.dir.join("state.json"),
        )
    }

    fn item_page(s: &Session) -> usize {
        match &s.view {
            View::Item { page, .. } => *page,
            v => panic!("not an item: {v:?}"),
        }
    }

    #[test]
    fn works_row_on_the_dashboard_fetches_then_opens() {
        // The reported failure: an uncached Works row tapped on the dashboard fetched the item
        // but `on_net` only opened it from an index or item view, so nothing ever opened.
        let mut t = session("dashworks");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(
            s,
            &[
                ("t1", &["today"]),
                ("w1", &["works"]),
                ("w2", &["works"]),
                ("b1", &["backlog"]),
            ],
        );
        s.queue_tab = QueueId::Works;
        assert_eq!(s.view, View::Dashboard);
        let r = s.on_tap(Some(&Target::ReadingRow("w2".into())), now, wall, no_drain);
        assert_eq!(r.net, [NetCmd::Fetch("w2".into())]);
        assert_eq!(s.pending.as_deref(), Some("w2"));
        cache_item(s, "w2");
        let r = s.on_net(NetDone::Fetched {
            id: "w2".into(),
            ok: true,
        });
        assert_eq!(r.draws.len(), 1);
        assert_eq!(item_id(s), "w2");
        assert!(matches!(
            &s.view,
            View::Item {
                origin: Origin::Dashboard,
                queue: QueueId::Works,
                ..
            }
        ));
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        assert_eq!(s.view, View::Dashboard);
        // A failed fetch leaves the dashboard as it was.
        s.on_tap(Some(&Target::ReadingRow("w1".into())), now, wall, no_drain);
        s.on_net(NetDone::Fetched {
            id: "w1".into(),
            ok: false,
        });
        assert_eq!(s.view, View::Dashboard);
    }

    #[test]
    fn dashboard_row_opens_and_back_returns_to_the_dashboard_for_each_queue() {
        let mut t = session("dashrows");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(
            s,
            &[("t1", &["today"]), ("w1", &["works"]), ("b1", &["backlog"])],
        );
        for id in ["t1", "w1", "b1"] {
            cache_item(s, id);
        }
        for (q, id) in [
            (QueueId::Today, "t1"),
            (QueueId::Works, "w1"),
            (QueueId::Backlog, "b1"),
        ] {
            s.view = View::Dashboard;
            s.queue_tab = q;
            s.on_tap(Some(&Target::ReadingRow(id.into())), now, wall, no_drain);
            assert_eq!(item_id(s), id, "{q:?} row opens");
            assert!(matches!(
                &s.view,
                View::Item { origin: Origin::Dashboard, queue, .. } if *queue == q
            ));
            let r = s.on_tap(Some(&Target::Back), now, wall, no_drain);
            assert_eq!(r.draws, [whole(Wave::Nav, false)]);
            assert_eq!((&s.view, s.queue_tab), (&View::Dashboard, q), "{q:?} back");
        }
    }

    #[test]
    fn overlapping_items_show_in_both_queues_and_navigate_within_each() {
        let mut t = session("overlap");
        let s = &mut t.s;
        let wall = now_secs();
        cache_index_sets(
            s,
            &[
                ("a", &["today", "works"]),
                ("b", &["works"]),
                ("c", &["today"]),
                ("d", &["works", "backlog"]),
            ],
        );
        let idx = s.reading_feed(wall);
        let idx = idx.value().unwrap();
        assert_eq!(ui::queue_count(idx, QueueId::Today), 2);
        assert_eq!(ui::queue_count(idx, QueueId::Works), 3);
        assert_eq!(ui::queue_count(idx, QueueId::Backlog), 1);
        // The index pages and next/prev order both follow the set.
        assert_eq!(s.queue_order(QueueId::Today, None, wall), ["a", "c"]);
        assert_eq!(s.queue_order(QueueId::Works, None, wall), ["a", "b", "d"]);
        assert_eq!(s.queue_order(QueueId::Backlog, None, wall), ["d"]);
        let rows = |s: &Session, q| {
            let mut f = s.index_frame(q, 0, wall);
            f.targets
                .retain(|(_, t)| matches!(t, Target::ReadingRow(_)));
            f.targets.len()
        };
        assert_eq!((rows(s, QueueId::Today), rows(s, QueueId::Works)), (2, 3));
        // "a" opened in Works neighbours "b"; opened in Today it neighbours "c".
        for (q, next) in [(QueueId::Works, "b"), (QueueId::Today, "c")] {
            s.view = View::Item {
                item: Box::new(
                    serde_json::from_value(serde_json::json!({"id":"a","title":"t","blocks":[]}))
                        .unwrap(),
                ),
                page: 0,
                origin: Origin::Dashboard,
                queue: q,
            };
            assert_eq!(s.neighbour(1, wall).as_deref(), Some(next), "{q:?}");
            assert_eq!(s.neighbour(-1, wall), None);
        }
    }

    #[test]
    fn next_prev_from_the_dashboard_keeps_the_origin() {
        let mut t = session("dashnext");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(s, &[("a", &["works"]), ("b", &["works"])]);
        cache_item(s, "a");
        cache_item(s, "b");
        s.queue_tab = QueueId::Works;
        s.on_tap(Some(&Target::ReadingRow("a".into())), now, wall, no_drain);
        s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(item_id(s), "b");
        assert!(matches!(
            &s.view,
            View::Item {
                origin: Origin::Dashboard,
                ..
            }
        ));
        // Settings from the item and Back returns to it, origin intact.
        let before = s.view.clone();
        s.on_tap(Some(&Target::Settings), now, wall, no_drain);
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        assert_eq!(s.view, before);
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        assert_eq!(s.view, View::Dashboard);
    }

    #[test]
    fn item_page_is_remembered_across_back_and_a_relaunch() {
        let mut t = session("pagemem");
        let (now, wall) = (Instant::now(), now_secs());
        {
            let s = &mut t.s;
            cache_long_item(s, "long", 60);
            cache_item(s, "other");
            open(s, "long");
            s.render(wall);
            assert!(s.pages() > 3, "multi-page fixture");
            assert_eq!(item_page(s), 0, "no memory yet: page 0");
            s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(3);
            // Back records the page; a reopen in the same session restores it.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            open(s, "long");
            assert_eq!(item_page(s), 3);
            // Turning pages inside the item writes nothing: the file still has page 3.
            s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(5);
            let on_disk = State::load(&t.dir.join("state.json")).0;
            assert_eq!(on_disk.pages.last().map(|m| m.page), Some(3));
            // Leaving through Settings records the new page.
            s.on_tap(Some(&Target::Settings), now, wall, no_drain);
            assert_eq!(
                State::load(&t.dir.join("state.json"))
                    .0
                    .pages
                    .last()
                    .map(|m| m.page),
                Some(5)
            );
            // Session exit with the item open records its page too.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(4);
            s.on_exit();
        }
        let mut s2 = relaunch(&t);
        open(&mut s2, "long");
        assert_eq!(item_page(&s2), 4, "restored after a relaunch");
        assert_eq!(s2.prefs.pages.len(), 1, "one entry per item");
        // A different item has no memory.
        open(&mut s2, "other");
        assert_eq!(item_page(&s2), 0);
    }

    #[test]
    fn next_and_rotation_record_the_page_left() {
        let mut t = session("pageleave");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(s, &[("a", &["works"]), ("b", &["works"])]);
        cache_long_item(s, "a", 60);
        cache_item(s, "b");
        s.queue_tab = QueueId::Works;
        s.on_tap(Some(&Target::ReadingRow("a".into())), now, wall, no_drain);
        s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(2);
        s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(item_id(s), "b");
        assert_eq!(
            s.prefs.recall_page("a", Orientation::Portrait, 1),
            Some(2),
            "next recorded the page left"
        );
        // Rotation records the page under the orientation that paginated it.
        s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
        assert_eq!((item_id(s), item_page(s)), ("a", 2));
        s.view = std::mem::replace(&mut s.view, View::Dashboard).with_page(4);
        s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
        assert_eq!(s.orientation, Orientation::Landscape);
        assert_eq!(item_page(s), 0);
        assert_eq!(s.prefs.recall_page("a", Orientation::Portrait, 1), Some(4));
        assert_eq!(s.prefs.recall_page("a", Orientation::Landscape, 1), None);
    }

    #[test]
    fn remembered_page_clamps_when_the_item_got_shorter() {
        let mut t = session("pageclamp");
        let s = &mut t.s;
        cache_long_item(s, "short", 60);
        s.prefs.remember_page(config::PageMemo {
            id: "short".into(),
            page: 500,
            orientation: Orientation::Portrait,
            preset: s.prefs.reader_preset(),
        });
        open(s, "short");
        assert_eq!(item_page(s), 500, "stored as remembered; clamped at render");
        s.render(now_secs());
        let last = s.pages() - 1;
        assert!(last > 0 && last < 500);
        assert_eq!(item_page(s), last, "clamped to the last page");
    }

    #[test]
    fn no_page_restore_after_an_orientation_or_preset_change() {
        let mut t = session("pagemismatch");
        let s = &mut t.s;
        cache_long_item(s, "long", 60);
        let memo = |o, preset| config::PageMemo {
            id: "long".into(),
            page: 3,
            orientation: o,
            preset,
        };
        // Left in landscape; reopened in portrait.
        s.prefs.remember_page(memo(Orientation::Landscape, 1));
        open(s, "long");
        assert_eq!(item_page(s), 0, "orientation differs");
        // Left under another preset.
        s.prefs.remember_page(memo(Orientation::Portrait, 2));
        open(s, "long");
        assert_eq!(item_page(s), 0, "preset differs");
        // Same orientation and preset restores.
        s.prefs.remember_page(memo(Orientation::Portrait, 1));
        open(s, "long");
        assert_eq!(item_page(s), 3);
        // A preset change in Settings stops the restore on the next open.
        s.view = View::Dashboard;
        s.prefs.reader_size = Some(2);
        open(s, "long");
        assert_eq!(item_page(s), 0);
    }

    #[test]
    fn reader_preset_change_rebuilds_the_layout() {
        let mut t = session("preset");
        let s = &mut t.s;
        let now = Instant::now();
        cache_item(s, "a");
        let item = s.open_cached("a").unwrap();
        s.open_item(item);
        s.render(0);
        assert_eq!(s.layout.as_ref().unwrap().preset(), 1);
        // Through Settings and back: the preset changed, so the layout is rebuilt for it.
        s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        s.on_tap(Some(&Target::SetReaderSize(2)), now, 0, no_drain);
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert!(matches!(s.view, View::Item { .. }));
        s.render(0);
        assert_eq!(s.layout.as_ref().unwrap().preset(), 2);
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
