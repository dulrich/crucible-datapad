//! Views and navigation: the [`View`] state machine, the one gesture→target resolution and the
//! stale-touch rule shared by the tap/swipe path and the page-turn coalescing drain.

use std::time::Instant;

use feeds::models::BookSort;
use ui::{Frame, QueueId, ReadingItem, SettingsTab, Target};

use crate::coalesce;
use crate::input::{Dir, Gesture};

/// Where an item was opened from, which Back returns to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A dashboard queue row: Back returns to the dashboard.
    Dashboard,
    /// An index page: Back returns to that queue's index (re-found when next/prev moved).
    Index(usize),
    /// The search view: Back and `list` return to it at the query and page the session keeps
    /// (`Session::search`), so it carries nothing itself.
    Search,
    /// An online book list: Back and `list` return to the Browse view the session keeps.
    Browse,
}

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Dashboard,
    Index {
        queue: QueueId,
        page: usize,
    },
    /// `origin` is where the item was opened from (Back returns there; next/prev keeps it, and
    /// the session recomputes an index origin's page); `queue` is the queue it was opened from.
    Item {
        item: Box<ReadingItem>,
        page: usize,
        origin: Origin,
        queue: QueueId,
    },
    /// Settings, opened from the dashboard, an item or a book; Back returns to `from` exactly.
    Settings {
        from: Box<View>,
        /// The shown tab (memory only; never saved).
        tab: SettingsTab,
    },
    /// An open book at `section`, `page` of that section's layout; `origin` is where it was
    /// opened from (the Bookshelf index page, or the dashboard tab). `rev` is the revision read.
    Book {
        id: String,
        rev: String,
        section: u32,
        page: usize,
        origin: Origin,
    },
    /// The book's table of contents (a paged list); Back returns to `from` (the book view).
    Toc {
        page: usize,
        from: Box<View>,
    },
    /// A footnote body (`id` in `Book.notes`); Back returns to `from` exactly (a book view, or
    /// the note a note-reference inside a footnote was followed from).
    Note {
        id: String,
        page: usize,
        from: Box<View>,
    },
    /// The search view: the query typed, the results page, and the view it was opened from (the
    /// dashboard or a list; Back returns there, Home goes to the dashboard).
    Search {
        query: String,
        page: usize,
        from: Box<View>,
    },
    /// The Bookshelf's first page: the local books, all books and the collections (offline).
    Shelf {
        page: usize,
    },
    /// A list of the exporter's books (online): `collection` (`None` = all) and `q` filter it,
    /// `offset` is the list offset of the top row, `letters` shows the letter page instead of the
    /// rows, and `from` is where `list` returns (the Shelf, or the search it came from).
    Browse {
        collection: Option<feeds::models::Collection>,
        sort: BookSort,
        q: String,
        offset: u32,
        letters: bool,
        from: Box<View>,
    },
}

impl View {
    /// The current page of a paged view.
    pub fn page(&self) -> usize {
        match self {
            View::Index { page, .. }
            | View::Item { page, .. }
            | View::Book { page, .. }
            | View::Toc { page, .. }
            | View::Search { page, .. }
            | View::Shelf { page }
            | View::Note { page, .. } => *page,
            View::Dashboard | View::Settings { .. } | View::Browse { .. } => 0,
        }
    }

    /// The reading view underneath Settings, contents and footnote sub-views (the view itself
    /// otherwise): where the reading position lives.
    pub fn base(&self) -> &View {
        match self {
            View::Settings { from, .. } | View::Toc { from, .. } | View::Note { from, .. } => {
                from.base()
            }
            v => v,
        }
    }

    /// Move the view to `page` (the dashboard and Settings have none).
    pub fn set_page(&mut self, to: usize) {
        match self {
            View::Index { page, .. }
            | View::Item { page, .. }
            | View::Book { page, .. }
            | View::Toc { page, .. }
            | View::Search { page, .. }
            | View::Shelf { page }
            | View::Note { page, .. } => *page = to,
            View::Dashboard | View::Settings { .. } | View::Browse { .. } => {}
        }
    }

    /// Move a book view to `section`, `page` (any other view unchanged).
    pub fn set_section(&mut self, to: u32, at: usize) {
        if let View::Book { section, page, .. } = self {
            (*section, *page) = (to, at);
        }
    }

