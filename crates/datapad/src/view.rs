//! Views and navigation: the [`View`] state machine, the one gesture→target resolution and the
//! stale-touch rule shared by the tap/swipe path and the page-turn coalescing drain.

use std::time::Instant;

use ui::{CardId, Frame, ReadingItem, Target};

use crate::coalesce;
use crate::input::{Dir, Gesture};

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

impl View {
    /// The current page of a paged view.
    pub fn page(&self) -> usize {
        match self {
            View::Index { page } | View::Item { page, .. } => *page,
            View::Dashboard => 0,
        }
    }

    /// The same view at `page` (the dashboard has none).
    pub fn with_page(self, page: usize) -> View {
        match self {
            View::Index { .. } => View::Index { page },
            View::Item { item, from, .. } => View::Item { item, page, from },
            v => v,
        }
    }

    /// The same view at page 0 (pagination changes with orientation).
    pub fn first_page(self) -> View {
        self.with_page(0)
    }

    /// An index view's page clamped to the rendered page count (other views unchanged).
    pub fn clamp_index(self, pages: usize) -> View {
        match self {
            View::Index { page } => View::Index {
                page: page.min(pages.max(1) - 1),
            },
            v => v,
        }
    }

    /// The page a turn target moves to, if the turn is possible (`None` = clamped or not a turn).
    pub fn turned_page(&self, target: &Target, pages: usize) -> Option<usize> {
        let last = pages.max(1) - 1;
        let page = match self {
            View::Index { page } | View::Item { page, .. } => *page,
            View::Dashboard => return None,
        };
        match target {
            Target::PrevPage if page > 0 => Some(page - 1),
            Target::NextPage if page < last => Some(page + 1),
            _ => None,
        }
    }

    /// What a tap on `target` does to the view; `None` = not a navigation.
    pub fn navigate(&self, target: &Target, pages: usize) -> Option<View> {
        match (self, target) {
            (View::Dashboard, Target::Card(CardId::Reading)) => Some(View::Index { page: 0 }),
            (View::Index { .. }, Target::Back) => Some(View::Dashboard),
            (View::Item { from, .. }, Target::Back) => Some(View::Index { page: *from }),
            (View::Index { .. } | View::Item { .. }, Target::PrevPage | Target::NextPage) => self
                .turned_page(target, pages)
                .map(|p| self.clone().with_page(p)),
            _ => None,
        }
    }

    fn paged(&self) -> bool {
        matches!(self, View::Index { .. } | View::Item { .. })
    }
}

/// The one gesture→target resolution: a tap hits the frame's targets; a swipe maps to a page turn
/// (index and item views only) and never activates the target under its start.
pub fn resolve(view: &View, frame: Option<&Frame>, g: Gesture) -> Option<Target> {
    match g {
        Gesture::Tap(x, y) => frame.and_then(|f| ui::hit_test(f, x, y)),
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
    quiet: Option<Instant>,
    g: Option<Gesture>,
    at: Instant,
    hold: impl FnOnce(Gesture) -> T,
) -> coalesce::Step<T> {
    match g {
        None | Some(Gesture::Down(..)) => coalesce::Step::Skip,
        Some(g @ Gesture::Exit) => coalesce::Step::Barrier(hold(g)),
        Some(g) => match resolve(view, frame, g).as_ref().and_then(coalesce::turn_of) {
            Some(_) if is_stale(quiet, at) => coalesce::Step::Skip,
            Some(n) => coalesce::Step::Turn(n),
            None => coalesce::Step::Barrier(hold(g)),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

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
            d.navigate(&Target::Card(CardId::Reading), 1),
            Some(View::Index { page: 0 })
        );
        assert_eq!(d.navigate(&Target::Back, 1), None);
        let i = View::Index { page: 0 };
        assert_eq!(i.navigate(&Target::PrevPage, 3), None, "clamped at start");
        assert_eq!(
            i.navigate(&Target::NextPage, 3),
            Some(View::Index { page: 1 })
        );
        assert_eq!(View::Index { page: 2 }.navigate(&Target::NextPage, 3), None);
        assert_eq!(i.navigate(&Target::Back, 3), Some(View::Dashboard));
        let it = View::Item {
            item: item(),
            page: 0,
            from: 0,
        };
        assert_eq!(it.navigate(&Target::NextPage, 1), None);
        assert_eq!(it.navigate(&Target::Back, 1), Some(View::Index { page: 0 }));
        assert_eq!(it.navigate(&Target::Exit, 1), None);
        let from2 = View::Item {
            item: item(),
            page: 1,
            from: 2,
        };
        let back = from2.navigate(&Target::Back, 4);
        assert_eq!(back, Some(View::Index { page: 2 }));
        let next = from2.navigate(&Target::NextPage, 4).unwrap();
        assert_eq!(next.navigate(&Target::Back, 4), back);
        assert_eq!(from2.turned_page(&Target::NextPage, 4), Some(2));
        assert_eq!(from2.turned_page(&Target::Back, 4), None);
        // A remembered page beyond the (re-paginated) index clamps to the last real page.
        let far = View::Item {
            item: item(),
            page: 0,
            from: 5,
        }
        .navigate(&Target::Back, 1)
        .unwrap();
        assert_eq!(far.clamp_index(3), View::Index { page: 2 });
        assert_eq!(
            View::Index { page: 1 }.clamp_index(3),
            View::Index { page: 1 }
        );
        assert_eq!(View::Dashboard.clamp_index(3), View::Dashboard);
    }

    #[test]
    fn rotate_resets_pages() {
        assert_eq!(
            View::Index { page: 3 }.first_page(),
            View::Index { page: 0 }
        );
        let v = View::Item {
            item: item(),
            page: 5,
            from: 2,
        }
        .first_page();
        assert!(matches!(
            v,
            View::Item {
                page: 0,
                from: 2,
                ..
            }
        ));
        assert_eq!(View::Dashboard.first_page(), View::Dashboard);
    }

    #[test]
    fn gesture_resolution_and_stale_rule() {
        let i = View::Index { page: 0 };
        assert_eq!(
            resolve(&i, None, Gesture::Swipe(Dir::Left)),
            Some(Target::NextPage)
        );
        assert_eq!(
            resolve(&i, None, Gesture::Swipe(Dir::Right)),
            Some(Target::PrevPage)
        );
        assert_eq!(
            resolve(&View::Dashboard, None, Gesture::Swipe(Dir::Left)),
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
            drain_step(&i, None, q, left, t0, hold),
            coalesce::Step::Skip
        );
        assert_eq!(
            drain_step(&i, None, None, left, t0, hold),
            coalesce::Step::Turn(1)
        );
        assert_eq!(
            drain_step(&i, None, q, Some(Gesture::Exit), t0, hold),
            coalesce::Step::Barrier(Gesture::Exit)
        );
        assert_eq!(
            drain_step(&i, None, None, Some(Gesture::Tap(1, 1)), t0, hold),
            coalesce::Step::Barrier(Gesture::Tap(1, 1))
        );
    }
}
