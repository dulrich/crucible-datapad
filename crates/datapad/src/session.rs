//! The session state and its event handlers. Every handler mutates the session and returns a
//! [`Req`]: the network commands to issue and the draws to make, in order. Only the applier in
//! `event_loop.rs` touches the display or the network worker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use feeds::cache::{now_secs, Cache};
use feeds::models::{item_key, Book};
use screen::{Orientation, Rect};
use ui::{
    Astro, AwayContent, BarNav, CardId, Daily, DashboardInput, DeviceStatus, Feed, Fonts, Forecast,
    Frame, IndexMarks, ItemLayout, QueueId, RateLimits, ReadingIndex, ReadingItem, Setting,
    SettingsInput, Target, REFRESH_CHOICES_MIN,
};

use crate::away;
use crate::books::{self, BookStore};
use crate::clock;
use crate::coalesce;
use crate::config::{AwayMode, Config, UsbMode};
use crate::event_loop::After;
use crate::light::Light;
use crate::logf;
use crate::net::{self, NetDone, Outbox};
pub use crate::sched::Wave;
use crate::sched::{RedrawPolicy, Scheduler, Tick};
use crate::state::{self, BookAnchor, NoteAnchor, Prefs, State};
use crate::store::{
    classify, evict_images, item_needs_fetch, load_images, K_ASTRO, K_DAILY, K_RATE, K_READING,
    K_WEATHER,
};
use crate::sysops::{SystemOps, POWERD};
use crate::view::{self, is_stale, BookTurn, Origin, View};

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
    /// A user open of an exporter book (stage + swap of its current rev, or the first fetch).
    BookOpen(String),
    /// Fetch the images of `section` (and one ahead) of the complete rev `rev`.
    BookImages {
        id: String,
        rev: String,
        section: u32,
    },
}

/// Where the next layout of the open item or book lands: a text anchor, or a legacy page memo's
/// page (converted to an anchor once the layout exists).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
    Anchor { section: u32, block: u32, char: u32 },
    Page(usize),
}

/// Raw PGM bytes of images, keyed by wire `src`.
type Images = HashMap<String, Vec<u8>>;

/// What a tap redraws: the wave, and whether it turned a page (`None` = no redraw).
type Redraw = Option<(Wave, bool)>;

/// A section laid out for one orientation and preset.
struct SecLayout {
    section: u32,
    layout: ItemLayout,
}

/// The open book: its manifest and rev, and the image jobs already queued this open.
struct BookSrc {
    book: Book,
    rev: String,
    /// `(section, near_end)` image jobs already queued this open.
    queued: HashSet<(u32, bool)>,
}

/// The open item or book (any of its views): a note is a one-section book (section 0, laid out
/// from the item its view carries). One layout cache keyed on (section, orientation, preset),
/// one image map; the network policy for images stays per kind (a note loads its images at open,
/// a book per section with the fetch hints of [`Session::book_hints`]).
struct Reading {
    /// `None` = a note.
    book: Option<BookSrc>,
    /// The laid-out section ([`Reading::fresh`] is the one freshness test).
    sec: Option<SecLayout>,
    /// Raw PGMs of section `images_for`, keyed by wire `src`.
    images: HashMap<String, Vec<u8>>,
    images_for: Option<u32>,
}

impl Reading {
    /// A note with its images (loaded when it was opened).
    fn note(images: HashMap<String, Vec<u8>>) -> Reading {
        Reading {
            book: None,
            sec: None,
            images,
            images_for: Some(0),
        }
    }

    /// The layout of `section`, if one exists for this orientation and (clamped) preset.
    fn fresh(&self, section: u32, o: Orientation, preset: u8) -> Option<&ItemLayout> {
        let preset = preset.min(ui::READER_SIZES.len() as u8 - 1);
        self.sec
            .as_ref()
            .filter(|s| {
                s.section == section && s.layout.orientation() == o && s.layout.preset() == preset
            })
            .map(|s| &s.layout)
    }

    /// Percent read when `page` of section `section`'s `layout` opens: a note's progress, a
    /// book's book-wide share of characters.
    fn percent(&self, section: u32, layout: &ItemLayout, page: usize) -> u8 {
        let Some(b) = &self.book else {
            return frac_percent(layout.progress(page));
        };
        let before: u64 = b
            .book
            .sections
            .iter()
            .take(section as usize)
            .map(|i| u64::from(i.chars))
            .sum();
        percent(before + u64::from(layout.chars_before(page)), b.book.chars)
    }
}

/// Whole percent of `done` over `total`, rounded and clamped to 0..=100 (0 when `total` is 0).
pub(crate) fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    ((done.min(total) * 100 + total / 2) / total) as u8
}

