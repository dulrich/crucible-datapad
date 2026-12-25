//! Tap dispatch: the view-specific tap handlers and Settings changes.

use crate::away;
use crate::coalesce;
use crate::config::AwayMode;
use crate::event_loop::After;
use crate::logf;
use crate::net;
use crate::sched::Wave;
use crate::session::shelf::browse_view;
use crate::session::{Draw, NetCmd, Req, Resume, Session};
use crate::view::{is_stale, Origin, View};
use feeds::models::{BookSort, BOOK_QUERY_CHARS};
use std::time::Instant;
use ui::{QueueId, Setting, Target};

/// What a tap redraws: nothing, the whole frame (with its wave, and whether it turned a page), the
/// reader-controls overlay, or only the search rects. `on_tap` maps it to a [`Draw`] in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Redraw {
    None,
    Whole { wave: Wave, turned: bool },
    Overlay,
    Search,
}

impl Redraw {
    /// A navigation redraw: the whole frame on the nav wave, no page turned.
    const NAV: Redraw = Redraw::Whole {
        wave: Wave::Nav,
        turned: false,
    };

    /// A navigation redraw on `wave`; none when the handler produced no wave.
    fn nav(wave: Option<Wave>) -> Redraw {
        wave.map_or(Redraw::None, |wave| Redraw::Whole {
            wave,
            turned: false,
        })
    }
}

/// A page-turn drain: folds the already-queued turns of the session into `(net delta, turns)`.
trait Drain: FnOnce(&Session, i32) -> (i32, usize) {}
impl<F: FnOnce(&Session, i32) -> (i32, usize)> Drain for F {}

/// The tap being dispatched: its target, when the finger came down, the time, the request being
/// built and the page-turn drain.
struct Tap<'a, D> {
    t: &'a Target,
    t_down: Instant,
    now: u64,
    req: &'a mut Req,
    drain: D,
}

/// Where a reader exit goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leave {
    /// Home: the dashboard.
    Home,
    /// List: the list the reader was opened from, at the page holding it.
    List,
    /// Back: the view it was opened from.
    Back,
}

impl Session {
    /// The queue tab cell holding the touch point: the `Target::Queue` cells of the topmost row of
    /// them (the tab strip sits above the footer `open list` button, which is also a `Queue`
    /// target and must never qualify).
    pub fn tab_cell_hit(frame: Option<&ui::Frame>, x: i32, y: i32) -> Option<QueueId> {
        let f = frame?;
        let top = f
            .targets
            .iter()
            .filter(|(_, t)| matches!(t, Target::Queue(_)))
            .map(|(r, _)| r.y)
            .min()?;
        f.targets.iter().find_map(|(r, t)| match t {
            Target::Queue(q) if r.y == top && r.contains(x, y) => Some(*q),
            _ => None,
        })
    }

    /// A whole-frame send completed its submission (`submitted`): a pending tab select becomes
    /// the last sent frame's select; a failed submission, or a whole send with no pending
    /// select, leaves none.
    pub fn whole_sent(&mut self, submitted: bool) {
        let p = self.select_pending.take();
        self.select_sent = if submitted { p } else { None };
    }

    /// Another whole-sized send (away, overlay, scheduler tick) replaced the select frame.
    pub fn whole_replaced(&mut self) {
        self.select_sent = None;
    }

