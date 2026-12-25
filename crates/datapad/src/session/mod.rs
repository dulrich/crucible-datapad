//! The session state and its event handlers. Every handler mutates the session and returns a
//! [`Req`]: the network commands to issue and the draws to make, in order. Only the applier in
//! `event_loop.rs` touches the display or the network worker.

mod book;
mod feeds;
mod net_done;
mod reading;
mod shelf;
mod tap;
#[cfg(test)]
mod tap_tests;
#[cfg(test)]
mod testkit;
mod tick;

use crate::books;
use crate::books::BookStore;
use crate::bookshelf::join::stem;
use crate::bookshelf::{ShelfResult, ShelfStart};
use crate::config::{AwayMode, Config};
use crate::effects::{self, Effects, FxDone};
use crate::event_loop::After;
use crate::light::Light;
use crate::logf;
use crate::net::Outbox;
pub use crate::sched::Wave;
use crate::sched::{RedrawPolicy, Scheduler};
use crate::state;
use crate::state::{Prefs, State};
use crate::store::ShelfIds;
use crate::sysops::SystemOps;
use crate::view::{is_stale, View};
use ::feeds::cache::Cache;
use ::feeds::models::{book_id, BookIndexEntry, BookListQuery};
use reading::Reading;
use screen::{Orientation, Rect};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
pub use tick::Drawn;
use ui::{AwayContent, Fonts, Frame, QueueId, Target};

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
    /// A user open of a browsed book: index entry first, then the `BookOpen` work.
    BookAdd(BookIndexEntry),
    /// One page of the exporter's book list.
    Browse(BookListQuery),
    /// Fetch the images of `section` (and one ahead) of the complete rev `rev`.
    BookImages {
        id: String,
        rev: String,
        section: u32,
    },
}

