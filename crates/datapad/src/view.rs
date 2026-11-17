//! Views and navigation: the [`View`] state machine, the one gesture→target resolution and the
//! stale-touch rule shared by the tap/swipe path and the page-turn coalescing drain.

use std::time::Instant;

use ui::{Frame, QueueId, ReadingItem, Target};

use crate::coalesce;
use crate::input::{Dir, Gesture};

/// Where an item was opened from, which Back returns to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A dashboard queue row: Back returns to the dashboard.
    Dashboard,
    /// An index page: Back returns to that queue's index (re-found when next/prev moved).
    Index(usize),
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
    /// Settings, opened from the dashboard or an item; Back returns to `from` exactly.
    Settings {
        from: Box<View>,
    },
}

impl View {
    /// The current page of a paged view.
    pub fn page(&self) -> usize {
        match self {
            View::Index { page, .. } | View::Item { page, .. } => *page,
            View::Dashboard | View::Settings { .. } => 0,
        }
    }

    /// The same view at `page` (the dashboard and Settings have none).
    pub fn with_page(self, page: usize) -> View {
        match self {
            View::Index { queue, .. } => View::Index { queue, page },
            View::Item {
                item,
                origin,
                queue,
                ..
            } => View::Item {
                item,
                page,
                origin,
                queue,
            },
            v => v,
        }
    }

    /// The same view at page 0 (pagination changes with orientation); Settings resets the view
    /// it returns to.
    pub fn first_page(self) -> View {
        match self {
            View::Settings { from } => View::Settings {
                from: Box::new(from.first_page()),
            },
            v => v.with_page(0),
        }
    }

    /// An index or item view's page clamped to the rendered page count (other views unchanged).
    pub fn clamp_page(self, pages: usize) -> View {
        match self {
            View::Index { .. } | View::Item { .. } => {
                let page = self.page().min(pages.max(1) - 1);
                self.with_page(page)
            }
            v => v,
        }
    }

    /// The page a turn target moves to, if the turn is possible (`None` = clamped or not a turn).
    pub fn turned_page(&self, target: &Target, pages: usize) -> Option<usize> {
        let last = pages.max(1) - 1;
        let page = match self {
            View::Index { page, .. } | View::Item { page, .. } => *page,
            View::Dashboard | View::Settings { .. } => return None,
        };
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
            (View::Dashboard | View::Item { .. }, Target::Settings) => Some(View::Settings {
                from: Box::new(self.clone()),
            }),
            (View::Settings { from }, Target::Back) => Some((**from).clone()),
            (View::Index { .. }, Target::Back) => Some(View::Dashboard),
            (View::Item { origin, queue, .. }, Target::Back) => Some(match origin {
                Origin::Dashboard => View::Dashboard,
                Origin::Index(page) => View::Index {
                    queue: *queue,
                    page: *page,
                },
            }),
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
    use ui::QueueId;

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
            far.clamp_page(3),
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
            .clamp_page(3),
            View::Index {
                queue: QueueId::Today,
                page: 1
            }
        );
        assert_eq!(View::Dashboard.clamp_page(3), View::Dashboard);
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
            it.first_page(),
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
            .clamp_page(3)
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
            assert_eq!(
                i.navigate(&Target::Settings, 3),
                None,
                "no Settings from an index"
            );
        }
        // From the dashboard.
        let s = View::Dashboard.navigate(&Target::Settings, 1).unwrap();
        assert!(matches!(&s, View::Settings { from } if **from == View::Dashboard));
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
        let back = s.first_page().navigate(&Target::Back, 5).unwrap();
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
    fn rotate_resets_pages() {
        assert_eq!(
            View::Index {
                queue: QueueId::Today,
                page: 3
            }
            .first_page(),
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
        .first_page();
        assert!(matches!(
            v,
            View::Item {
                page: 0,
                origin: Origin::Index(2),
                queue: QueueId::Today,
                ..
            }
        ));
        assert_eq!(View::Dashboard.first_page(), View::Dashboard);
    }

    #[test]
    fn gesture_resolution_and_stale_rule() {
        let i = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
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