fn frac_percent(f: f32) -> u8 {
    (f * 100.0).round().clamp(0.0, 100.0) as u8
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
    /// The exit intent a tap set: the USB button (button mode, host online: the event loop hands back
    /// and `run` relaunches) or a Bookshelf book (the event loop ends the session, `run` opens it).
    pub after: After,
    /// The Bookshelf rows: the `cc.db` list, or (with a cached book index) its join with the index.
    pub books: Vec<ui::BookEntry>,
    /// The raw `cc.db` list, read at session start and when the Bookshelf opens.
    cc_books: Vec<ui::BookEntry>,
    /// The device book store (tests point it at a temp root).
    pub store: BookStore,
    /// The open item or book (any of its reading, contents, footnote or Settings views).
    read: Option<Reading>,
    /// Where the next layout of the open item or book lands (see [`Resume`]).
    resume: Option<Resume>,
    /// An uncached book open waiting on its `BookOpen` job.
    pub pending_book: Option<String>,
    /// Wall time of the last open-section image re-read (throttle).
    last_img_check: u64,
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
    /// The Settings overrides and reading positions as loaded and changed (orientation, light
    /// and the away fields are the session's own fields above; `persist` joins the two).
    pub prefs: Prefs,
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
            sched: Scheduler::new(state.prefs.refresh_secs(&cfg)),
            policy: RedrawPolicy::new(cfg.waveforms, cfg.full_refresh_every),
            cfg,
            view: View::Dashboard,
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
            after: After::None,
            books: Vec::new(),
            cc_books: Vec::new(),
            store: BookStore::new(books::BOOKS_DIR),
            read: None,
            resume: None,
            pending_book: None,
            last_img_check: 0,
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
            prefs: state.prefs.clone(),
        };
        s.load_books();
        s
    }

    /// (Re)read the Bookshelf list; a failure empties the `cc.db` list, sets the note (when no
    /// index-only rows remain) and logs once.
    pub fn load_books(&mut self) {
        match crate::bookshelf::load(self.ops.as_mut()) {
            Ok(b) => {
                logf!("bookshelf: {} books", b.len());
                self.cc_books = b;
                self.rejoin();
                self.books_note = None;
            }
            Err(e) => {
                if !self.books_err_logged {
                    logf!("bookshelf: list unavailable: {e}");
                    self.books_err_logged = true;
                }
                self.cc_books.clear();
                self.rejoin();
                self.books_note = self
                    .books
                    .is_empty()
                    .then(|| "Bookshelf unavailable".into());
            }
        }
    }

    /// Rebuild the Bookshelf rows: the `cc.db` list as is without a cached index, else its join
    /// with the index (a row's percent is the stored book progress for the index's rev, else the
    /// stock one).
    pub fn rejoin(&mut self) {
        let Some(idx) = self.store.load_index() else {
            self.books = self.cc_books.clone();
            return;
        };
        let reads: HashMap<String, u64> = self
            .prefs
            .book_reads
            .iter()
            .map(|r| (r.id.clone(), r.at))
            .collect();
        let revs: HashMap<&str, &str> = idx
            .books
            .iter()
            .map(|e| (e.id.as_str(), e.rev.as_str()))
            .collect();
        self.books = books::join(&self.cc_books, &idx, &reads)
            .into_iter()
            .map(|r| {
                let stored = r.book.as_deref().and_then(|id| {
                    let a = self.prefs.book_anchor(id, revs.get(id)?)?;
                    Some(a.percent)
                });
                ui::BookEntry {
                    title: r.title,
                    author: r.author,
                    path: r.path.unwrap_or_default(),
                    last_access: r.last_access,
                    percent: stored.or(r.percent),
                    book: r.book,
                }
            })
            .collect();
    }

    /// Stored note progress (item id -> percent) for the index rows and the dashboard.
    fn note_progress(&self) -> HashMap<String, u8> {
        self.prefs
            .note_anchors
            .iter()
            .map(|a| (a.id.clone(), a.percent))
            .collect()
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
    fn item_nav(&self, queue: QueueId, id: &str, now: u64, progress: Option<u8>) -> BarNav {
        let order = self.queue_order(queue, Some(id), now);
        match order.iter().position(|x| x == id) {
            Some(i) => BarNav {
                prev: i > 0,
                next: i + 1 < order.len(),
                position: Some((i + 1, order.len())),
                progress,
            },
            None => BarNav {
                progress,
                ..BarNav::default()
            },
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
            &IndexMarks {
                read: self.read_set(),
                pending: self.pending.clone(),
                progress: self.note_progress(),
            },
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
        let usb = self.prefs.usb_mode(&self.cfg);
        SettingsInput {
            away_mode: self.effective_mode().index(),
            light: self.light.selected(),
            orientation: u8::from(self.orientation == Orientation::Landscape),
            reader_size: self.prefs.reader_preset(),
            density: self.prefs.density_preset(),
            refresh: refresh as u8,
            suspend: self.suspend_enabled(),
            usb_mode: u8::from(usb == UsbMode::Handback),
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
            progress: self.note_progress(),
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
        // A note's layout lives only while its item view is shown (its images stay).
        if !matches!(self.view, View::Item { .. }) {
            if let Some(r) = self.read.as_mut().filter(|r| r.book.is_none()) {
                r.sec = None;
            }
        }
        let frame = match &self.view {
            View::Dashboard => {
                ui::dashboard(&self.fonts, &self.dashboard_input(now), self.orientation)
            }
            View::Index { queue, page } => self.index_frame(*queue, *page, now),
            View::Settings { .. } => {
                ui::settings(&self.fonts, &self.settings_input(), self.orientation)
            }
            View::Toc { page, .. } => {
                let toc = self.open_book_src().map_or(&[][..], |b| &b.book.toc[..]);
                ui::toc_index(&self.fonts, toc, *page, self.orientation)
            }
            View::Note { id, page, .. } => {
                let note = self
                    .open_book_src()
                    .and_then(|b| b.book.notes.iter().find(|n| n.id == *id))
                    .cloned()
                    .unwrap_or_default();
                ui::note_page(
                    &self.fonts,
                    &note,
                    *page,
                    self.orientation,
                    self.prefs.reader_preset(),
                    &|_| None,
                )
            }
            View::Item { .. } | View::Book { .. } => {
                match self.settle().and_then(|_| self.reading_frame(now)) {
                    Some(f) => f,
                    None => {
                        logf!("book: section unreadable; back to the Bookshelf");
                        self.close_book();
                        self.view = View::Index {
                            queue: QueueId::Bookshelf,
                            page: 0,
                        };
                        return self.render(now);
                    }
                }
            }
        };
        // The page is clamped here, where the page count is known: a remembered page opens
        // unclamped (`open_item`) and lands on the last page when the item got shorter.
        self.view.clamp_page(frame.pages);
        self.frame = Some(frame);
    }

    /// The open book's manifest and rev, if a book is open.
    fn open_book_src(&self) -> Option<&BookSrc> {
        self.read.as_ref().and_then(|r| r.book.as_ref())
    }

    /// The frame of the open item or book view, its section laid out by [`Session::settle`].
    fn reading_frame(&self, now: u64) -> Option<Frame> {
        let r = self.read.as_ref()?;
        match (&self.view, &r.book) {
            (
                View::Item {
                    item, page, queue, ..
                },
                None,
            ) => {
                let l = r.fresh(0, self.orientation, self.prefs.reader_preset())?;
                let marked = net::lock(&self.outbox).marked(&item.id);
                let progress = Some(r.percent(0, l, *page));
                let nav = self.item_nav(*queue, &item.id, now, progress);
                Some(l.page_frame(&self.fonts, *page, marked, &nav))
            }
            (View::Book { section, page, .. }, Some(b)) => {
                let l = r.fresh(*section, self.orientation, self.prefs.reader_preset())?;
                let n = b.book.sections.len();
                let nav = BarNav {
                    prev: *section > 0,
                    next: (*section as usize) + 1 < n,
                    position: Some((*section as usize + 1, n)),
                    progress: Some(r.percent(*section, l, *page)),
                };
                Some(l.book_frame(&self.fonts, *page, &nav))
            }
            _ => None,
        }
    }

    /// Lay out the open item's or book's section on screen (reusing a fresh layout), apply a
    /// pending resume to the view's page (a legacy page memo is converted to an anchor and saved
    /// at once) and clamp it. The page count; `None` when the section cannot be read.
    fn settle(&mut self) -> Option<usize> {
        let (section, mut page) = match &self.view {
            View::Item { page, .. } => (0, *page),
            View::Book { section, page, .. } => (*section, *page),
            _ => return None,
        };
        // An item view always reads as a note (one is made if the view was set directly).
        if matches!(self.view, View::Item { .. })
            && !self.read.as_ref().is_some_and(|r| r.book.is_none())
        {
            self.read = Some(Reading::note(HashMap::new()));
        }
        let preset = self.prefs.reader_preset();
        let r = self.read.as_mut()?;
        if r.fresh(section, self.orientation, preset).is_none() {
            let layout = match (&self.view, &r.book) {
                (View::Item { item, .. }, None) => {
                    let images = &r.images;
                    let look = |src: &str| {
                        let (w, h, data) = ui::parse_pgm(images.get(src)?)?;
                        Some(ui::Gray { w, h, data })
                    };
                    ItemLayout::new(&self.fonts, item, self.orientation, preset, &look)
                }
                (View::Book { .. }, Some(b)) => {
                    let sec = self.store.load_section(&b.book.id, &b.rev, section)?;
                    if r.images_for != Some(section) {
                        r.images = self.store.load_section_images(&b.book.id, &b.rev, section);
                        r.images_for = Some(section);
                    }
                    let images = &r.images;
                    let look = |src: &str| {
                        let (w, h, data) = ui::parse_pgm(images.get(src)?)?;
                        Some(ui::Gray { w, h, data })
                    };
                    ItemLayout::from_blocks(
                        &self.fonts,
                        &b.book.title,
                        None,
                        &sec.blocks,
                        self.orientation,
                        preset,
                        &look,
                    )
                }
                _ => return None,
            };
            r.sec = Some(SecLayout { section, layout });
        }
        let layout = &r.sec.as_ref()?.layout;
        let mut convert = false;
        match self.resume {
            Some(Resume::Anchor {
                section: s,
                block,
                char,
            }) if s == section => {
                page = layout.page_of(block, char);
                self.resume = None;
            }
            Some(Resume::Page(p)) => {
                page = p;
                self.resume = None;
                convert = true;
            }
            _ => {}
        }
        let count = layout.page_count();
        self.view.set_page(page.min(count - 1));
        if convert {
            self.record_position();
            self.persist();
        }
        Some(count)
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
    /// are placeholders. The item and its images; `None` = not cached.
    fn open_cached(&self, id: &str) -> Option<(ReadingItem, Images)> {
        let item = match self.cache.read::<ReadingItem>(&item_key(id)) {
            Ok(Some(c)) => c.value,
            Ok(None) => return None,
            Err(e) => {
                logf!("item {id}: cache: {e}");
                return None;
            }
        };
        // Images are keyed to the id that was opened, never to an id the payload claims.
        let images = if item.id == id {
            load_images(self.cache.dir(), &item)
        } else {
            logf!("item {id}: payload id {:?} differs; no images", item.id);
            HashMap::new()
        };
        Some((item, images))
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

    /// The reading position of the item or book under any sub-view, from its live layout:
    /// `(section, block, char, percent)`; `None` when no layout for the current orientation and
    /// preset exists.
    fn position(&self) -> Option<(u32, u32, u32, u8)> {
        let r = self.read.as_ref()?;
        let (section, page) = match (self.view.base(), &r.book) {
            (View::Item { page, .. }, None) => (0, *page),
            (View::Book { section, page, .. }, Some(_)) => (*section, *page),
            _ => return None,
        };
        let l = r.fresh(section, self.orientation, self.prefs.reader_preset())?;
        let (b, c) = l.anchor_of(page);
        Some((section, b, c, r.percent(section, l, page)))
    }

    /// Store the reading position of the open item or book in the anchors (no save).
    fn record_position(&mut self) {
        let Some((section, block, char, percent)) = self.position() else {
            return;
        };
        match self.view.base() {
            View::Item { item, .. } => self.prefs.remember_note(NoteAnchor {
                id: item.id.clone(),
                block,
                char,
                percent,
            }),
            View::Book { id, rev, .. } => self.prefs.remember_book(BookAnchor {
                id: id.clone(),
                rev: rev.clone(),
                section,
                block,
                char,
                percent,
            }),
            _ => {}
        }
    }

    /// The next layout of the open item or book lands on the position now on screen.
    fn hold(&mut self) {
        if let Some((section, block, char, _)) = self.position() {
            self.resume = Some(Resume::Anchor {
                section,
                block,
                char,
            });
        }
    }

    fn drop_layouts(&mut self) {
        if let Some(r) = &mut self.read {
            r.sec = None;
        }
    }

    /// The open item or book is being left (Back, next/prev, Settings, rotation): store its
    /// anchor and persist once. Page turns inside it never come here.
    fn leave_reading(&mut self) {
        if matches!(self.view.base(), View::Item { .. } | View::Book { .. }) {
            self.record_position();
            self.persist();
        }
    }

    /// The session is ending: persist the open item's or book's anchor with the rest of the state
    /// and unpin the book.
    pub fn on_exit(&mut self) {
        self.leave_reading();
        self.close_book();
    }

    /// Drop the open book's context and unpin it from the store (an open note is kept).
    fn close_book(&mut self) {
        if self.read.as_ref().is_some_and(|r| r.book.is_some()) {
            self.read = None;
            books::set_in_use(None);
        }
        self.resume = None;
    }

    fn persist(&self) {
        let st = State {
            orientation: self.orientation,
            light: self.light.selected(),
            away_next: self.away_next,
            away_mode: self.away_mode,
            prefs: self.prefs.clone(),
        };
        // State::save itself is silent once storage was handed back to USB.
        match st.save(Path::new(&self.state_path)) {
            Ok(()) => logf!(
                "state saved: {} book anchors, {} note anchors, {} legacy page memos",
                st.prefs.book_anchors.len(),
                st.prefs.note_anchors.len(),
                st.prefs.pages.len()
            ),
            Err(e) => logf!("state save: {e}"),
        }
    }

    /// Open a cached item from the current index page or the dashboard, or from the open item
    /// (next/prev keeps its queue and origin). The page is the remembered one when it was left
    /// under this orientation and reader preset, else 0; `render` clamps it to the page count.
    fn open_item(&mut self, item: ReadingItem, images: Images) {
        let (queue, origin) = match &self.view {
            View::Index { queue, page } => (*queue, Origin::Index(*page)),
            View::Item { queue, origin, .. } => (*queue, *origin),
            _ => (self.queue_tab, Origin::Dashboard),
        };
        // Next/prev leaves the open item (a book cannot be open under an item view).
        self.leave_reading();
        self.close_book();
        // The anchor wins; a legacy page memo is consumed on its item's first open (kept as the
        // page only under the same orientation and preset, else dropped).
        self.resume = None;
        let memo = self.prefs.take_page_memo(&item.id);
        if let Some(a) = self.prefs.note_anchor(&item.id) {
            self.resume = Some(Resume::Anchor {
                section: 0,
                block: a.block,
                char: a.char,
            });
        } else if let Some(m) = memo {
            if m.orientation == self.orientation && m.preset == self.prefs.reader_preset() {
                self.resume = Some(Resume::Page(m.page));
            }
        }
        self.read = Some(Reading::note(images));
        self.view = View::Item {
            item: Box::new(item),
            page: 0,
            origin,
            queue,
        };
        self.policy.view_changed();
    }

    /// Open `id` as a tapped index row does: from the cache (refreshing a stale copy in the
    /// background), else an item fetch with the row pending. The wave to redraw with.
    fn open_row(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        let stale = item_needs_fetch(&self.cache, id);
        if let Some((item, images)) = self.open_cached(id) {
            if stale {
                // Shown as cached now; refreshed in the background (no hot swap).
                req.net.push(NetCmd::Prefetch(vec![id.to_string()]));
            }
            self.open_item(item, images);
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
        // The position the item or book was left at, under the orientation that paginated it.
        self.record_position();
        self.hold();
        self.drop_layouts();
        self.orientation = self.orientation.toggled();
        self.view.first_page();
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
                    if let (
                        Some((item, images)),
                        View::Dashboard | View::Index { .. } | View::Item { .. },
                    ) = (item, &self.view)
                    {
                        self.open_item(item, images);
                    }
                    if !away {
                        req.draws.push(whole);
                    }
                } else if !ok {
                    logf!("item {id}: fetch failed");
                }
            }
            NetDone::BookOpened { id, ok } => {
                logf!("book {id}: open job done ok={ok}");
                if self.pending_book.as_deref() == Some(id.as_str()) {
                    self.pending_book = None;
                    let loaded = if ok { self.store.load_book(&id) } else { None };
                    match loaded {
                        Some((book, rev))
                            if matches!(self.view, View::Dashboard | View::Index { .. }) =>
                        {
                            if self.start_book(book, rev) {
                                self.book_hints(&mut req);
                                if !away {
                                    req.draws.push(whole);
                                }
                            }
                        }
                        Some(_) => {}
                        None => logf!("book {id}: open failed; staying on the Bookshelf"),
                    }
                } else if !away && self.refresh_images() {
                    req.draws.push(whole);
                }
            }
            NetDone::BookIndex => {
                self.rejoin();
                let shelf = matches!(
                    self.view,
                    View::Dashboard
                        | View::Index {
                            queue: QueueId::Bookshelf,
                            ..
                        }
                );
                if !away && shelf {
                    req.draws.push(whole);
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
    /// The targets every view treats alike go first ([`Session::tap_any`]); the rest dispatch on
    /// the view, then the target.
    pub fn on_tap(
        &mut self,
        target: Option<&Target>,
        t_down: Instant,
        now: u64,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Req {
        let mut req = Req::default();
        // Any tap abandons a pending uncached open (a row tap below may set a new one).
        let abandoned = self.pending.take();
        self.pending_book = None;
        let mut draw = match target {
            Some(t) => match self.tap_any(t, now, &mut req) {
                Some(d) => d,
                None => match &self.view {
                    View::Dashboard => self.tap_dashboard(t, t_down, now, &mut req, drain),
                    View::Item { .. } => self.tap_item(t, t_down, now, &mut req, drain),
                    View::Book { .. } => self.tap_book(t, t_down, drain),
                    View::Toc { .. } => self.tap_toc(t, t_down, now, &mut req, drain),
                    View::Note { .. } => self.tap_note(t, t_down, now, &mut req, drain),
                    View::Index { .. } | View::Settings { .. } => {
                        self.tap_paged(t, t_down, now, &mut req, drain)
                    }
                },
            },
            None => None,
        };
        if draw.is_none() && abandoned.is_some() && self.pending.is_none() {
            draw = Some((Wave::Nav, false)); // clear the abandoned row's busy state
        }
        if matches!(self.view, View::Book { .. }) {
            self.book_hints(&mut req);
        }
        if let Some((wave, turned)) = draw {
            req.draws.push(Draw::Whole {
                wave,
                turned,
                prefetch_index: true,
            });
        }
        req
    }

    /// The targets that mean the same in whatever view they are tapped (controls, rows, the exit
    /// intents): `None` = a per-view target. A control whose value is refused draws nothing.
    fn tap_any(&mut self, t: &Target, now: u64, req: &mut Req) -> Option<Redraw> {
        let nav = |w: Option<Wave>| w.map(|w| (w, false));
        Some(match t {
            Target::Card(c) if !self.card_needs_refresh(c, now) => None,
            Target::Card(_) | Target::Refresh => {
                self.start_refresh(req);
                self.sched.refreshed(now);
                None
            }
            Target::Light(i) if *i <= 2 => {
                self.light.select(self.ops.as_mut(), *i);
                self.persist();
                Some((Wave::Nav, false))
            }
            Target::AwayMode(i) if AwayMode::from_index(*i).is_some() => {
                self.away_mode = AwayMode::from_index(*i);
                logf!(
                    "away mode: {:?} (segment {})",
                    self.effective_mode(),
                    self.effective_mode().index()
                );
                self.persist();
                Some((Wave::Nav, false))
            }
            Target::Light(_) | Target::AwayMode(_) => None,
            Target::Rotate => Some((self.rotate(), false)),
            Target::Set(s) => nav(self.apply(*s)),
            Target::ReadingRow(id) => nav(self.open_row(id, req)),
            Target::OpenBook(id) => nav(self.open_book(id, req)),
            Target::Book(path) => {
                // The event loop ends the session; `run` opens the book after the restore.
                logf!("bookshelf: open requested {path}");
                self.after = After::OpenBook(path.clone());
                None
            }
            Target::Usb => {
                if crate::usb::button_acts(self.cfg.usb, crate::usb::link()) {
                    self.after = After::UsbRelaunch;
                } else {
                    logf!(
                        "usb button: ignored (mode {:?}, link {:?})",
                        self.cfg.usb,
                        crate::usb::link()
                    );
                }
                None
            }
            _ => return None,
        })
    }

    /// A Settings control: validate its index (one no control produces changes nothing and draws
    /// nothing), set, persist, and the wave to redraw with. Orientation rotates.
    fn apply(&mut self, s: Setting) -> Option<Wave> {
        match s {
            Setting::Orientation(i) => {
                // The orientation in force is no change.
                let to = i <= 1 && (i == 1) != (self.orientation == Orientation::Landscape);
                return to.then(|| self.rotate());
            }
            Setting::ReaderSize(i) if usize::from(i) < ui::READER_SIZES.len() => {
                self.hold();
                self.prefs.reader_size = Some(i);
                self.drop_layouts();
            }
            Setting::Density(i) if usize::from(i) < ui::DENSITIES.len() => {
                self.prefs.density = Some(i);
            }
            Setting::Refresh(i) if usize::from(i) < REFRESH_CHOICES_MIN.len() => {
                self.prefs.refresh_min = Some(REFRESH_CHOICES_MIN[usize::from(i)]);
                self.sched.set_refresh_secs(self.refresh_secs());
            }
            Setting::Suspend(on) => self.prefs.suspend = Some(on),
            Setting::BurnStyle(i) if ui::BurnStyle::from_index(i).is_some() => {
                self.prefs.burn_style = Some(i);
            }
            // Persisted only: the running session keeps the mode it launched with.
            Setting::UsbMode(i) if i <= 1 => {
                self.prefs.usb_mode = Some(if i == 1 {
                    UsbMode::Handback
                } else {
                    UsbMode::Button
                });
            }
            _ => return None,
        }
        self.persist();
        Some(Wave::Nav)
    }

    /// The dashboard: a queue tab selects it, the selected one opens its list.
    fn tap_dashboard(
        &mut self,
        t: &Target,
        t_down: Instant,
        now: u64,
        req: &mut Req,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        let Target::Queue(q) = t else {
            return self.tap_paged(t, t_down, now, req, drain);
        };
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
        Some((Wave::Nav, false))
    }

    /// An open item: its read mark and Back (to the page of the queue's index that holds it).
    fn tap_item(
        &mut self,
        t: &Target,
        t_down: Instant,
        now: u64,
        req: &mut Req,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        let View::Item {
            item,
            origin,
            queue,
            ..
        } = &self.view
        else {
            return None;
        };
        match t {
            Target::MarkRead => {
                let mut o = net::lock(&self.outbox);
                let m = o.toggle(&item.id);
                if let Err(e) = o.save() {
                    logf!("outbox save: {e}");
                }
                drop(o);
                logf!("mark-read {}: {m}", item.id);
                req.net.push(NetCmd::OutboxChanged);
            }
            Target::Back => {
                // The item last shown may sit on another index page than the one it was
                // opened from (next/prev), so find its page in the queue's current index.
                let (id, origin, queue) = (item.id.clone(), *origin, *queue);
                self.leave_reading();
                self.view = match origin {
                    Origin::Dashboard => View::Dashboard,
                    Origin::Index(from) => View::Index {
                        queue,
                        page: self.index_page_of(queue, &id, from, now),
                    },
                };
                self.policy.view_changed();
            }
            _ => return self.tap_paged(t, t_down, now, req, drain),
        }
        Some((Wave::Nav, false))
    }

    /// An open book: section steps, contents, a note reference, Back (closing it) and page turns
    /// across sections.
    fn tap_book(
        &mut self,
        t: &Target,
        t_down: Instant,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        let View::Book { section, .. } = &self.view else {
            return None;
        };
        let section = *section;
        match t {
            Target::PrevItem | Target::NextItem => {
                let n = self
                    .open_book_src()
                    .map_or(0, |b| b.book.sections.len() as u32);
                let to = if *t == Target::PrevItem {
                    section.checked_sub(1)
                } else {
                    (section + 1 < n).then_some(section + 1)
                };
                match to {
                    Some(sec) if self.set_section(sec, None, 0) => self.policy.view_changed(),
                    _ => {
                        logf!("book nav: no such section");
                        return None;
                    }
                }
            }
            Target::Toc => {
                self.view = View::Toc {
                    page: 0,
                    from: Box::new(self.view.clone()),
                };
                self.policy.view_changed();
            }
            Target::Note(id) => return self.open_note(id),
            Target::Back => {
                self.leave_reading();
                let v = self.view.navigate(&Target::Back, 1)?;
                self.close_book();
                self.rejoin();
                self.view = v;
                self.policy.view_changed();
            }
            _ => {
                return match coalesce::turn_of(t) {
                    Some(_) if is_stale(self.turn_quiet, t_down) => {
                        logf!("page turn: dropped (touched during redraw)");
                        None
                    }
                    Some(first) => self.book_turn(first, drain).map(|w| (w, true)),
                    None => self.tap_navigate(t),
                };
            }
        }
        Some((Wave::Nav, false))
    }

    /// The book's contents: an entry jumps to its anchor.
    fn tap_toc(
        &mut self,
        t: &Target,
        t_down: Instant,
        now: u64,
        req: &mut Req,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        let Target::TocEntry(n) = t else {
            return self.tap_paged(t, t_down, now, req, drain);
        };
        let jump = match (self.open_book_src(), self.view.base()) {
            (
                Some(bk),
                View::Book {
                    id, rev, origin, ..
                },
            ) => bk.book.toc.get(*n as usize).map(|e| {
                let last = bk.book.sections.len().max(1) as u32 - 1;
                let a = e.anchor;
                let section = a.section.min(last);
                let v = View::Book {
                    id: id.clone(),
                    rev: rev.clone(),
                    section,
                    page: 0,
                    origin: *origin,
                };
                (v, section, a.block, a.char)
            }),
            _ => None,
        };
        let Some((v, section, block, char)) = jump else {
            logf!("toc: no entry {n}");
            return None;
        };
        self.view = v;
        self.resume = Some(Resume::Anchor {
            section,
            block,
            char,
        });
        self.policy.view_changed();
        Some((Wave::Nav, false))
    }

    /// A footnote: a note reference inside it follows that note.
    fn tap_note(
        &mut self,
        t: &Target,
        t_down: Instant,
        now: u64,
        req: &mut Req,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        match t {
            Target::Note(id) => self.open_note(id),
            _ => self.tap_paged(t, t_down, now, req, drain),
        }
    }

    /// Open footnote `id` of the open book over the current view (Back returns to it).
    fn open_note(&mut self, id: &str) -> Redraw {
        if !self
            .open_book_src()
            .is_some_and(|b| b.book.notes.iter().any(|x| x.id == id))
        {
            logf!("note {id}: not in the book");
            return None;
        }
        self.view = View::Note {
            id: id.to_string(),
            page: 0,
            from: Box::new(self.view.clone()),
        };
        self.policy.view_changed();
        Some((Wave::Nav, false))
    }

    /// What every view but a book does with the rest: next/prev item (the queue's neighbour),
    /// then page turns (the queued ones folded in, then one render) and navigation.
    fn tap_paged(
        &mut self,
        t: &Target,
        t_down: Instant,
        now: u64,
        req: &mut Req,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Redraw {
        if let Target::PrevItem | Target::NextItem = t {
            let step = if *t == Target::PrevItem { -1 } else { 1 };
            return match self.neighbour(step, now) {
                Some(id) => self.open_row(&id, req).map(|w| (w, false)),
                None => {
                    logf!("item nav: no neighbour");
                    None
                }
            };
        }
        match coalesce::turn_of(t) {
            Some(_) if is_stale(self.turn_quiet, t_down) => {
                logf!("page turn: dropped (touched during redraw)");
                None
            }
            Some(first) if self.view.turned_page(t, self.pages()).is_some() => {
                let p0 = self.view.page();
                let (delta, n) = drain(self, first);
                let p = coalesce::final_page(p0, delta, self.pages());
                if n > 1 {
                    logf!("page turn: coalesced {n} -> page {p}");
                }
                if p == p0 {
                    return None;
                }
                self.view.set_page(p);
                // Full-cadence page turns never touch the nav cadence.
                Some((self.policy.page_turn(), true))
            }
            _ => self.tap_navigate(t),
        }
    }

    /// The view's own navigation for `t` (Settings, Back from a list or a sub-view); entering
    /// Settings leaves the reading position held.
    fn tap_navigate(&mut self, t: &Target) -> Redraw {
        let v = self.view.navigate(t, self.pages())?;
        if matches!(v, View::Settings { .. }) {
            self.leave_reading();
            self.hold();
        }
        self.view = v;
        self.policy.view_changed();
        Some((Wave::Nav, false))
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
        // Images of the open section land on disk without an event: re-read them now and then.
        if !self.light.away()
            && matches!(self.view, View::Book { .. })
            && now.saturating_sub(self.last_img_check) >= IMAGE_RECHECK_SECS
        {
            self.last_img_check = now;
            if self.refresh_images() {
                req.draws.push(Draw::Whole {
                    wave: Wave::Nav,
                    turned: false,
                    prefetch_index: false,
                });
            }
        }
        req
    }

    /// Open a Bookshelf row's converted book: from the store now (refreshing in the background
    /// when the index names a newer rev or is stale; the open view never hot-swaps), else queue
    /// the book job with the open pending. The wave to redraw with (`None` while pending).
    fn open_book(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        match self.store.load_book(id) {
            Some((book, rev)) => {
                let newer = self
                    .store
                    .load_index()
                    .is_some_and(|i| i.books.iter().any(|e| e.id == id && e.rev != rev));
                if (newer || self.store.index_stale()) && self.cfg.reading_base().is_some() {
                    req.net.push(NetCmd::BookOpen(id.to_string()));
                }
                self.start_book(book, rev).then_some(Wave::Nav)
            }
            None if self.cfg.reading_base().is_some() => {
                self.pending_book = Some(id.to_string());
                req.net.push(NetCmd::BookOpen(id.to_string()));
                None
            }
            None => {
                logf!("book {id}: not stored and reading not configured");
                None
            }
        }
    }

    /// Open `book` (rev `rev`, complete on disk) from the dashboard or the Bookshelf index, at its
    /// stored anchor for that rev. `false` = nothing to read.
    fn start_book(&mut self, book: Book, rev: String) -> bool {
        let id = book.id.clone();
        let n = book.sections.len() as u32;
        if n == 0 {
            logf!("book {id}: no sections");
            return false;
        }
        let origin = match &self.view {
            View::Index { page, .. } => Origin::Index(*page),
            _ => Origin::Dashboard,
        };
        self.store.touch(&id);
        books::set_in_use(Some((id.clone(), rev.clone())));
        self.prefs.remember_read(&id, now_secs());
        let mut section = 0;
        self.resume = None;
        if let Some(a) = self.prefs.book_anchor(&id, &rev) {
            section = a.section.min(n - 1);
            self.resume = Some(Resume::Anchor {
                section,
                block: a.block,
                char: a.char,
            });
        }
        logf!("book {id}: open rev {rev} section {section}");
        self.read = Some(Reading {
            book: Some(BookSrc {
                book,
                rev: rev.clone(),
                queued: HashSet::new(),
            }),
            sec: None,
            images: HashMap::new(),
            images_for: None,
        });
        self.view = View::Book {
            id,
            rev,
            section,
            page: 0,
            origin,
        };
        self.policy.view_changed();
        self.persist();
        true
    }

    /// Show `section` of the open book at page `fwd` from its start (`back` = None) or `back`
    /// pages before its end; `false` (view unchanged) when the section cannot be read.
    fn set_section(&mut self, section: u32, back: Option<usize>, fwd: usize) -> bool {
        let before = self.view.clone();
        self.resume = None;
        self.view.set_section(section, 0);
        match self.settle() {
            Some(count) => {
                let page = match back {
                    Some(b) => (count - 1).saturating_sub(b),
                    None => fwd.min(count - 1),
                };
                self.view.set_page(page);
                true
            }
            None => {
                logf!("book: section {section} unreadable");
                self.view = before;
                false
            }
        }
    }

    /// A page turn inside a book, with the queued turns folded in by `drain`. A batch crosses at
    /// most one section boundary, laying the neighbour out on demand (see [`view::book_turn`]).
    /// `None` = nothing moved (the drain is not run when the turn is impossible).
    fn book_turn(
        &mut self,
        first: i32,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Option<Wave> {
        let View::Book { section, page, .. } = &self.view else {
            return None;
        };
        let (section, page) = (*section, *page);
        let sections = self.open_book_src()?.book.sections.len() as u32;
        let pages = self.pages();
        let (has_prev, has_next) = (section > 0, section + 1 < sections);
        let possible = if first > 0 {
            page + 1 < pages || has_next
        } else {
            page > 0 || has_prev
        };
        if !possible {
            return None;
        }
        let (delta, turns) = drain(self, first);
        let dest = view::book_turn(page, delta, pages, has_prev, has_next);
        if turns > 1 {
            logf!("page turn: coalesced {turns} -> {dest:?}");
        }
        let moved = match dest {
            BookTurn::Page(p) if p == page => false,
            BookTurn::Page(p) => {
                self.view.set_page(p);
                true
            }
            BookTurn::Next(off) => self.set_section(section + 1, None, off),
            BookTurn::Prev(off) => self.set_section(section - 1, Some(off), 0),
        };
        // Full-cadence page turns never touch the nav cadence.
        moved.then(|| self.policy.page_turn())
    }

    /// Queue the image fetch for the open section when it is opened and again when its last two
    /// pages are reached (the worker fetches it plus one ahead and dedups).
    fn book_hints(&mut self, req: &mut Req) {
        if !matches!(self.view, View::Book { .. }) {
            return;
        }
        let Some(count) = self.settle() else {
            return;
        };
        let View::Book {
            id,
            rev,
            section,
            page,
            ..
        } = &self.view
        else {
            return;
        };
        let (id, rev, section, page) = (id.clone(), rev.clone(), *section, *page);
        let Some(bk) = self.read.as_mut().and_then(|r| r.book.as_mut()) else {
            return;
        };
        let has = |s: u32| {
            bk.book
                .sections
                .get(s as usize)
                .is_some_and(|i| i.images > 0)
        };
        if !(has(section) || has(section + 1)) {
            return;
        }
        let mut steps = vec![false];
        if page + 2 >= count {
            steps.push(true);
        }
        for near in steps {
            if bk.queued.insert((section, near)) {
                req.net.push(NetCmd::BookImages {
                    id: id.clone(),
                    rev: rev.clone(),
                    section,
                });
            }
        }
    }

    /// Re-read the open section's images from disk; when more have landed, re-lay the section
    /// out and keep the reading position by its anchor (not its page). `true` = redraw.
    pub fn refresh_images(&mut self) -> bool {
        let View::Book {
            id, rev, section, ..
        } = &self.view
        else {
            return false;
        };
        let (id, rev, section) = (id.clone(), rev.clone(), *section);
        let Some(r) = self.read.as_ref() else {
            return false;
        };
        let Some(bk) = &r.book else {
            return false;
        };
        let want = bk
            .book
            .sections
            .get(section as usize)
            .map_or(0, |i| i.images as usize);
        if r.images_for != Some(section) || r.images.len() >= want {
            return false;
        }
        let fresh = self.store.load_section_images(&id, &rev, section);
        if fresh.len() <= r.images.len() {
            return false;
        }
        self.hold();
        if let Some(r) = self.read.as_mut() {
            r.images = fresh;
            r.sec = None;
        }
        self.settle();
        true
    }
}

/// How often the open section's images are re-read while some are missing (wall seconds).
const IMAGE_RECHECK_SECS: u64 = 5;

/// The config state path (a constant on the device; tests use a temp file).
pub fn state_path() -> PathBuf {
    PathBuf::from(state::STATE_PATH)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Session {
        /// The open item's or book's laid-out section.
        fn layout(&self) -> Option<&ItemLayout> {
            self.read.as_ref()?.sec.as_ref().map(|s| &s.layout)
        }
    }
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
            crate::config::Waveforms {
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
        let (item, images) = s.open_cached("long").unwrap();
        s.open_item(item.clone(), images.clone());
        assert!(s.layout().is_none(), "an open drops the layout");
        s.render(0);
        let pages = s.pages();
        assert!(pages > 1, "multi-page fixture");
        assert_eq!(s.layout().unwrap().orientation(), Orientation::Portrait);
        // Rotation: page 0 and a layout for the new orientation; the frame matches a fresh render.
        s.orientation = Orientation::Landscape;
        s.view.first_page();
        s.render(0);
        assert_eq!(s.layout().unwrap().orientation(), Orientation::Landscape);
        let f = s.frame.as_ref().unwrap();
        assert_eq!(f.orientation, Orientation::Landscape);
        let fresh = ui::ItemLayout::new(
            &s.fonts,
            &item,
            Orientation::Landscape,
            state::READER_DEFAULT,
            &|_| None,
        )
        .page_frame(
            &s.fonts,
            0,
            false,
            &BarNav {
                progress: Some(0),
                ..BarNav::default()
            },
        );
        assert_eq!(f.surface.data(), fresh.surface.data());
        assert_eq!(f.pages, fresh.pages);
        // Opening again (even the same id) rebuilds.
        s.open_item(item, images);
        assert!(s.layout().is_none());
        s.view = View::Dashboard;
        s.render(0);
        assert!(s.layout().is_none(), "leaving the item frees it");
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
        assert_eq!(s.after.book(), Some("/x"));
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
        s.view.set_page(1);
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
        let nav = s.item_nav(QueueId::Today, "e00", wall, None);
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
        let nav = s.item_nav(QueueId::Today, "e02", wall, None);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (true, true, Some((2, 3)))
        );
        // A cached neighbour opens directly; at the end Next does nothing.
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!((item_id(s), r.net.is_empty()), ("e04", true));
        let nav = s.item_nav(QueueId::Today, "e04", wall, None);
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
        let nav = s.item_nav(QueueId::Backlog, "e01", wall, None);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 3)))
        );
        // Marking the open item read keeps its place and neighbours (it is kept in the order).
        s.on_tap(Some(&Target::MarkRead), now, wall, no_drain);
        let nav = s.item_nav(QueueId::Backlog, "e01", wall, None);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 3)))
        );
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!((item_id(s), r.net.is_empty()), ("e02", true));
        // Next never lands on a read item: e01 (read) is skipped going back.
        let nav = s.item_nav(QueueId::Backlog, "e02", wall, None);
        assert_eq!(
            (nav.prev, nav.next, nav.position),
            (false, true, Some((1, 2)))
        );
        // An item the index no longer lists has no neighbours and no position.
        let gone = s.item_nav(QueueId::Backlog, "zzz", wall, None);
        assert_eq!((gone.prev, gone.next, gone.position), (false, false, None));
        let other = s.item_nav(QueueId::Works, "e02", wall, None);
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
        let r = tap(s, Target::Set(Setting::ReaderSize(2)));
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        tap(s, Target::Set(Setting::Density(0)));
        tap(s, Target::Set(Setting::Refresh(0)));
        tap(s, Target::Set(Setting::Suspend(false)));
        tap(s, Target::Set(Setting::UsbMode(1)));
        assert_eq!(s.settings_input().burn_style, 0, "default Arc");
        let r = tap(s, Target::Set(Setting::BurnStyle(2)));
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
        tap(s, Target::Set(Setting::ReaderSize(3)));
        tap(s, Target::Set(Setting::Refresh(3)));
        tap(s, Target::Set(Setting::UsbMode(2)));
        let r = tap(s, Target::Set(Setting::BurnStyle(3)));
        assert!(r.draws.is_empty(), "out of range burn style");
        assert_eq!(s.prefs.burn_style, Some(2));
        assert_eq!(s.prefs.reader_size, Some(2));
        assert_eq!(s.prefs.refresh_min, Some(15));
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(
            (
                st.prefs.reader_size,
                st.prefs.density,
                st.prefs.refresh_min,
                st.prefs.suspend
            ),
            (Some(2), Some(0), Some(15), Some(false))
        );
        assert_eq!(st.prefs.usb_mode, Some(UsbMode::Handback));
        assert_eq!(st.prefs.burn_style, Some(2), "burn style persisted");
        // The Settings frame shows the new values.
        let i = s.settings_input();
        assert_eq!(
            (i.reader_size, i.density, i.refresh, i.suspend, i.usb_mode),
            (2, 0, 0, false, 1)
        );
        // The orientation segment and the shared handlers work from Settings.
        tap(s, Target::Set(Setting::Orientation(1)));
        assert_eq!(s.orientation, Orientation::Landscape);
        let r = tap(s, Target::Set(Setting::Orientation(1)));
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

    /// The (block, char) anchor of the open item's page `p` in its live layout.
    fn anchor_at(s: &Session, p: usize) -> (u32, u32) {
        s.layout().expect("layout").anchor_of(p)
    }

    fn note_anchor_of(s: &Session, id: &str) -> (u32, u32) {
        let a = s.prefs.note_anchor(id).expect("note anchor");
        (a.block, a.char)
    }

    #[test]
    fn item_anchor_is_remembered_across_back_and_a_relaunch() {
        let mut t = session("pagemem");
        let (now, wall) = (Instant::now(), now_secs());
        {
            let s = &mut t.s;
            cache_long_item(s, "long", 200);
            cache_item(s, "other");
            open(s, "long");
            s.render(wall);
            assert!(s.pages() > 5, "multi-page fixture");
            assert_eq!(item_page(s), 0, "no memory yet: page 0");
            s.view.set_page(3);
            let a3 = anchor_at(s, 3);
            // Back records the anchor; a reopen in the same session restores its page.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            assert_eq!(note_anchor_of(s, "long"), a3);
            open(s, "long");
            s.render(wall);
            assert_eq!(item_page(s), 3);
            // Turning pages inside the item writes nothing: the file still has page 3's anchor.
            s.view.set_page(5);
            let on_disk = State::load(&t.dir.join("state.json")).0;
            let d = on_disk.prefs.note_anchor("long").unwrap();
            assert_eq!((d.block, d.char), a3);
            // Leaving through Settings records the new anchor.
            let a5 = anchor_at(s, 5);
            s.on_tap(Some(&Target::Settings), now, wall, no_drain);
            let d = State::load(&t.dir.join("state.json")).0;
            let d = d.prefs.note_anchor("long").unwrap();
            assert_eq!((d.block, d.char), a5);
            // Back from Settings lands on the same page; exit with the item open records it too.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            s.render(wall);
            assert_eq!(item_page(s), 5);
            s.view.set_page(4);
            let a4 = anchor_at(s, 4);
            s.on_exit();
            assert_eq!(note_anchor_of(s, "long"), a4);
        }
        let mut s2 = relaunch(&t);
        open(&mut s2, "long");
        s2.render(wall);
        assert_eq!(item_page(&s2), 4, "restored after a relaunch");
        assert_eq!(s2.prefs.note_anchors.len(), 1, "one entry per item");
        assert!(s2.prefs.pages.is_empty(), "no new page memos");
        // A different item has no memory.
        open(&mut s2, "other");
        s2.render(wall);
        assert_eq!(item_page(&s2), 0);
    }

    #[test]
    fn next_and_rotation_record_the_anchor_left() {
        let mut t = session("pageleave");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(s, &[("a", &["works"]), ("b", &["works"])]);
        cache_long_item(s, "a", 60);
        cache_item(s, "b");
        s.queue_tab = QueueId::Works;
        s.on_tap(Some(&Target::ReadingRow("a".into())), now, wall, no_drain);
        s.render(wall);
        s.view.set_page(2);
        let a2 = anchor_at(s, 2);
        s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(item_id(s), "b");
        assert_eq!(note_anchor_of(s, "a"), a2, "next recorded the anchor left");
        s.render(wall);
        s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
        s.render(wall);
        assert_eq!((item_id(s), item_page(s)), ("a", 2));
        // Rotation records the anchor under the orientation that paginated it, and the new
        // layout lands on the page holding it.
        s.view.set_page(4);
        let a4 = anchor_at(s, 4);
        s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
        assert_eq!(s.orientation, Orientation::Landscape);
        assert_eq!(note_anchor_of(s, "a"), a4);
        s.render(wall);
        let l = s.layout().unwrap();
        assert_eq!(l.orientation(), Orientation::Landscape);
        assert_eq!(item_page(s), l.page_of(a4.0, a4.1));
        // A text size change (Settings) keeps the position too.
        let land = anchor_at(s, item_page(s));
        s.on_tap(Some(&Target::Settings), now, wall, no_drain);
        s.on_tap(
            Some(&Target::Set(Setting::ReaderSize(2))),
            now,
            wall,
            no_drain,
        );
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        s.render(wall);
        let l = s.layout().unwrap();
        assert_eq!(l.preset(), 2);
        assert_eq!(item_page(s), l.page_of(land.0, land.1));
        assert_eq!(l.anchor_of(item_page(s)).0, land.0, "same block");
    }

    #[test]
    fn legacy_memo_clamps_and_converts_on_first_open() {
        let mut t = session("pageclamp");
        let s = &mut t.s;
        cache_long_item(s, "short", 60);
        s.prefs.remember_page(state::PageMemo {
            id: "short".into(),
            page: 500,
            orientation: Orientation::Portrait,
            preset: s.prefs.reader_preset(),
        });
        open(s, "short");
        assert_eq!(item_page(s), 0, "applied when the layout exists");
        s.render(now_secs());
        let last = s.pages() - 1;
        assert!(last > 0 && last < 500);
        assert_eq!(item_page(s), last, "clamped to the last page");
        assert!(s.prefs.pages.is_empty(), "memo converted");
        assert_eq!(note_anchor_of(s, "short"), anchor_at(s, last));
    }

    #[test]
    fn legacy_memo_mismatch_is_dropped_and_match_restores() {
        let mut t = session("pagemismatch");
        let s = &mut t.s;
        let wall = now_secs();
        cache_long_item(s, "long", 60);
        let memo = |o, preset| state::PageMemo {
            id: "long".into(),
            page: 3,
            orientation: o,
            preset,
        };
        // Left in landscape; reopened in portrait: dropped, page 0.
        s.prefs.remember_page(memo(Orientation::Landscape, 1));
        open(s, "long");
        s.render(wall);
        assert_eq!(item_page(s), 0, "orientation differs");
        assert!(s.prefs.pages.is_empty(), "dropped on that first open");
        // Left under another preset.
        s.view = View::Dashboard;
        s.prefs.remember_page(memo(Orientation::Portrait, 2));
        open(s, "long");
        s.render(wall);
        assert_eq!(item_page(s), 0, "preset differs");
        // Same orientation and preset restores.
        s.view = View::Dashboard;
        s.prefs.remember_page(memo(Orientation::Portrait, 1));
        open(s, "long");
        s.render(wall);
        assert_eq!(item_page(s), 3);
        let a3 = anchor_at(s, 3);
        assert_eq!(note_anchor_of(s, "long"), a3, "converted to an anchor");
        // The anchor now restores whatever the preset.
        s.view = View::Dashboard;
        s.prefs.reader_size = Some(2);
        open(s, "long");
        s.render(wall);
        let l = s.layout().unwrap();
        assert_eq!(item_page(s), l.page_of(a3.0, a3.1));
    }

    #[test]
    fn old_state_with_pages_survives_an_unrelated_save_until_first_open() {
        let t = session("legacy");
        let (now, wall) = (Instant::now(), now_secs());
        let path = t.dir.join("state.json");
        std::fs::write(
            &path,
            r#"{"orientation":"portrait","light":0,"pages":[{"id":"long","page":3,"o":"portrait","preset":1},{"id":"x","page":1,"o":"landscape","preset":1}]}"#,
        )
        .unwrap();
        cache_long_item(&t.s, "long", 60);
        let mut s2 = relaunch(&t);
        assert_eq!(s2.prefs.pages.len(), 2);
        // An unrelated save writes the memos back unchanged.
        s2.on_tap(Some(&Target::Light(1)), now, wall, no_drain);
        let (st, _) = State::load(&path);
        assert_eq!(
            st.prefs.pages.len(),
            2,
            "memos intact after an unrelated save"
        );
        assert!(st.prefs.note_anchors.is_empty());
        // Restart: still intact until that item's first open.
        let mut s3 = relaunch(&t);
        assert_eq!(s3.prefs.pages.len(), 2);
        open(&mut s3, "long");
        s3.render(wall);
        assert_eq!(item_page(&s3), 3);
        let (st, _) = State::load(&path);
        assert_eq!(
            st.prefs
                .pages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["x"]
        );
        assert_eq!(
            st.prefs.note_anchors.len(),
            1,
            "converted and saved at once"
        );
    }

    /// The one freshness test clamps the preset: a layout built for an out-of-range preset (built
    /// as the last size) is fresh for it, so the position reads from it.
    #[test]
    fn freshness_clamps_the_preset_once() {
        let mut t = session("freshclamp");
        let s = &mut t.s;
        cache_item(s, "a");
        let (item, images) = s.open_cached("a").unwrap();
        s.open_item(item, images);
        s.prefs.reader_size = Some(9);
        s.render(0);
        let last = (ui::READER_SIZES.len() - 1) as u8;
        assert_eq!(s.layout().unwrap().preset(), last);
        let r = s.read.as_ref().unwrap();
        assert!(r.fresh(0, s.orientation, 9).is_some());
        assert!(r.fresh(0, s.orientation, last - 1).is_none());
        assert!(s.position().is_some());
    }

    #[test]
    fn reader_preset_change_rebuilds_the_layout() {
        let mut t = session("preset");
        let s = &mut t.s;
        let now = Instant::now();
        cache_item(s, "a");
        let (item, images) = s.open_cached("a").unwrap();
        s.open_item(item, images.clone());
        s.render(0);
        assert_eq!(s.layout().unwrap().preset(), 1);
        // Through Settings and back: the preset changed, so the layout is rebuilt for it.
        s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        s.on_tap(Some(&Target::Set(Setting::ReaderSize(2))), now, 0, no_drain);
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert!(matches!(s.view, View::Item { .. }));
        s.render(0);
        assert_eq!(s.layout().unwrap().preset(), 2);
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

    // ---- books (WP-5) ----

    use serde_json::{json, Value};

    fn para(sec: usize, i: usize) -> Value {
        json!({"kind": "paragraph", "text": format!(
            "Section {sec} paragraph {i}. Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor."
        )})
    }

    fn text_section(sec: usize, n: usize) -> Vec<Value> {
        (0..n).map(|i| para(sec, i)).collect()
    }

    fn chars_of(blocks: &[Value]) -> usize {
        blocks
            .iter()
            .map(|b| b["text"].as_str().map_or(0, |t| t.chars().count()))
            .sum()
    }

    /// Write a complete book (`rev` current) with these sections into the store at `root`.
    fn put_book(root: &Path, id: &str, rev: &str, secs: &[Vec<Value>], toc: Value, notes: Value) {
        let dir = root.join(id);
        let rd = dir.join(rev);
        std::fs::create_dir_all(rd.join("img")).unwrap();
        std::fs::write(dir.join("current"), rev).unwrap();
        let infos: Vec<Value> = secs
            .iter()
            .map(|b| {
                json!({"chars": chars_of(b),
                       "images": b.iter().filter(|x| x["kind"] == "image").count()})
            })
            .collect();
        let total: usize = secs.iter().map(|b| chars_of(b)).sum();
        let manifest = json!({"id": id, "rev": rev, "title": "The Book", "sections": infos,
                              "toc": toc, "notes": notes, "chars": total});
        std::fs::write(rd.join("book.json"), manifest.to_string()).unwrap();
        for (n, b) in secs.iter().enumerate() {
            let body = json!({"index": n, "blocks": b}).to_string();
            std::fs::write(rd.join(format!("{n}.json")), body).unwrap();
        }
    }

    /// A session whose book store is a temp root (the `store` field is the test seam).
    fn book_session(tag: &str) -> (T, PathBuf) {
        let mut t = session(tag);
        let root = t.dir.join("books");
        std::fs::create_dir_all(&root).unwrap();
        t.s.store = BookStore::new(&root);
        (t, root)
    }

    fn shelf(s: &mut Session) {
        s.view = View::Index {
            queue: QueueId::Bookshelf,
            page: 0,
        };
    }

    fn open_bk(s: &mut Session, id: &str) -> Req {
        shelf(s);
        let r = s.on_tap(
            Some(&Target::OpenBook(id.into())),
            Instant::now(),
            now_secs(),
            no_drain,
        );
        s.render(now_secs());
        r
    }

    /// `(section, page)` of the open book view.
    fn at(s: &Session) -> (u32, usize) {
        match &s.view {
            View::Book { section, page, .. } => (*section, *page),
            v => panic!("not a book: {v:?}"),
        }
    }

    fn tap(s: &mut Session, t: Target) -> Req {
        let r = s.on_tap(Some(&t), Instant::now(), now_secs(), no_drain);
        s.render(now_secs());
        r
    }

    fn goto_page(s: &mut Session, p: usize) {
        s.view.set_page(p);
        s.render(now_secs());
    }

    fn sec_layout(s: &Session) -> &ItemLayout {
        s.layout().unwrap()
    }

    /// A 3-section book `bk1` (40, 1 and 40 paragraphs) and its session, opened.
    fn three_sections(tag: &str) -> (T, PathBuf) {
        let (mut t, root) = book_session(tag);
        let secs = [
            text_section(0, 150),
            text_section(1, 1),
            text_section(2, 150),
        ];
        put_book(&root, "bk1", "r1", &secs, json!([]), json!([]));
        open_bk(&mut t.s, "bk1");
        (t, root)
    }

    #[test]
    fn percent_rounds_and_clamps() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(9, 3), 100);
        assert_eq!(percent(1, 200), 1);
        assert_eq!(percent(1, 201), 0);
    }

    #[test]
    fn open_cached_book_pins_and_records_the_read() {
        let (mut t, _root) = three_sections("bkopen");
        let s = &mut t.s;
        assert!(
            matches!(&s.view, View::Book { id, rev, section: 0, page: 0, origin: Origin::Index(0) }
            if id == "bk1" && rev == "r1")
        );
        assert!(s.prefs.book_reads.iter().any(|r| r.id == "bk1"));
        assert!(s.frame.as_ref().unwrap().pages > 1);
        // Back unpins and returns to the Bookshelf page it came from.
        tap(s, Target::Back);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Bookshelf,
                page: 0
            }
        );
        assert!(s.open_book_src().is_none());
    }

    #[test]
    fn uncached_book_queues_the_job_then_opens_or_stays() {
        let (mut t, root) = book_session("bkpend");
        let s = &mut t.s;
        shelf(s);
        let now = Instant::now();
        let tapped =
            |s: &mut Session| s.on_tap(Some(&Target::OpenBook("bk2".into())), now, 0, no_drain);
        let r = tapped(s);
        assert_eq!(r.net, [NetCmd::BookOpen("bk2".into())]);
        assert!(r.draws.is_empty());
        assert_eq!(s.pending_book.as_deref(), Some("bk2"));
        // The job failed with nothing readable: stay on the Bookshelf, no hand-off.
        let r = s.on_net(NetDone::BookOpened {
            id: "bk2".into(),
            ok: false,
        });
        assert_eq!((r, s.pending_book.clone()), (Req::default(), None));
        assert!(matches!(s.view, View::Index { .. }));
        assert_eq!(s.after.book(), None);
        // Pending again; the book lands and opens.
        tapped(s);
        put_book(
            &root,
            "bk2",
            "r1",
            &[text_section(0, 10)],
            json!([]),
            json!([]),
        );
        let r = s.on_net(NetDone::BookOpened {
            id: "bk2".into(),
            ok: true,
        });
        let done = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        assert_eq!(r.draws, [done]);
        assert!(matches!(&s.view, View::Book { id, .. } if id == "bk2"));
        // A late result for an abandoned open is ignored.
        tap(s, Target::Back);
        s.on_tap(Some(&Target::OpenBook("bk4".into())), now, 0, no_drain);
        s.on_tap(None, now, 0, no_drain);
        let r = s.on_net(NetDone::BookOpened {
            id: "bk4".into(),
            ok: true,
        });
        assert!(r.draws.is_empty());
        assert!(matches!(s.view, View::Index { .. }));
    }

    #[test]
    fn index_only_book_lists_and_opens_and_stock_rows_still_hand_off() {
        let (mut t, root) = book_session("bkidx");
        let s = &mut t.s;
        put_book(
            &root,
            "bk3",
            "r9",
            &[text_section(0, 10)],
            json!([]),
            json!([]),
        );
        let idx = json!({"books": [{"id": "bk3", "title": "Index Only", "stem": "nofile_B0", "rev": "r9"}]});
        std::fs::write(root.join("index.json"), idx.to_string()).unwrap();
        s.rejoin();
        assert_eq!(s.books.len(), 1);
        assert_eq!(
            (s.books[0].path.as_str(), s.books[0].book.as_deref()),
            ("", Some("bk3"))
        );
        shelf(s);
        s.render(now_secs());
        let target = s
            .frame
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .map(|(_, t)| t.clone())
            .find(|t| matches!(t, Target::OpenBook(_)))
            .expect("row emits OpenBook");
        assert_eq!(target, Target::OpenBook("bk3".into()));
        tap(s, target);
        assert!(matches!(&s.view, View::Book { id, .. } if id == "bk3"));
        // A row with no converted book still ends the session for the stock reader.
        tap(s, Target::Back);
        let r = s.on_tap(
            Some(&Target::Book("/mnt/us/documents/x.kfx".into())),
            Instant::now(),
            0,
            no_drain,
        );
        assert_eq!(r, Req::default());
        assert_eq!(s.after.book(), Some("/mnt/us/documents/x.kfx"));
    }

    #[test]
    fn section_crossing_both_ways_and_one_section_per_batch() {
        let (mut t, _root) = three_sections("bkcross");
        let s = &mut t.s;
        let last0 = s.pages() - 1;
        assert!(last0 > 3);
        // Nothing before the book's first page.
        let r = s.on_tap(
            Some(&Target::PrevPage),
            Instant::now(),
            0,
            |_, _| unreachable!(),
        );
        assert!(r.draws.is_empty());
        goto_page(s, last0);
        // Next on the last page crosses to page 0 of the next section; Prev crosses back.
        let r = tap(s, Target::NextPage);
        assert_eq!(r.draws.len(), 1);
        assert_eq!(at(s), (1, 0));
        tap(s, Target::PrevPage);
        assert_eq!(at(s), (0, last0));
        // A coalesced batch two pages over the edge lands one page into the next section...
        goto_page(s, last0 - 1);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| {
            (f + 2, 3)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0), "section 1 is one page long: clamped");
        // ...and never jumps a second section, however long the batch.
        tap(s, Target::PrevPage);
        goto_page(s, last0);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| {
            (f + 50, 51)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0), "one boundary per batch");
        // Backwards: from section 2's start a long batch stops in section 1's last page.
        tap(s, Target::NextPage);
        assert_eq!(at(s), (2, 0));
        s.on_tap(Some(&Target::PrevPage), Instant::now(), 0, |_, f| {
            (f - 9, 10)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0));
        // A batch overshooting by k pages continues k-1 pages into the neighbour.
        tap(s, Target::PrevPage);
        goto_page(s, last0 - 1);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| (f, 1));
        s.render(0);
        assert_eq!(at(s), (0, last0));
    }

    #[test]
    fn prev_next_item_jump_sections() {
        let (mut t, _root) = three_sections("bkitem");
        let s = &mut t.s;
        goto_page(s, 3);
        tap(s, Target::NextItem);
        assert_eq!(at(s), (1, 0));
        tap(s, Target::NextItem);
        assert_eq!(at(s), (2, 0));
        let r = tap(s, Target::NextItem);
        assert_eq!(
            (at(s), r.draws.len()),
            ((2, 0), 0),
            "no section after the last"
        );
        tap(s, Target::PrevItem);
        tap(s, Target::PrevItem);
        assert_eq!(at(s), (0, 0));
        let r = tap(s, Target::PrevItem);
        assert_eq!((at(s), r.draws.len()), ((0, 0), 0));
        // The bar flags follow the position.
        assert!(s.frame.is_some());
    }

    #[test]
    fn toc_jump_then_back_and_footnote_back_restore_the_position() {
        let (mut t, root) = book_session("bktoc");
        let mut s0 = text_section(0, 40);
        s0[1]["notes"] = json!([[0, 7, "n1"]]);
        let secs = [s0, text_section(1, 40)];
        let toc = json!([
            {"title": "One", "level": 0, "anchor": {"section": 0, "block": 0, "char": 0}},
            {"title": "Two b30", "level": 1, "anchor": {"section": 1, "block": 30, "char": 5}},
        ]);
        let notes =
            json!([{"id": "n1", "blocks": [{"kind": "paragraph", "text": "The footnote body."}]}]);
        put_book(&root, "bk1", "r1", &secs, toc, notes);
        let s = &mut t.s;
        open_bk(s, "bk1");
        goto_page(s, 3);
        let before = s.view.clone();
        // Contents then Back: the exact (section, page).
        tap(s, Target::Toc);
        assert!(matches!(s.view, View::Toc { .. }));
        assert!(s
            .frame
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .any(|(_, t)| *t == Target::TocEntry(1)));
        tap(s, Target::Back);
        assert_eq!(s.view, before);
        // A footnote then Back: the same page.
        tap(s, Target::Note("n1".into()));
        assert!(matches!(&s.view, View::Note { id, .. } if id == "n1"));
        tap(s, Target::Back);
        assert_eq!(s.view, before);
        assert_eq!(at(s), (0, 3));
        // An unknown note does nothing.
        let r = tap(s, Target::Note("zz".into()));
        assert_eq!((r.draws.len(), &s.view), (0, &before));
        // Contents then an entry: jumps to the anchor's page in its section.
        tap(s, Target::Toc);
        tap(s, Target::TocEntry(1));
        let (sec, page) = at(s);
        assert_eq!(sec, 1);
        assert_eq!(page, sec_layout(s).page_of(30, 5));
        assert!(page > 0);
        // Back from the book goes to the Bookshelf (the TOC is no longer in the stack).
        tap(s, Target::Back);
        assert!(matches!(s.view, View::Index { .. }));
    }

    #[test]
    fn book_anchor_survives_size_and_orientation_changes_and_a_relaunch() {
        let (mut t, root) = three_sections("bkanchor");
        let wall = now_secs();
        let (sec, a) = {
            let s = &mut t.s;
            tap(s, Target::NextItem);
            tap(s, Target::NextItem);
            assert_eq!(at(s).0, 2);
            goto_page(s, 4);
            let (_, b, c, _) = s.position().unwrap();
            // Size change through Settings, then rotation, then back to the book.
            tap(s, Target::Settings);
            tap(s, Target::Set(Setting::ReaderSize(2)));
            tap(s, Target::Back);
            assert_eq!(sec_layout(s).preset(), 2);
            let p = at(s).1;
            assert_eq!(p, sec_layout(s).page_of(b, c));
            assert_eq!(sec_layout(s).anchor_of(p).0, b, "same block");
            // The anchor is the first char on the page it was taken from.
            let (_, b2, c2, _) = s.position().unwrap();
            tap(s, Target::Rotate);
            assert_eq!(sec_layout(s).orientation(), Orientation::Landscape);
            assert_eq!(at(s).1, sec_layout(s).page_of(b2, c2));
            let (_, b3, c3, _) = s.position().unwrap();
            s.on_exit();
            (2, (b3, c3))
        };
        // Relaunch: the stored anchor reopens on the page holding the same char.
        let mut s2 = relaunch(&t);
        s2.store = BookStore::new(&root);
        open_bk(&mut s2, "bk1");
        assert_eq!(at(&s2).0, sec);
        assert_eq!(s2.orientation, Orientation::Landscape);
        assert_eq!(at(&s2).1, sec_layout(&s2).page_of(a.0, a.1));
        // Another rev drops the anchor: the book opens at its start.
        s2.on_exit();
        put_book(
            &root,
            "bk1",
            "r2",
            &[text_section(0, 40)],
            json!([]),
            json!([]),
        );
        let mut s3 = relaunch(&t);
        s3.store = BookStore::new(&root);
        open_bk(&mut s3, "bk1");
        assert_eq!(at(&s3), (0, 0));
        let _ = wall;
    }

    #[test]
    fn resume_after_an_image_arrives_keeps_the_char() {
        let (mut t, root) = book_session("bkimg");
        let (w, h) = (300usize, 1000usize);
        let mut sec = text_section(0, 100);
        sec.insert(
            2,
            json!({"kind": "image", "src": "bk1/r1/img/0.pgm", "alt": "pic", "w": w, "h": h}),
        );
        put_book(&root, "bk1", "r1", &[sec], json!([]), json!([]));
        let s = &mut t.s;
        let r = open_bk(s, "bk1");
        assert_eq!(
            r.net,
            [NetCmd::BookImages {
                id: "bk1".into(),
                rev: "r1".into(),
                section: 0
            }],
            "the open section's images are requested"
        );
        let placeholder_pages = s.pages();
        // Read the page holding paragraph 60 (block 61 with the image block counted).
        let target_page = sec_layout(s).page_of(61, 0);
        goto_page(s, target_page);
        let (_, b, c, _) = s.position().unwrap();
        // Nothing on disk yet: nothing changes.
        assert!(!s.refresh_images());
        // The image lands; the next re-read re-lays out and keeps the char, not the page.
        let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
        pgm.extend(vec![0x80u8; w * h]);
        std::fs::write(root.join("bk1/r1/img/0.pgm"), pgm).unwrap();
        assert!(s.refresh_images());
        s.render(now_secs());
        assert_ne!(
            s.pages(),
            placeholder_pages,
            "the image changed the pagination"
        );
        assert_eq!(at(s).1, sec_layout(s).page_of(b, c));
        // The same char reopens on the same page after a Back and reopen.
        tap(s, Target::Back);
        open_bk(s, "bk1");
        assert_eq!(at(s).1, sec_layout(s).page_of(b, c));
        // The tick re-reads on its own cadence and redraws only when something landed.
        let r = s.on_tick(1_000, 1.0);
        assert!(r.draws.iter().all(|d| !matches!(d, Draw::Whole { .. })));
    }

    #[test]
    fn progress_reaches_rows_and_chrome() {
        let (mut t, root) = book_session("bkpct");
        let secs = [text_section(0, 30), text_section(1, 30)];
        let total = chars_of(&secs[0]) + chars_of(&secs[1]);
        put_book(&root, "bk1", "r1", &secs, json!([]), json!([]));
        let idx = json!({"books": [{"id": "bk1", "title": "T", "stem": "s_B1", "rev": "r1"}]});
        std::fs::write(root.join("index.json"), idx.to_string()).unwrap();
        let s = &mut t.s;
        s.rejoin();
        assert_eq!(s.books[0].percent, None, "unread");
        open_bk(s, "bk1");
        tap(s, Target::NextItem);
        assert_eq!(at(s), (1, 0));
        // Book-wide: the whole first section over the total.
        let want = percent(chars_of(&secs[0]) as u64, total as u64);
        let nav = BarNav {
            prev: true,
            next: false,
            position: Some((2, 2)),
            progress: Some(want),
        };
        let fresh = sec_layout(s).book_frame(&s.fonts, 0, &nav);
        assert_eq!(
            s.frame.as_ref().unwrap().surface.data(),
            fresh.surface.data()
        );
        tap(s, Target::Back);
        assert_eq!(s.prefs.book_anchor("bk1", "r1").unwrap().percent, want);
        assert_eq!(
            s.books[0].percent,
            Some(want),
            "row shows the stored progress"
        );
        // Notes: the percent stored with the anchor reaches the rows' map and the chrome.
        cache_long_item(s, "long", 200);
        open(s, "long");
        s.render(now_secs());
        goto_page(s, 4);
        let expect = frac_percent(s.layout().unwrap().progress(4));
        assert!(expect > 0);
        let nav = BarNav {
            progress: Some(expect),
            ..BarNav::default()
        };
        let fresh = s.layout().unwrap().page_frame(&s.fonts, 4, false, &nav);
        assert_eq!(
            s.frame.as_ref().unwrap().surface.data(),
            fresh.surface.data()
        );
        tap(s, Target::Back);
        assert_eq!(s.note_progress().get("long"), Some(&expect));
    }
}