    /// Reset to page 0 (pagination changes with orientation); sub-views reset the view they
    /// return to.
    pub fn first_page(&mut self) {
        if let View::Settings { from, .. }
        | View::Toc { from, .. }
        | View::Note { from, .. }
        | View::Browse { from, .. } = self
        {
            from.first_page();
        }
        self.set_page(0);
    }

    /// Clamp a paged view's page to the rendered page count (other views unchanged).
    pub fn clamp_page(&mut self, pages: usize) {
        if self.paged() {
            self.set_page(self.page().min(pages.max(1) - 1));
        }
    }

    /// The page a turn target moves to, if the turn is possible (`None` = clamped or not a turn).
    pub fn turned_page(&self, target: &Target, pages: usize) -> Option<usize> {
        let last = pages.max(1) - 1;
        if !self.paged() {
            return None;
        }
        let page = self.page();
        match target {
            Target::PrevPage if page > 0 => Some(page - 1),
            Target::NextPage if page < last => Some(page + 1),
            _ => None,
        }
    }

    /// What a tap on `target` does to the view; `None` = not a navigation. A dashboard
    /// `Queue(q)` here is the "open list" action (the session decides tab select vs open).
    pub fn navigate(&self, target: &Target, pages: usize) -> Option<View> {
        match (self, target) {
            (View::Dashboard, Target::Queue(q)) => Some(View::Index { queue: *q, page: 0 }),
            (
                View::Dashboard
                | View::Index { .. }
                | View::Item { .. }
                | View::Book { .. }
                | View::Search { .. }
                | View::Shelf { .. }
                | View::Browse { .. },
                Target::Settings,
            ) => Some(View::Settings {
                from: Box::new(self.clone()),
                // A note or book page opens on Reading; elsewhere the session swaps in its memo.
                tab: if matches!(self, View::Item { .. } | View::Book { .. }) {
                    SettingsTab::Reading
                } else {
                    SettingsTab::System
                },
            }),
            (
                View::Settings { from, .. } | View::Toc { from, .. } | View::Note { from, .. },
                Target::Back,
            ) => Some((**from).clone()),
            // The search view's Back returns to where it was opened; Home goes to the dashboard.
            (View::Search { from, .. }, Target::Back) => Some((**from).clone()),
            (View::Search { .. }, Target::Home) => Some(View::Dashboard),
            (View::Shelf { .. }, Target::Back | Target::Home) => Some(View::Dashboard),
            (View::Browse { .. }, Target::Home) => Some(View::Dashboard),
            (View::Browse { from, .. }, Target::List | Target::Back) => Some((**from).clone()),
            (
                View::Index {
                    queue: QueueId::Bookshelf,
                    ..
                },
                Target::List,
            ) => Some(View::Shelf { page: 0 }),
            // A search origin is resolved by the session (it keeps the query and page).
            (
                View::Book {
                    origin: Origin::Search | Origin::Browse,
                    ..
                }
                | View::Item {
                    origin: Origin::Search,
                    ..
                },
                Target::Back,
            ) => None,
            (View::Book { origin, .. }, Target::Back) => Some(match origin {
                Origin::Dashboard | Origin::Search | Origin::Browse => View::Dashboard,
                Origin::Index(page) => View::Index {
                    queue: QueueId::Bookshelf,
                    page: *page,
                },
            }),
            // `Home` on a list (the strip's home icon) goes to the dashboard like Back.
            (View::Index { .. }, Target::Back | Target::Home) => Some(View::Dashboard),
            (View::Item { origin, queue, .. }, Target::Back) => Some(match origin {
                Origin::Dashboard | Origin::Search | Origin::Browse => View::Dashboard,
                Origin::Index(page) => View::Index {
                    queue: *queue,
                    page: *page,
                },
            }),
            (
                View::Index { .. }
                | View::Item { .. }
                | View::Book { .. }
                | View::Toc { .. }
                | View::Search { .. }
                | View::Shelf { .. }
                | View::Note { .. },
                Target::PrevPage | Target::NextPage,
            ) => self.turned_page(target, pages).map(|p| {
                let mut v = self.clone();
                v.set_page(p);
                v
            }),
            _ => None,
        }
    }

    fn paged(&self) -> bool {
        matches!(
            self,
            View::Index { .. }
                | View::Item { .. }
                | View::Book { .. }
                | View::Toc { .. }
                | View::Search { .. }
                | View::Shelf { .. }
                | View::Browse { .. }
                | View::Note { .. }
        )
    }
}