/// Where the next layout of the open item or book lands: a text anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Resume {
    section: u32,
    block: u32,
    char: u32,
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
    /// `by_press`: a power press caused it (only that draw stamps `power_quiet`, see [`Session::drawn`]; the idle timer's does not,
    /// or the first wake press would be dropped as stale).
    Away {
        hhmm: String,
        content: AwayContent,
        by_press: bool,
    },
    /// Render and draw the whole frame; then `drawn_full`, clear the highlight, start the
    /// page-turn quiet window if `turned`, and prefetch a shown index page if `prefetch_index`.
    Whole {
        wave: Wave,
        turned: bool,
        prefetch_index: bool,
    },
    /// Flash the touch-down highlight of the target under this logical point.
    Highlight(i32, i32),
    /// A show or hide of the reader controls: render, then a partial of only the pixels that
    /// differ (no whole-page flash), then the touch quiet window (see `Session::overlay_quiet`).
    Overlay,
    /// A search keystroke or results page: render, then a gray partial of only the search rects
    /// (the query row and the results area), no whole-frame flash.
    Search,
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
    /// Light writes and battery reads: the effects worker (a test executor in tests).
    pub fx: Box<dyn Effects>,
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
    /// The raw `cc.db` list, read at session start and refreshed by the off-loop read.
    cc_books: Vec<ui::BookEntry>,
    /// The ids of the last successful `cc.db` read, shared with the network worker.
    pub shelf_ids: ShelfIds,
    /// The online book lists' data (memory only).
    browse: shelf::Browsing,
    /// Starts the off-loop `cc.db` read (the event loop's thread starter; a recorder in tests).
    pub shelf: Box<dyn ShelfStart>,
    /// An off-loop `cc.db` read is running: its result has not arrived yet.
    pub shelf_pending: bool,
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
    /// A show or hide redraw blocks the loop; any touch that went down before it finished is
    /// dropped before it is resolved (it could land on a control that was not there when the
    /// finger came down). The exit hold never consults it.
    pub overlay_quiet: Option<Instant>,
    /// The successful submission of the last whole-frame send (navigation, page turns, the
    /// scheduler's whole tick, overlays): a tap touched down before it is dropped (it was aimed at
    /// the frame before). The exit hold never consults it.
    pub nav_quiet: Option<Instant>,
    /// Queue tab a dashboard tap selected whose whole frame is not yet sent, and the tab whose
    /// selecting frame was the last whole send: a stale second tap in that tab's cell opens it.
    pub select_pending: Option<QueueId>,
    pub select_sent: Option<QueueId>,
    /// The successful submission of the last search redraw: in the search view a non-key tap
    /// touched down before it is dropped (keys stay live: the keyboard does not move).
    pub search_quiet: Option<Instant>,
    /// An away draw whose own wait did not complete: retried by the loop (one per iteration);
    /// suspend and the away stamps wait for it.
    pub away_pending: Option<Draw>,
    /// The reader controls of the open item or book are shown (session state, not a `View`).
    pub controls: bool,
    /// The search view's memory (in memory only): the last search view whole (query, page, the view
    /// it was opened from), and the row set snapshot the frame and the hit map both come from.
    search: feeds::Search,
    /// The id of an uncached prev/next open waiting on its fetch: the deferred open follows the
    /// after-nav setting (a list tap or a cancelled fetch clears it, then the open starts hidden).
    pending_nav: Option<String>,
    /// A whole-frame redraw that a power press caused blocks the loop; power presses made before it
    /// finished queue up and would replay as a burst of away toggles, so they are dropped instead.
    /// Other whole-frame redraws (refresh results, ticks, navigation) do not stamp it.
    pub power_quiet: Option<Instant>,
    /// Away exit asked for a redraw (the scheduler's next tick, not a draw the handler returns): the
    /// whole-frame draws up to and including that tick's count as power-caused.
    pub power_run: bool,
    /// Away rotation index (persisted in `state.json`).
    pub away_next: u32,
    /// The quote cursor and Mixed estimator (persisted in `state.json`), advanced with `away_next`.
    pub rotation: crate::state::Rotation,
    /// The mode picked on the dashboard control (persisted); overrides `cfg.away.mode`.
    pub away_mode: Option<AwayMode>,
    pub state_path: PathBuf,
    /// The dashboard's selected queue tab (not persisted).
    pub queue_tab: QueueId,
    /// Per reading queue (Today, Works, Backlog), the id of the top row of
    /// the last list page shown; the dashboard reopens that list on its page. In memory only.
    pub list_top: Vec<(QueueId, String)>,
    /// The Settings tab last shown this session (memory only): where a dashboard or list opens it.
    pub settings_tab: ui::SettingsTab,
    /// The Bookshelf list's last-viewed page (rows have no stable key and the order changes when
    /// a book is read, so a page number is the memo); the dashboard reopens it, clamped to the
    /// page count. In memory only.
    pub shelf_page: usize,
    /// The Settings overrides and reading positions as loaded and changed (orientation, light
    /// and the away fields are the session's own fields above; `persist` joins the two).
    pub prefs: Prefs,
    /// The charger is present (a cable with power is in): seeded at start, then by the uevent edges.
    pub powered: bool,
    /// A plug was seen while away: the first active tick refreshes if still powered.
    plug_pending: bool,
    /// The `/dev/input/event0` reader is running: auto-away needs it (it is the only way back from away).
    pub power_key_live: bool,
    /// Monotonic seconds of the last touch or power press (or the last unplug / the start).
    last_input: f64,
    /// Parsed cached feeds, read once per refresh (`feeds.rs`).
    memo: feeds::FeedMemo,
}

/// The session's system seams, owned by the session: the synchronous ops, the effects executor
/// and the off-loop Bookshelf starter.
pub struct Sys {
    pub ops: Box<dyn SystemOps>,
    pub fx: Box<dyn Effects>,
    pub shelf: Box<dyn ShelfStart>,
}

/// The config state path (a constant on the device; tests use a temp file).
pub fn state_path() -> PathBuf {
    PathBuf::from(state::STATE_PATH)
}