    /// A tap or swipe resolved to `target` (touched down at `t_down`). A page turn calls
    /// `drain(self, first)` to fold the already-queued turns: it returns `(net delta, turns)`.
    /// The targets every view treats alike go first ([`Session::tap_any`]); the rest dispatch on
    /// the view, then the target.
    #[cfg(test)]
    pub fn on_tap(
        &mut self,
        target: Option<&Target>,
        t_down: Instant,
        now: u64,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Req {
        self.on_tap_keys(target, t_down, now, drain, |_| Vec::new())
    }

    /// [`Session::on_tap`] with a search-key drain: a key handled in the search view calls
    /// `keys(self)` to fold the already-queued key taps, applied in order behind it.
    #[cfg(test)]
    pub fn on_tap_keys(
        &mut self,
        target: Option<&Target>,
        t_down: Instant,
        now: u64,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
        keys: impl FnOnce(&Session) -> Vec<Target>,
    ) -> Req {
        self.on_tap_at(target, None, t_down, now, drain, keys)
    }

    /// [`Session::on_tap_keys`] with the queue tab cell the touch point lies in (`in_tab`, from
    /// [`tab_cell_hit`]; `None` for a swipe or a touch outside the strip).
    pub fn on_tap_at(
        &mut self,
        target: Option<&Target>,
        in_tab: Option<QueueId>,
        t_down: Instant,
        now: u64,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
        keys: impl FnOnce(&Session) -> Vec<Target>,
    ) -> Req {
        let mut req = Req::default();
        // A touch that went down before a show or hide redraw finished never reaches a target: it
        // could land on a control that was not on screen when the finger came down. This runs
        // before `tap_any`; the exit hold is not a tap and never comes here.
        if is_stale(self.overlay_quiet, t_down) {
            logf!("tap: dropped (touched during the controls redraw)");
            return req;
        }
        // A tap touched down before the frame it would hit was sent was aimed at the frame
        // before: dropped, never re-resolved. In search, keys stay live across search redraws.
        let search_stale = matches!(self.view, View::Search { .. })
            && !target.is_some_and(coalesce::is_key)
            && is_stale(self.search_quiet, t_down);
        // Exception: a second tap in the tab cell the last sent frame just selected opens its
        // list (consumed once; a third stale tap gets none).
        let second = match target {
            Some(Target::Queue(q)) => {
                matches!(self.view, View::Dashboard)
                    && in_tab == Some(*q)
                    && self.select_sent == Some(*q)
            }
            _ => false,
        };
        if second && is_stale(self.nav_quiet, t_down) {
            logf!("tap: second tap on the just-selected tab");
        } else if is_stale(self.nav_quiet, t_down) || search_stale {
            logf!("tap: dropped (touched before its frame)");
            return req;
        }
        self.select_sent = None;
        self.select_pending = None;
        // Any tap abandons a pending uncached open (a row tap below may set a new one).
        let abandoned = self.pending.take();
        self.pending_nav = None;
        let abandoned_book = self.pending_book.take();
        // While the reader controls are shown a page turn is unreachable: it only hides them.
        let hide = Target::HideControls;
        let target = match target {
            Some(Target::PrevPage | Target::NextPage) if self.controls_shown() => Some(&hide),
            t => t,
        };
        let home = matches!(target, Some(Target::Home)) && !matches!(self.view, View::Dashboard);
        let mut redraw = match target {
            Some(t) => match self.tap_any(t, now, &mut req) {
                Some(d) => d,
                None => {
                    let k = Tap {
                        t,
                        t_down,
                        now,
                        req: &mut req,
                        drain,
                    };
                    match &self.view {
                        View::Dashboard => self.tap_dashboard(k),
                        View::Item { .. } => self.tap_item(k),
                        View::Book { .. } => self.tap_book(k),
                        View::Search { .. } => self.tap_search(k.t, keys),
                        View::Toc { .. } => self.tap_toc(k),
                        View::Note { .. } => self.tap_note(k),
                        View::Index { .. } | View::Settings { .. } => self.tap_paged(k),
                        View::Shelf { .. } => self.tap_shelf(k),
                        View::Browse { .. } => self.tap_browse(k),
                    }
                }
            },
            None => Redraw::None,
        };
        let abandoned_row = abandoned.is_some() && self.pending.is_none()
            || abandoned_book.is_some()
                && self.pending_book.is_none()
                && matches!(self.view, View::Browse { .. });
        if redraw == Redraw::None && abandoned_row {
            redraw = Redraw::NAV; // clear the abandoned row's busy state
        }
        if matches!(self.view, View::Book { .. }) {
            self.book_hints(&mut req);
        }
        match redraw {
            Redraw::None => {}
            Redraw::Overlay => req.draws.push(Draw::Overlay),
            Redraw::Search => req.draws.push(Draw::Search),
            Redraw::Whole { wave, turned } => req.draws.push(Draw::Whole {
                wave,
                turned,
                prefetch_index: true,
            }),
        }
        // Home onto the dashboard (a list, an item or a book: every path lands here): on power, refresh
        // when stale. The dashboard is redrawn whole anyway, so no Busy partial is requested.
        self.sync_browse(&mut req);
        if home && matches!(self.view, View::Dashboard) {
            let whole = req.draws.iter().any(|d| matches!(d, Draw::Whole { .. }));
            self.home_landed(now, &mut req, whole);
        }
        req
    }

    /// The targets that mean the same in whatever view they are tapped (controls, rows, the exit
    /// intents): `None` = a per-view target. A control whose value is refused draws nothing.
    fn tap_any(&mut self, t: &Target, now: u64, req: &mut Req) -> Option<Redraw> {
        Some(match t {
            Target::Card(c) if !self.card_needs_refresh(c, now) => Redraw::None,
            Target::Card(_) | Target::Refresh => {
                self.start_refresh(req, true);
                self.sched.refreshed(now);
                Redraw::None
            }
            Target::Light(i) if *i <= 2 => {
                self.light.select(self.fx.as_mut(), *i);
                self.persist();
                Redraw::NAV
            }
            Target::AwayMode(i) if AwayMode::from_index(*i).is_some() => {
                self.away_mode = AwayMode::from_index(*i);
                logf!(
                    "away mode: {:?} (segment {})",
                    self.effective_mode(),
                    self.effective_mode().index()
                );
                self.persist();
                Redraw::NAV
            }
            Target::Light(_) | Target::AwayMode(_) => Redraw::None,
            // A Settings tab button: view state only (no setting changes, nothing saved).
            Target::SettingsTab(tab) if matches!(self.view, View::Settings { .. }) => {
                if let View::Settings { tab: shown, .. } = &mut self.view {
                    *shown = *tab;
                }
                self.settings_tab = *tab;
                Redraw::NAV
            }
            Target::SettingsTab(_) => Redraw::None,
            Target::Rotate => Redraw::nav(Some(self.rotate())),
            // The strip's magnifier (dashboard) or a list's page label opens search. From an
            // online list the search returns to the Shelf, so views never nest without bound.
            Target::Search
                if matches!(
                    self.view,
                    View::Dashboard | View::Index { .. } | View::Shelf { .. } | View::Browse { .. }
                ) =>
            {
                let from = match &self.view {
                    View::Browse { .. } => View::Shelf { page: 0 },
                    v => v.clone(),
                };
                self.open_search(from);
                Redraw::NAV
            }
            Target::Set(s) => Redraw::nav(self.apply(*s)),
            Target::ReadingRow(id) => Redraw::nav(self.open_row(id, req)),
            // A browsed row opens through its list entry ([`Session::tap_browse`]).
            Target::OpenBook(id) if !matches!(self.view, View::Browse { .. }) => {
                Redraw::nav(self.open_book(id, req))
            }
            Target::Book(path) => {
                // The event loop ends the session; `run` opens the book after the restore.
                logf!("bookshelf: open requested {path}");
                self.after = After::OpenBook(path.clone());
                Redraw::None
            }
            Target::Exit => {
                // Settings' `Exit Datapad`: the event loop ends the session like the exit hold.
                logf!("exit button");
                self.after = After::Exit;
                Redraw::None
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
                Redraw::None
            }
            _ => return None,
        })
    }

    /// A Settings control: set, persist, and the wave to redraw with. Orientation rotates (the
    /// orientation in force is no change and draws nothing).
    fn apply(&mut self, s: Setting) -> Option<Wave> {
        match s {
            Setting::Orientation(o) => {
                return (o != self.orientation).then(|| self.rotate());
            }
            Setting::ReaderSize(v) => {
                self.hold();
                self.prefs.reader_size = Some(v.index());
                self.drop_layouts();
            }
            Setting::Density(v) => self.prefs.density = Some(v.index()),
            Setting::Refresh(min) => {
                self.prefs.refresh_min = Some(min);
                self.sched.set_refresh_secs(self.sched_refresh_secs());
            }
            // In force at once: the tick reads the pref.
            Setting::AutoAway(min) => self.prefs.auto_away_min = Some(min),
            Setting::Suspend(on) => self.prefs.suspend = Some(on),
            Setting::BurnStyle(v) => self.prefs.burn_style = Some(v.index()),
            // Stored and shown; a prev/next step on an item or book follows it.
            Setting::AfterNav(v) => self.prefs.after_nav = Some(v.index()),
            // Read by the next away frame's selection and draw; the rotation cursor is untouched.
            Setting::QuoteSize(v) => self.prefs.quote_size = Some(v.index()),
            // Toggle the shown set; refused (nothing drawn or saved) when it would leave none or
            // exceed the cap. The cursor is untouched; the next away frame reads the selection.
            Setting::QuoteSet(i) => {
                let sets = away::cached_sets(&self.cache);
                let saved = self.prefs.quote_sets();
                let rows = away::set_rows(&saved, &sets);
                let (id, _, _) = rows.get(usize::from(i))?;
                self.prefs.quote_sets = Some(away::toggled_sets(&saved, &sets, id)?);
            }
            // Persisted only: the running session keeps the mode it launched with.
            Setting::UsbMode(m) => self.prefs.usb_mode = Some(m),
            // One step of the selected preset's level; a refused step draws and saves nothing.
            Setting::LightStep(d) => {
                if !self.light.step(self.fx.as_mut(), d) {
                    return None;
                }
                self.prefs.light_levels = Some(self.light.levels());
            }
        }
        self.persist();
        Some(Wave::Nav)
    }

    /// The dashboard: a queue tab selects it, the selected one opens its list.
    fn tap_dashboard<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        let (t, now) = (k.t, k.now);
        let Target::Queue(q) = t else {
            return self.tap_paged(k);
        };
        if *q == self.queue_tab {
            // The selected tab (or its "open list" affordance) opens the list.
            if *q == QueueId::Bookshelf {
                self.request_shelf();
                self.go(View::Shelf { page: 0 });
                return Redraw::NAV;
            }
            // A reading queue reopens on the page of its last-viewed top row (layout only);
            // an unlisted or absent memo lands on page 1.
            let memo = self
                .list_top
                .iter()
                .find(|(m, _)| m == q)
                .map(|(_, id)| id.clone());
            let page = memo.map_or(0, |id| self.index_page_of(*q, &id, 0, now));
            self.go(View::Index { queue: *q, page });
        } else {
            self.queue_tab = *q;
            self.select_pending = Some(*q);
        }
        Redraw::NAV
    }