/// Where a (coalesced) page-turn batch lands in a book: this section's page, or a page of the
/// adjacent section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookTurn {
    /// Stay in the section at this page.
    Page(usize),
    /// The next section, at this page (the caller clamps it to that section's last page).
    Next(usize),
    /// The previous section, this many pages before its end (0 = its last page; the caller
    /// clamps it to that section's first page).
    Prev(usize),
}

/// The destination of a net `delta` pages from `page` of a section of `pages` pages, with
/// `has_prev`/`has_next` neighbours. A batch crosses at most one section boundary: the overshoot
/// past the edge counts into the adjacent section (forward: 1 over = its page 0; backward: 1 under
/// = its last page), and anything beyond that section is clamped by the caller. With no
/// neighbour the page clamps at the book's edge. `delta == 0` stays.
pub fn book_turn(
    page: usize,
    delta: i32,
    pages: usize,
    has_prev: bool,
    has_next: bool,
) -> BookTurn {
    let last = pages.max(1) as i64 - 1;
    let to = page as i64 + i64::from(delta);
    if to > last && has_next {
        BookTurn::Next((to - last - 1) as usize)
    } else if to < 0 && has_prev {
        BookTurn::Prev((-to - 1) as usize)
    } else {
        BookTurn::Page(to.clamp(0, last) as usize)
    }
}

/// The one gesture→target resolution: a tap hits the frame's targets; a swipe maps to a page turn
/// (index and item views only) and never activates the target under its start.
/// While the reader `shown` controls are up, a swipe only hides them (it turns no page).
pub fn resolve(view: &View, frame: Option<&Frame>, shown: bool, g: Gesture) -> Option<Target> {
    match g {
        Gesture::Tap(x, y) => frame.and_then(|f| ui::hit_test(f, x, y)),
        Gesture::Swipe(_) if shown && view.paged() => Some(Target::HideControls),
        Gesture::Swipe(Dir::Left) if view.paged() => Some(Target::NextPage),
        Gesture::Swipe(Dir::Right) if view.paged() => Some(Target::PrevPage),
        _ => None,
    }
}

/// The stale-touch rule: page input touched down before the last page-turn redraw finished
/// (`quiet`) is stale (hammering the zone) and dropped rather than queued into more turns.
pub fn is_stale(quiet: Option<Instant>, at: Instant) -> bool {
    quiet.is_some_and(|q| at < q)
}

/// What one gesture drained behind a page turn means: a fresh page turn folds in, a stale one is
/// skipped, any other semantic gesture is a barrier handed back as `hold(g)`.
pub fn drain_step<T>(
    view: &View,
    frame: Option<&Frame>,
    shown: bool,
    quiet: Option<Instant>,
    g: Option<Gesture>,
    at: Instant,
    hold: impl FnOnce(Gesture) -> T,
) -> coalesce::Step<T> {
    match g {
        None | Some(Gesture::Down(..)) => coalesce::Step::Skip,
        Some(g @ Gesture::Exit) => coalesce::Step::Barrier(hold(g)),
        Some(g) => match resolve(view, frame, shown, g)
            .as_ref()
            .and_then(coalesce::turn_of)
        {
            Some(_) if is_stale(quiet, at) => coalesce::Step::Skip,
            Some(n) => coalesce::Step::Turn(n),
            None => coalesce::Step::Barrier(hold(g)),
        },
    }
}

/// What one gesture drained behind a search key means: another key folds in (in order), a down
/// is skipped, any other semantic gesture is a barrier handed back as `hold(g)`.
pub fn key_step<T>(
    view: &View,
    frame: Option<&Frame>,
    shown: bool,
    g: Option<Gesture>,
    hold: impl FnOnce(Gesture) -> T,
) -> coalesce::KeyStep<T> {
    match g {
        None | Some(Gesture::Down(..)) => coalesce::KeyStep::Skip,
        Some(g @ (Gesture::Exit | Gesture::Swipe(_))) => coalesce::KeyStep::Barrier(hold(g)),
        Some(g) => match resolve(view, frame, shown, g) {
            Some(t) if coalesce::is_key(&t) => coalesce::KeyStep::Key(t),
            _ => coalesce::KeyStep::Barrier(hold(g)),
        },
    }
}