impl Session {
    pub fn new(
        cfg: Config,
        cache: Cache,
        state: &State,
        light: Light,
        sys: Sys,
        outbox: Arc<Mutex<Outbox>>,
        state_path: PathBuf,
    ) -> Session {
        let Sys { ops, fx, shelf } = sys;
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
            fx,
            outbox,
            busy: false,
            pending: None,
            after: After::None,
            books: Vec::new(),
            cc_books: Vec::new(),
            shelf_ids: ShelfIds::default(),
            browse: shelf::Browsing::default(),
            shelf,
            shelf_pending: false,
            store: BookStore::new(books::BOOKS_DIR),
            read: None,
            resume: None,
            pending_book: None,
            last_img_check: 0,
            books_note: None,
            books_err_logged: false,
            highlighted: None,
            turn_quiet: None,
            overlay_quiet: None,
            nav_quiet: None,
            select_pending: None,
            select_sent: None,
            search_quiet: None,
            away_pending: None,
            controls: false,
            search: feeds::Search::default(),
            pending_nav: None,
            power_quiet: None,
            power_run: false,
            away_next: state.away_next,
            rotation: state.rotation.clone(),
            away_mode: state.away_mode,
            state_path,
            queue_tab: QueueId::Today,
            list_top: Vec::new(),
            settings_tab: ui::SettingsTab::System,
            shelf_page: 0,
            prefs: state.prefs.clone(),
            powered: false,
            plug_pending: false,
            power_key_live: false,
            last_input: 0.0,
            memo: feeds::FeedMemo::default(),
        };
        s.load_books();
        s
    }

    /// (Re)read the Bookshelf list on this thread (the session start); a failure empties the
    /// `cc.db` list, sets the note (when no index-only rows remain) and logs once.
    pub fn load_books(&mut self) {
        let ops = self.ops.as_mut();
        let r = crate::bookshelf::load(&mut |d| ops.books_query(d), &mut std::thread::sleep);
        self.take_shelf(r);
    }

    /// A finished `cc.db` read (session start or off-loop): log its notes, take the rows.
    fn take_shelf(&mut self, r: ShelfResult) {
        for d in &r.diag {
            logf!("{d}");
        }
        self.apply_books(r.rows);
    }

    /// Take a `cc.db` read result: the success and failure handling of [`Session::load_books`].
    fn apply_books(&mut self, r: Result<Vec<ui::BookEntry>, String>) {
        match r {
            Ok(b) => {
                logf!("bookshelf: {} books", b.len());
                self.cc_books = b;
                *crate::net::lock(&self.shelf_ids) = Some(
                    self.cc_books
                        .iter()
                        .map(|b| book_id(stem(&b.path)))
                        .collect(),
                );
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

    /// Opening the Bookshelf: the rows in memory show at once; one fresh `cc.db` read starts on its
    /// own thread (none when one is already running).
    pub fn request_shelf(&mut self) {
        if self.shelf_pending {
            return;
        }
        self.shelf_pending = self.shelf.start();
    }

    /// The off-loop read finished: log its notes, take the rows, and redraw only when the
    /// Bookshelf tab or list is showing, the rows or note changed, and the device is not away.
    pub fn on_shelf(&mut self, r: ShelfResult) -> Req {
        self.shelf_pending = false;
        let before = (self.books.clone(), self.books_note.clone());
        self.take_shelf(r);
        let mut req = Req::default();
        let showing = match &self.view {
            View::Index { queue, .. } => *queue == QueueId::Bookshelf,
            View::Shelf { .. } => true,
            View::Dashboard => self.queue_tab == QueueId::Bookshelf,
            _ => false,
        };
        if showing && !self.light.away() && before != (self.books.clone(), self.books_note.clone())
        {
            req.draws.push(Draw::Whole {
                wave: Wave::Nav,
                turned: false,
                prefetch_index: false,
            });
        }
        req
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
            View::Shelf { page } => self.shelf_frame(*page),
            View::Browse { .. } => self.browse_frame(),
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
            View::Search { query, page, .. } => {
                let (query, page) = (query.clone(), *page);
                self.search_frame(&query, page, now)
            }
            View::Item { .. } | View::Book { .. } => {
                match self.settle().and_then(|_| {
                    self.load_page_images();
                    self.reading_frame(now)
                }) {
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
        self.search.keep(&self.view);
        if let View::Index { queue, page } = &self.view {
            if *queue == QueueId::Bookshelf {
                self.shelf_page = *page;
            } else {
                let top = frame.targets.iter().find_map(|(_, t)| match t {
                    ui::Target::ReadingRow(id) => Some(id.clone()),
                    _ => None,
                });
                self.list_top.retain(|(q, _)| q != queue);
                if let Some(id) = top {
                    self.list_top.push((*queue, id));
                }
            }
        }
        self.frame = Some(frame);
    }

    /// An effects result: log a light write, or take a fresh battery level.
    pub fn on_fx(&mut self, d: FxDone) {
        match d {
            FxDone::Light(r) => effects::log_light(&r),
            FxDone::Battery(b) => self.battery = b,
        }
    }

    /// Ask for a fresh battery level; [`Session::battery`] keeps the last known one until it lands
    /// (as an [`FxDone::Battery`]).
    pub fn request_battery(&mut self) {
        self.fx.battery();
    }

    /// Show `view`: the one place a view change also tells the redraw policy.
    pub(super) fn go(&mut self, view: View) {
        self.view = view;
        self.policy.view_changed();
    }

    /// The session is ending: persist the open item's or book's anchor with the rest of the state
    /// and unpin the book.
    pub fn on_exit(&mut self) {
        self.leave_reading();
        self.close_book();
    }

    fn persist(&self) {
        let st = State {
            orientation: self.orientation,
            light: self.light.selected(),
            away_next: self.away_next,
            rotation: self.rotation.clone(),
            away_mode: self.away_mode,
            prefs: self.prefs.clone(),
        };
        // State::save itself is silent once storage was handed back to USB.
        let t = Instant::now();
        let saved = st.save(Path::new(&self.state_path));
        let ms = t.elapsed().as_millis();
        match saved {
            Ok(()) => logf!(
                "state saved: {} book anchors, {} note anchors in {ms} ms",
                st.prefs.book_anchors.len(),
                st.prefs.note_anchors.len()
            ),
            Err(e) => logf!("state save: {e}"),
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

    /// A touch-down at `at`: highlight its target unless it is stale page input.
    pub fn on_down(&mut self, x: i32, y: i32, at: Instant) -> Req {
        let mut req = Req::default();
        // A page turn in the quiet window is dropped, and the show and hide zones never highlight.
        let plain = !self.frame.as_ref().is_some_and(|f| {
            matches!(
                ui::hit(f, x, y),
                Some((Target::ShowControls | Target::HideControls, _))
            )
        });
        // Search keys are not page input: the quiet window never drops their highlight.
        let key = self.frame.as_ref().is_some_and(|f| {
            matches!(
                ui::hit(f, x, y),
                Some((Target::Key(_) | Target::KeyBackspace | Target::KeyClear, _))
            )
        });
        // A touch-down the stale-tap rule would drop never highlights.
        let before = is_stale(self.nav_quiet, at)
            || (!key
                && matches!(self.view, View::Search { .. })
                && is_stale(self.search_quiet, at));
        if plain && !before && (key || !is_stale(self.turn_quiet, at)) {
            req.draws.push(Draw::Highlight(x, y));
        }
        req
    }
}

#[cfg(test)]
mod tests {
    use crate::session::percent;

    #[test]
    fn percent_rounds_and_clamps() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(9, 3), 100);
        assert_eq!(percent(1, 200), 1);
        assert_eq!(percent(1, 201), 0);
    }
}
