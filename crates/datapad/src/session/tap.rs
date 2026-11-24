//! Tap dispatch: the view-specific tap handlers and Settings changes.

use crate::coalesce;
use crate::config::{AwayMode, UsbMode};
use crate::event_loop::After;
use crate::logf;
use crate::net;
use crate::sched::Wave;
use crate::session::{Draw, NetCmd, Req, Resume, Session};
use crate::view::{is_stale, Origin, View};
use screen::Orientation;
use std::time::Instant;
use ui::{QueueId, Setting, Target, AUTO_AWAY_CHOICES_MIN, REFRESH_CHOICES_MIN};

/// What a tap redraws: the wave, and whether it turned a page (`None` = no redraw).
type Redraw = Option<(Wave, bool)>;

impl Session {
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
        // A touch that went down before a show or hide redraw finished never reaches a target: it
        // could land on a control that was not on screen when the finger came down. This runs
        // before `tap_any`; the exit hold is not a tap and never comes here.
        if is_stale(self.overlay_quiet, t_down) {
            logf!("tap: dropped (touched during the controls redraw)");
            return req;
        }
        self.overlay_draw = false;
        self.search_draw = false;
        // Any tap abandons a pending uncached open (a row tap below may set a new one).
        let abandoned = self.pending.take();
        self.pending_nav = None;
        self.pending_book = None;
        // While the reader controls are shown a page turn is unreachable: it only hides them.
        let hide = Target::HideControls;
        let target = match target {
            Some(Target::PrevPage | Target::NextPage) if self.controls_shown() => Some(&hide),
            t => t,
        };
        let home = matches!(target, Some(Target::Home)) && !matches!(self.view, View::Dashboard);
        let mut draw = match target {
            Some(t) => match self.tap_any(t, now, &mut req) {
                Some(d) => d,
                None => match &self.view {
                    View::Dashboard => self.tap_dashboard(t, t_down, now, &mut req, drain),
                    View::Item { .. } => self.tap_item(t, t_down, now, &mut req, drain),
                    View::Book { .. } => self.tap_book(t, t_down, drain),
                    View::Search { .. } => self.tap_search(t),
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
        if let (Some(_), true) = (draw, self.overlay_draw) {
            req.draws.push(Draw::Overlay);
        } else if let (Some(_), true) = (draw, self.search_draw) {
            req.draws.push(Draw::Search);
        } else if let Some((wave, turned)) = draw {
            req.draws.push(Draw::Whole {
                wave,
                turned,
                prefetch_index: true,
            });
        }
        // Home onto the dashboard (a list, an item or a book: every path lands here): on power, refresh
        // when stale. The dashboard is redrawn whole anyway, so the Busy partial is dropped.
        if home && matches!(self.view, View::Dashboard) {
            self.home_landed(now, &mut req);
            if req.draws.iter().any(|d| matches!(d, Draw::Whole { .. })) {
                req.draws.retain(|d| *d != Draw::Busy);
            }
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
                self.light.select(self.fx.as_mut(), self.ops.as_mut(), *i);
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
            // The strip's magnifier (dashboard) or a list's page label opens search.
            Target::Search if matches!(self.view, View::Dashboard | View::Index { .. }) => {
                self.open_search(self.view.clone());
                Some((Wave::Nav, false))
            }
            Target::Set(s) => nav(self.apply(*s)),
            Target::ReadingRow(id) => nav(self.open_row(id, req)),
            Target::OpenBook(id) => nav(self.open_book(id, req)),
            Target::Book(path) => {
                // The event loop ends the session; `run` opens the book after the restore.
                logf!("bookshelf: open requested {path}");
                self.after = After::OpenBook(path.clone());
                None
            }
            Target::Exit => {
                // Settings' `Exit Datapad`: the event loop ends the session like the exit hold.
                logf!("exit button");
                self.after = After::Exit;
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
                self.sched.set_refresh_secs(self.sched_refresh_secs());
            }
            // In force at once: the tick reads the pref.
            Setting::AutoAway(i) if usize::from(i) < AUTO_AWAY_CHOICES_MIN.len() => {
                self.prefs.auto_away_min = Some(AUTO_AWAY_CHOICES_MIN[usize::from(i)]);
            }
            Setting::Suspend(on) => self.prefs.suspend = Some(on),
            Setting::BurnStyle(i) if ui::BurnStyle::from_index(i).is_some() => {
                self.prefs.burn_style = Some(i);
            }
            // Persisted only: the running session keeps the mode it launched with.
            // Stored and shown; a prev/next step on an item or book follows it.
            Setting::AfterNav(i) if usize::from(i) < ui::AFTER_NAV.len() => {
                self.prefs.after_nav = Some(i);
            }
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
                self.request_shelf();
            }
            // A reading queue reopens on the page of its last-viewed top row (layout only);
            // an unlisted or absent memo lands on page 1. The Bookshelf reopens on its
            // last-viewed page number (the render clamps it to the page count).
            let memo = self
                .list_top
                .iter()
                .find(|(m, _)| m == q)
                .map(|(_, id)| id.clone());
            let page = match memo {
                Some(id) if *q != QueueId::Bookshelf => self.index_page_of(*q, &id, 0, now),
                _ if *q == QueueId::Bookshelf => self.shelf_page,
                _ => 0,
            };
            self.view = View::Index { queue: *q, page };
            self.policy.view_changed();
        } else {
            self.queue_tab = *q;
        }
        Some((Wave::Nav, false))
    }

    /// The search view: a key edits the query and a page tap or swipe turns the results page; both
    /// redraw only the search rects (a gray partial, [`Draw::Search`]) and are not subject to the
    /// page-turn quiet window. The rest (Home, Back, Settings) is the view's navigation.
    fn tap_search(&mut self, t: &Target) -> Redraw {
        if matches!(t, Target::Key(_) | Target::KeyBackspace | Target::KeyClear) {
            if !self.search_key(t) {
                return None;
            }
            self.search_draw = true;
            return Some((Wave::Nav, false));
        }
        if let Some(p) = self.view.turned_page(t, self.pages()) {
            self.view.set_page(p);
            self.search_draw = true;
            return Some((Wave::Nav, false));
        }
        self.tap_navigate(t)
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
            Target::ShowControls | Target::HideControls => return self.set_controls(t),
            Target::Home => {
                self.leave_reading();
                self.view = View::Dashboard;
                self.policy.view_changed();
            }
            Target::List => {
                let (id, origin, queue) = (item.id.clone(), *origin, *queue);
                let from = match origin {
                    Origin::Dashboard | Origin::Search => 0,
                    Origin::Index(p) => p,
                };
                self.leave_reading();
                if origin == Origin::Search {
                    self.back_to_search();
                } else {
                    self.view = View::Index {
                        queue,
                        page: self.list_page_of(queue, &id, from, now),
                    };
                    self.policy.view_changed();
                }
            }
            Target::MarkRead => {
                let mut o = net::lock(&self.outbox);
                let m = o.toggle(&item.id);
                let t = Instant::now();
                match o.save() {
                    Ok(()) => logf!("outbox saved in {} ms", t.elapsed().as_millis()),
                    Err(e) => logf!("outbox save: {e}"),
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
                match origin {
                    Origin::Search => self.back_to_search(),
                    Origin::Dashboard => {
                        self.view = View::Dashboard;
                        self.policy.view_changed();
                    }
                    Origin::Index(from) => {
                        self.view = View::Index {
                            queue,
                            page: self.index_page_of(queue, &id, from, now),
                        };
                        self.policy.view_changed();
                    }
                }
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
        let View::Book {
            section,
            id,
            origin,
            ..
        } = &self.view
        else {
            return None;
        };
        let (section, book_id, origin) = (*section, id.clone(), *origin);
        match t {
            Target::ShowControls | Target::HideControls => return self.set_controls(t),
            Target::Home => {
                self.leave_reading();
                self.close_book();
                self.rejoin();
                self.view = View::Dashboard;
                self.policy.view_changed();
            }
            Target::List => {
                self.leave_reading();
                self.close_book();
                // Opening moved the book to the top of the shelf: resolve its row now.
                self.rejoin();
                if origin == Origin::Search {
                    self.back_to_search();
                    return Some((Wave::Nav, false));
                }
                let page = ui::bookshelf_index_page_of(
                    &self.fonts,
                    &self.books,
                    self.orientation,
                    &book_id,
                )
                .unwrap_or_else(|| match origin {
                    Origin::Dashboard | Origin::Search => 0,
                    Origin::Index(p) => {
                        p.min(self.index_frame(QueueId::Bookshelf, 0, 0).pages.max(1) - 1)
                    }
                });
                self.view = View::Index {
                    queue: QueueId::Bookshelf,
                    page,
                };
                self.policy.view_changed();
            }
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
                        self.controls = self.prefs.after_nav_preset() == 0;
                    }
                    _ => {
                        logf!("book nav: no such section");
                        return None;
                    }
                }
            }
            Target::Toc => {
                self.controls = false;
                self.view = View::Toc {
                    page: 0,
                    from: Box::new(self.view.clone()),
                };
                self.policy.view_changed();
            }
            Target::Note(id) => return self.open_note(id),
            Target::Back => {
                self.leave_reading();
                if origin == Origin::Search {
                    self.close_book();
                    self.rejoin();
                    self.back_to_search();
                    return Some((Wave::Nav, false));
                }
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
        self.controls = false;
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

    /// Show or hide the reader controls (a partial overlay redraw, not a navigation).
    fn set_controls(&mut self, t: &Target) -> Redraw {
        let show = *t == Target::ShowControls;
        if self.controls == show {
            return None;
        }
        self.controls = show;
        self.overlay_draw = true;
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
                Some(id) => {
                    let w = self.open_row(&id, req);
                    if w.is_some() {
                        // Opened now: follow the setting. Pending a fetch: keep the cause until
                        // that open lands (`on_net`) or is abandoned (the next tap).
                        if self.pending.as_deref() == Some(id.as_str()) {
                            self.pending_nav = Some(id);
                        } else {
                            self.controls = self.prefs.after_nav_preset() == 0;
                        }
                    }
                    w.map(|w| (w, false))
                }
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
        // Settings, the contents and footnotes return to a hidden page.
        self.controls = false;
        if matches!(v, View::Settings { .. }) {
            self.leave_reading();
            self.hold();
        }
        self.view = v;
        self.policy.view_changed();
        Some((Wave::Nav, false))
    }
}