/// The touch-down instant of the current contact, whichever receive path saw its `Down` (the main
/// loop, either drain, or while away). A tap or swipe is judged by its own contact's down: the
/// release takes it, so a later contact never inherits it; with none recorded, the release's own
/// instant stands in.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DownClock {
    down: Option<Instant>,
}

impl DownClock {
    /// One recogniser result at `at`; `contact` = the recogniser is still down after it. Answers
    /// the touch-down instant on a tap or swipe. A release that produced no gesture (a long
    /// press, a drag) ends the contact and forgets its down.
    pub fn feed(&mut self, g: Option<&Gesture>, at: Instant, contact: bool) -> Option<Instant> {
        match g {
            Some(Gesture::Down(..)) => {
                self.down = Some(at);
                None
            }
            Some(Gesture::Tap(..) | Gesture::Swipe(_)) => Some(self.down.take().unwrap_or(at)),
            Some(Gesture::Exit) => {
                self.down = None;
                None
            }
            None => {
                if !contact {
                    self.down = None;
                }
                None
            }
        }
    }

    /// A drained recogniser result: a gesture the drain hands back (`held`) is fed when the loop
    /// processes it, so its down is kept; anything the drain consumes is fed now.
    pub fn drained(&mut self, g: Option<&Gesture>, at: Instant, contact: bool, held: bool) {
        if !held {
            self.feed(g, at, contact);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;
    use ui::QueueId;

    /// The in-place setters as consuming forms, for comparing views in expressions.
    trait Moved {
        fn clamped(self, pages: usize) -> View;
        fn reset(self) -> View;
        fn at_section(self, section: u32, page: usize) -> View;
    }

    impl Moved for View {
        fn clamped(mut self, pages: usize) -> View {
            self.clamp_page(pages);
            self
        }
        fn reset(mut self) -> View {
            self.first_page();
            self
        }
        fn at_section(mut self, section: u32, page: usize) -> View {
            self.set_section(section, page);
            self
        }
    }

    pub(crate) fn item() -> Box<ReadingItem> {
        Box::new(
            serde_json::from_value(serde_json::json!({"id":"a","title":"t","blocks":[]}))
                .expect("ReadingItem shape"),
        )
    }

    #[test]
    fn navigation() {
        let d = View::Dashboard;
        assert_eq!(
            d.navigate(&Target::Queue(QueueId::Today), 1),
            Some(View::Index {
                queue: QueueId::Today,
                page: 0
            })
        );
        assert_eq!(d.navigate(&Target::Back, 1), None);
        let i = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        assert_eq!(i.navigate(&Target::PrevPage, 3), None, "clamped at start");
        assert_eq!(
            i.navigate(&Target::NextPage, 3),
            Some(View::Index {
                queue: QueueId::Today,
                page: 1
            })
        );
        assert_eq!(
            View::Index {
                queue: QueueId::Today,
                page: 2
            }
            .navigate(&Target::NextPage, 3),
            None
        );
        assert_eq!(i.navigate(&Target::Back, 3), Some(View::Dashboard));
        let it = View::Item {
            item: item(),
            page: 0,
            origin: Origin::Index(0),
            queue: QueueId::Today,
        };
        assert_eq!(it.navigate(&Target::NextPage, 1), None);
        assert_eq!(
            it.navigate(&Target::Back, 1),
            Some(View::Index {
                queue: QueueId::Today,
                page: 0
            })
        );
        assert_eq!(it.navigate(&Target::Exit, 1), None);
        let from2 = View::Item {
            item: item(),
            page: 1,
            origin: Origin::Index(2),
            queue: QueueId::Today,
        };
        let back = from2.navigate(&Target::Back, 4);
        assert_eq!(
            back,
            Some(View::Index {
                queue: QueueId::Today,
                page: 2
            })
        );
        let next = from2.navigate(&Target::NextPage, 4).unwrap();
        assert_eq!(next.navigate(&Target::Back, 4), back);
        assert_eq!(from2.turned_page(&Target::NextPage, 4), Some(2));
        assert_eq!(from2.turned_page(&Target::Back, 4), None);
        // A remembered page beyond the (re-paginated) index clamps to the last real page.
        let far = View::Item {
            item: item(),
            page: 0,
            origin: Origin::Index(5),
            queue: QueueId::Today,
        }
        .navigate(&Target::Back, 1)
        .unwrap();
        assert_eq!(
            far.clamped(3),
            View::Index {
                queue: QueueId::Today,
                page: 2
            }
        );
        assert_eq!(
            View::Index {
                queue: QueueId::Today,
                page: 1
            }
            .clamped(3),
            View::Index {
                queue: QueueId::Today,
                page: 1
            }
        );
        assert_eq!(View::Dashboard.clamped(3), View::Dashboard);
    }

    #[test]
    fn item_origin_dashboard_back_next_prev_and_settings() {
        let it = View::Item {
            item: item(),
            page: 1,
            origin: Origin::Dashboard,
            queue: QueueId::Works,
        };
        assert_eq!(it.navigate(&Target::Back, 4), Some(View::Dashboard));
        // Next/prev keeps the origin, and Back still lands on the dashboard.
        let next = it.navigate(&Target::NextPage, 4).unwrap();
        assert!(matches!(
            next,
            View::Item {
                page: 2,
                origin: Origin::Dashboard,
                ..
            }
        ));
        assert_eq!(next.navigate(&Target::Back, 4), Some(View::Dashboard));
        // Settings opened from the item and closed with Back returns it, origin intact.
        let s = next.navigate(&Target::Settings, 4).unwrap();
        assert_eq!(s.navigate(&Target::Back, 4), Some(next));
        // Rotation resets the page, not the origin.
        assert!(matches!(
            it.reset(),
            View::Item {
                page: 0,
                origin: Origin::Dashboard,
                ..
            }
        ));
        // A remembered page beyond the page count clamps for an item too.
        assert_eq!(
            View::Item {
                item: item(),
                page: 9,
                origin: Origin::Dashboard,
                queue: QueueId::Works,
            }
            .clamped(3)
            .page(),
            2
        );
    }

    #[test]
    fn queue_open_per_queue_and_settings_round_trip() {
        for q in QueueId::ALL {
            assert_eq!(
                View::Dashboard.navigate(&Target::Queue(q), 1),
                Some(View::Index { queue: q, page: 0 })
            );
            let i = View::Index { queue: q, page: 2 };
            assert_eq!(i.navigate(&Target::Back, 3), Some(View::Dashboard));
            assert_eq!(i.navigate(&Target::Home, 3), Some(View::Dashboard));
            // The strip's gear opens Settings with that exact list page; Back returns to it.
            let st = i.navigate(&Target::Settings, 3).unwrap();
            assert!(matches!(&st, View::Settings { from, .. } if **from == i));
            assert_eq!(st.navigate(&Target::Back, 3), Some(i.clone()));
        }
        // From the dashboard.
        let s = View::Dashboard.navigate(&Target::Settings, 1).unwrap();
        assert!(matches!(&s, View::Settings { from, .. } if **from == View::Dashboard));
        assert_eq!(s.navigate(&Target::Back, 1), Some(View::Dashboard));
        assert_eq!((s.page(), s.navigate(&Target::NextPage, 3)), (0, None));
        // From an item: Back returns to it exactly (page kept).
        let it = View::Item {
            item: item(),
            page: 3,
            origin: Origin::Index(1),
            queue: QueueId::Works,
        };
        let s = it.navigate(&Target::Settings, 5).unwrap();
        assert_eq!(s.navigate(&Target::Back, 5), Some(it.clone()));
        // Rotation inside Settings resets the page of the view it returns to.
        let back = s.reset().navigate(&Target::Back, 5).unwrap();
        assert_eq!(back.page(), 0);
        assert!(matches!(
            back,
            View::Item {
                origin: Origin::Index(1),
                queue: QueueId::Works,
                ..
            }
        ));
    }

    #[test]
    fn settings_lands_on_reading_from_a_note_or_book_else_system() {
        let it = View::Item {
            item: item(),
            page: 0,
            origin: Origin::Dashboard,
            queue: QueueId::Works,
        };
        let book = View::Book {
            id: "b".into(),
            rev: "r".into(),
            section: 0,
            page: 0,
            origin: Origin::Dashboard,
        };
        let tab = |v: &View| match v.navigate(&Target::Settings, 1) {
            Some(View::Settings { tab, .. }) => tab,
            other => panic!("{other:?}"),
        };
        assert_eq!(tab(&it), SettingsTab::Reading);
        assert_eq!(tab(&book), SettingsTab::Reading);
        assert_eq!(tab(&View::Dashboard), SettingsTab::System);
        let idx = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        assert_eq!(tab(&idx), SettingsTab::System);
    }

    #[test]
    fn setters_move_in_place() {
        let mut v = View::Index {
            queue: QueueId::Today,
            page: 3,
        };
        v.set_page(1);
        assert_eq!(v.page(), 1);
        let mut d = View::Dashboard;
        d.set_page(4);
        assert_eq!(d, View::Dashboard);
        let mut s = View::Settings {
            from: Box::new(v),
            tab: SettingsTab::System,
        };
        s.first_page();
        assert_eq!(s.base().page(), 0);
        s.clamp_page(1);
        assert!(matches!(s, View::Settings { .. }));
    }

    #[test]
    fn rotate_resets_pages() {
        assert_eq!(
            View::Index {
                queue: QueueId::Today,
                page: 3
            }
            .reset(),
            View::Index {
                queue: QueueId::Today,
                page: 0
            }
        );
        let v = View::Item {
            item: item(),
            page: 5,
            origin: Origin::Index(2),
            queue: QueueId::Today,
        }
        .reset();
        assert!(matches!(
            v,
            View::Item {
                page: 0,
                origin: Origin::Index(2),
                queue: QueueId::Today,
                ..
            }
        ));
        assert_eq!(View::Dashboard.reset(), View::Dashboard);
    }

    #[test]
    fn gesture_resolution_and_stale_rule() {
        let i = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        assert_eq!(
            resolve(&i, None, false, Gesture::Swipe(Dir::Left)),
            Some(Target::NextPage)
        );
        assert_eq!(
            resolve(&i, None, false, Gesture::Swipe(Dir::Right)),
            Some(Target::PrevPage)
        );
        assert_eq!(
            resolve(&View::Dashboard, None, false, Gesture::Swipe(Dir::Left)),
            None
        );
        let t0 = Instant::now();
        let q = Some(t0 + Duration::from_millis(5));
        assert!(is_stale(q, t0));
        assert!(!is_stale(q, t0 + Duration::from_millis(10)));
        assert!(!is_stale(None, t0));
        let hold = |g: Gesture| g;
        let left = Some(Gesture::Swipe(Dir::Left));
        assert_eq!(
            drain_step(&i, None, false, q, left, t0, hold),
            coalesce::Step::Skip
        );
        assert_eq!(
            drain_step(&i, None, false, None, left, t0, hold),
            coalesce::Step::Turn(1)
        );
        assert_eq!(
            drain_step(&i, None, false, q, Some(Gesture::Exit), t0, hold),
            coalesce::Step::Barrier(Gesture::Exit)
        );
        assert_eq!(
            drain_step(&i, None, false, None, Some(Gesture::Tap(1, 1)), t0, hold),
            coalesce::Step::Barrier(Gesture::Tap(1, 1))
        );
    }

    #[test]
    fn shown_controls_turn_a_swipe_into_hide_and_the_drain_never_folds_it() {
        let it = View::Item {
            item: item(),
            page: 1,
            origin: Origin::Dashboard,
            queue: QueueId::Today,
        };
        for d in [Dir::Left, Dir::Right] {
            let g = Gesture::Swipe(d);
            assert_eq!(resolve(&it, None, true, g), Some(Target::HideControls));
            let step = drain_step(&it, None, true, None, Some(g), Instant::now(), |g| g);
            assert_eq!(step, coalesce::Step::Barrier(g), "not a turn");
        }
        // Hidden, or on a list, a swipe still turns.
        assert_eq!(
            resolve(&it, None, false, Gesture::Swipe(Dir::Left)),
            Some(Target::NextPage)
        );
    }

    #[test]
    fn book_turn_crosses_at_most_one_section() {
        use BookTurn::*;
        // Inside the section.
        assert_eq!(book_turn(2, 1, 5, true, true), Page(3));
        assert_eq!(book_turn(2, -2, 5, true, true), Page(0));
        // One past the last page: page 0 of the next; one before the first: the previous's end.
        assert_eq!(book_turn(4, 1, 5, true, true), Next(0));
        assert_eq!(book_turn(0, -1, 5, true, true), Prev(0));
        // A batch counts its overshoot into the neighbour (the caller clamps it there).
        assert_eq!(book_turn(3, 4, 5, true, true), Next(2));
        assert_eq!(book_turn(1, -4, 5, true, true), Prev(2));
        // The book's edges clamp.
        assert_eq!(book_turn(4, 3, 5, true, false), Page(4));
        assert_eq!(book_turn(0, -3, 5, false, true), Page(0));
        assert_eq!(book_turn(0, 0, 5, true, true), Page(0));
    }

    #[test]
    fn book_views_back_and_pages() {
        let book = View::Book {
            id: "b".into(),
            rev: "r".into(),
            section: 2,
            page: 3,
            origin: Origin::Index(1),
        };
        assert_eq!(
            book.navigate(&Target::Back, 9),
            Some(View::Index {
                queue: QueueId::Bookshelf,
                page: 1
            })
        );
        let toc = View::Toc {
            page: 0,
            from: Box::new(book.clone()),
        };
        assert_eq!(toc.navigate(&Target::Back, 2), Some(book.clone()));
        let note = View::Note {
            id: "n".into(),
            page: 1,
            from: Box::new(toc.clone()),
        };
        assert_eq!(note.navigate(&Target::Back, 2), Some(toc.clone()));
        assert_eq!(note.base(), &book);
        assert_eq!(book.navigate(&Target::NextPage, 9).unwrap().page(), 4);
        // Settings opens from a book and Back returns to it exactly.
        let s = book.navigate(&Target::Settings, 4).unwrap();
        assert_eq!(s.navigate(&Target::Back, 4), Some(book.clone()));
        // Rotation resets the page of the book and of its sub-views.
        assert_eq!(book.clone().reset().page(), 0);
        assert_eq!(toc.reset().navigate(&Target::Back, 1).unwrap().page(), 0);
        assert_eq!(book.at_section(5, 2).page(), 2);
    }

    #[test]
    fn search_view_navigation() {
        let from = View::Index {
            queue: QueueId::Today,
            page: 2,
        };
        let sv = View::Search {
            query: "ab".into(),
            page: 1,
            from: Box::new(from.clone()),
        };
        assert_eq!(sv.navigate(&Target::Home, 3), Some(View::Dashboard));
        assert_eq!(sv.navigate(&Target::Back, 3), Some(from));
        assert_eq!(sv.navigate(&Target::NextPage, 3).unwrap().page(), 2);
        assert_eq!(
            sv.navigate(&Target::NextPage, 2),
            None,
            "clamped at the end"
        );
        let st = sv.navigate(&Target::Settings, 3).unwrap();
        assert_eq!(st.navigate(&Target::Back, 3), Some(sv.clone()));
        assert_eq!(sv.clone().reset().page(), 0);
        // A reader opened from search leaves its Back to the session (the query is kept there).
        let it = View::Item {
            item: item(),
            page: 0,
            origin: Origin::Search,
            queue: QueueId::Works,
        };
        assert_eq!(it.navigate(&Target::Back, 1), None);
    }

    #[test]
    fn down_clock_keeps_each_contacts_down() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let (down, tap) = (Gesture::Down(5, 5), Gesture::Tap(5, 5));
        // A held gesture: the drain saw the down and the release, held the release; the loop
        // feeds it next iteration.
        let mut c = DownClock::default();
        c.drained(Some(&down), at(10), true, false);
        c.drained(Some(&tap), at(90), false, true);
        assert_eq!(c.feed(Some(&tap), at(90), false), Some(at(10)));
        // A drain ending after the down: the release arrives on the ordinary receive.
        let mut c = DownClock::default();
        c.drained(Some(&down), at(10), true, false);
        assert_eq!(c.feed(None, at(40), true), None);
        assert_eq!(c.feed(Some(&tap), at(90), false), Some(at(10)));
        // A down while away, released after the wake.
        let mut c = DownClock::default();
        assert_eq!(c.feed(Some(&down), at(10), true), None);
        assert_eq!(
            c.feed(Some(&Gesture::Swipe(Dir::Left)), at(500), false),
            Some(at(10))
        );
        // A second contact never inherits the first's down: not after a tap, nor after a
        // release that made no gesture, nor after a drained (consumed) tap.
        assert_eq!(c.feed(Some(&tap), at(600), false), Some(at(600)));
        c.feed(Some(&down), at(700), true);
        c.feed(None, at(2000), false);
        assert_eq!(c.feed(Some(&tap), at(2100), false), Some(at(2100)));
        c.drained(Some(&down), at(2200), true, false);
        c.drained(Some(&tap), at(2250), false, false);
        assert_eq!(c.feed(Some(&tap), at(2400), false), Some(at(2400)));
    }
}