    /// The search view: a key edits the query and a page tap or swipe turns the results page; both
    /// redraw only the search rects (a gray partial, [`Draw::Search`]) and are not subject to the
    /// page-turn quiet window. The rest (Home, Back, Settings) is the view's navigation.
    fn tap_search(&mut self, t: &Target, keys: impl FnOnce(&Session) -> Vec<Target>) -> Redraw {
        if coalesce::is_key(t) {
            let before = self.search_state();
            self.search_key(t);
            // The queued keys are edits applied in order; one redraw when the query or the page
            // ended different from where the batch started.
            for k in keys(self) {
                self.search_key(&k);
            }
            return if self.search_state() != before {
                Redraw::Search
            } else {
                Redraw::None
            };
        }
        if let Some(p) = self.view.turned_page(t, self.pages()) {
            self.view.set_page(p);
            return Redraw::Search;
        }
        if *t == Target::SearchLibrary {
            return self.search_library();
        }
        self.tap_navigate(t)
    }

    /// The Library key: the typed query on the exporter (nothing is sent for a blank one).
    fn search_library(&mut self) -> Redraw {
        let View::Search { query, .. } = &self.view else {
            return Redraw::None;
        };
        if query.trim().is_empty() {
            return Redraw::None;
        }
        let q: String = query.chars().take(BOOK_QUERY_CHARS).collect();
        self.go(browse_view(None, q, self.view.clone()));
        Redraw::NAV
    }

    /// The Shelf: the local list, or an online list.
    fn tap_shelf<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        match k.t {
            Target::LocalBooks => self.go(View::Index {
                queue: QueueId::Bookshelf,
                page: self.shelf_page,
            }),
            Target::Collection(c) => {
                self.go(browse_view(c.clone(), String::new(), self.view.clone()))
            }
            _ => return self.tap_paged(k),
        }
        Redraw::NAV
    }

    /// An online list: sort, letters, pages by offset, rows, the error notice.
    fn tap_browse<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        match k.t {
            Target::OpenBook(id) => Redraw::nav(self.open_browsed(id, k.req)),
            Target::Sort(i) => {
                let to = if *i == 0 {
                    BookSort::Author
                } else {
                    BookSort::Title
                };
                match &mut self.view {
                    View::Browse {
                        sort,
                        offset,
                        letters,
                        ..
                    } if *sort != to => {
                        (*sort, *offset, *letters) = (to, 0, false);
                        Redraw::NAV
                    }
                    _ => Redraw::None,
                }
            }
            Target::Letters => match &mut self.view {
                View::Browse { letters, .. } => {
                    *letters = !*letters;
                    Redraw::NAV
                }
                _ => Redraw::None,
            },
            Target::Letter(c) => {
                let to = self.letter_offset(*c);
                match (to, &mut self.view) {
                    (
                        Some(to),
                        View::Browse {
                            offset, letters, ..
                        },
                    ) => {
                        (*offset, *letters) = (to, false);
                        Redraw::NAV
                    }
                    _ => Redraw::None,
                }
            }
            Target::Retry => {
                self.browse.retry();
                Redraw::NAV
            }
            Target::PrevPage | Target::NextPage => {
                if is_stale(self.turn_quiet, k.t_down) {
                    logf!("page turn: dropped (touched during redraw)");
                    return Redraw::None;
                }
                if !self.turn_browse(*k.t == Target::NextPage) {
                    return Redraw::None;
                }
                Redraw::Whole {
                    wave: self.policy.page_turn(),
                    turned: true,
                }
            }
            _ => self.tap_navigate(k.t),
        }
    }

    /// Leave the open item or book for `to`: store its anchor (a book is also closed and the
    /// Bookshelf rows rebuilt, so a list resolved after it sees the book moved to the top), then
    /// follow the `Origin` the reader was opened from.
    ///
    /// The two orders the exit used to be written in (a book's Back computed its target view before
    /// `close_book(); rejoin()`, List after) are equivalent: `View::navigate` reads only the view,
    /// which neither call touches, and a book's Back target is the raw origin page. Everything that
    /// reads the rebuilt rows (the Bookshelf page of a List) runs after them, as before.
    fn leave_reader(&mut self, to: Leave, now: u64) -> Redraw {
        let (is_book, id, origin, queue) = match &self.view {
            View::Item {
                item,
                origin,
                queue,
                ..
            } => (false, item.id.clone(), *origin, *queue),
            View::Book { id, origin, .. } => (true, id.clone(), *origin, QueueId::Bookshelf),
            _ => return Redraw::None,
        };
        self.leave_reading();
        if is_book {
            self.close_book();
            // Opening moved the book to the top of the shelf: resolve its row now.
            self.rejoin();
        }
        if to == Leave::Home {
            self.go(View::Dashboard);
            return Redraw::NAV;
        }
        if origin == Origin::Search {
            self.back_to_search();
            return Redraw::NAV;
        }
        if origin == Origin::Browse {
            let to = self.browse.last.clone();
            self.go(to.unwrap_or(View::Shelf { page: 0 }));
            return Redraw::NAV;
        }
        let page = match (to, origin, is_book) {
            (Leave::Back, Origin::Dashboard | Origin::Search | Origin::Browse, _) => {
                self.go(View::Dashboard);
                return Redraw::NAV;
            }
            // The item last shown may sit on another index page than the one it was opened from
            // (next/prev), so find its page in the queue's current index.
            (Leave::Back, Origin::Index(from), false) => self.index_page_of(queue, &id, from, now),
            (Leave::Back, Origin::Index(from), true) => from,
            (_, _, true) => {
                ui::bookshelf_index_page_of(&self.fonts, &self.books, self.orientation, &id)
                    .unwrap_or_else(|| match origin {
                        Origin::Dashboard | Origin::Search | Origin::Browse => 0,
                        Origin::Index(p) => {
                            p.min(self.index_frame(QueueId::Bookshelf, 0, 0).pages.max(1) - 1)
                        }
                    })
            }
            (_, _, false) => {
                let from = match origin {
                    Origin::Dashboard | Origin::Search | Origin::Browse => 0,
                    Origin::Index(p) => p,
                };
                self.list_page_of(queue, &id, from, now)
            }
        };
        self.go(View::Index { queue, page });
        Redraw::NAV
    }

    /// An open item: its read mark and Back (to the page of the queue's index that holds it).
    fn tap_item<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        let (t, now) = (k.t, k.now);
        match t {
            Target::ShowControls | Target::HideControls => return self.set_controls(t),
            Target::Home => return self.leave_reader(Leave::Home, now),
            Target::List => return self.leave_reader(Leave::List, now),
            Target::Back => return self.leave_reader(Leave::Back, now),
            Target::MarkRead => {
                let View::Item { item, .. } = &self.view else {
                    return Redraw::None;
                };
                let mut o = net::lock(&self.outbox);
                let m = o.toggle(&item.id);
                let t = Instant::now();
                match o.save() {
                    Ok(()) => logf!("outbox saved in {} ms", t.elapsed().as_millis()),
                    Err(e) => logf!("outbox save: {e}"),
                }
                drop(o);
                logf!("mark-read {}: {m}", item.id);
                k.req.net.push(NetCmd::OutboxChanged);
            }
            _ => return self.tap_paged(k),
        }
        Redraw::NAV
    }

    /// An open book: section steps, contents, a note reference, Back (closing it) and page turns
    /// across sections.
    fn tap_book<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        let (t, t_down, now, drain) = (k.t, k.t_down, k.now, k.drain);
        let View::Book { section, .. } = &self.view else {
            return Redraw::None;
        };
        let section = *section;
        match t {
            Target::ShowControls | Target::HideControls => return self.set_controls(t),
            Target::Home => return self.leave_reader(Leave::Home, now),
            Target::List => return self.leave_reader(Leave::List, now),
            Target::Back => return self.leave_reader(Leave::Back, now),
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
                    Some(sec) if self.set_section(sec, None, 0) => {
                        self.policy.view_changed();
                        self.controls = self.prefs.after_nav().shows_controls();
                    }
                    _ => {
                        logf!("book nav: no such section");
                        return Redraw::None;
                    }
                }
            }
            Target::Toc => {
                self.controls = false;
                self.go(View::Toc {
                    page: 0,
                    from: Box::new(self.view.clone()),
                });
            }
            Target::Note(id) => return self.open_note(id),
            _ => {
                return match coalesce::turn_of(t) {
                    Some(_) if is_stale(self.turn_quiet, t_down) => {
                        logf!("page turn: dropped (touched during redraw)");
                        Redraw::None
                    }
                    Some(first) => self
                        .book_turn(first, drain)
                        .map_or(Redraw::None, |wave| Redraw::Whole { wave, turned: true }),
                    None => self.tap_navigate(t),
                };
            }
        }
        Redraw::NAV
    }

    /// The book's contents: an entry jumps to its anchor.
    fn tap_toc<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        let Target::TocEntry(n) = k.t else {
            return self.tap_paged(k);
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
            return Redraw::None;
        };
        self.controls = false;
        self.resume = Some(Resume {
            section,
            block,
            char,
        });
        self.go(v);
        Redraw::NAV
    }

    /// A footnote: a note reference inside it follows that note.
    fn tap_note<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        match k.t {
            Target::Note(id) => self.open_note(id),
            _ => self.tap_paged(k),
        }
    }

    /// Open footnote `id` of the open book over the current view (Back returns to it).
    fn open_note(&mut self, id: &str) -> Redraw {
        if !self
            .open_book_src()
            .is_some_and(|b| b.book.notes.iter().any(|x| x.id == id))
        {
            logf!("note {id}: not in the book");
            return Redraw::None;
        }
        self.go(View::Note {
            id: id.to_string(),
            page: 0,
            from: Box::new(self.view.clone()),
        });
        Redraw::NAV
    }

    /// Show or hide the reader controls (a partial overlay redraw, not a navigation).
    fn set_controls(&mut self, t: &Target) -> Redraw {
        let show = *t == Target::ShowControls;
        if self.controls == show {
            return Redraw::None;
        }
        self.controls = show;
        Redraw::Overlay
    }

    /// What every view but a book does with the rest: next/prev item (the queue's neighbour),
    /// then page turns (the queued ones folded in, then one render) and navigation.
    fn tap_paged<D: Drain>(&mut self, k: Tap<'_, D>) -> Redraw {
        let Tap {
            t,
            t_down,
            now,
            req,
            drain,
        } = k;
        if let Target::PrevItem | Target::NextItem = t {
            let step = if *t == Target::PrevItem { -1 } else { 1 };
            return match self.neighbour(step, now) {
                Some(id) => {
                    let w = self.open_row(&id, req);
                    if w.is_some() {
                        // Opened now: follow the setting. Pending a fetch: keep the cause until
                        // that open lands (`on_net`) or is abandoned (the next tap).
                        if self.pending.as_deref() == Some(id.as_str()) {
                            self.pending_nav = Some(id);
                        } else {
                            self.controls = self.prefs.after_nav().shows_controls();
                        }
                    }
                    Redraw::nav(w)
                }
                None => {
                    logf!("item nav: no neighbour");
                    Redraw::None
                }
            };
        }
        match coalesce::turn_of(t) {
            Some(_) if is_stale(self.turn_quiet, t_down) => {
                logf!("page turn: dropped (touched during redraw)");
                Redraw::None
            }
            Some(first) if self.view.turned_page(t, self.pages()).is_some() => {
                let p0 = self.view.page();
                let (delta, n) = drain(self, first);
                let p = coalesce::final_page(p0, delta, self.pages());
                if n > 1 {
                    logf!("page turn: coalesced {n} -> page {p}");
                }
                if p == p0 {
                    return Redraw::None;
                }
                self.view.set_page(p);
                // Full-cadence page turns never touch the nav cadence.
                Redraw::Whole {
                    wave: self.policy.page_turn(),
                    turned: true,
                }
            }
            _ => self.tap_navigate(t),
        }
    }

    /// The view's own navigation for `t` (Settings, Back from a list or a sub-view); entering
    /// Settings leaves the reading position held.
    fn tap_navigate(&mut self, t: &Target) -> Redraw {
        let Some(mut v) = self.view.navigate(t, self.pages()) else {
            return Redraw::None;
        };
        // Settings, the contents and footnotes return to a hidden page.
        self.controls = false;
        if let View::Settings { tab, .. } = &mut v {
            // From a note or book page `navigate` picked Reading; elsewhere the last tab this session.
            if !matches!(self.view, View::Item { .. } | View::Book { .. }) {
                *tab = self.settings_tab;
            }
            self.settings_tab = *tab;
            self.leave_reading();
            self.hold();
        }
        self.go(v);
        Redraw::NAV
    }
}
