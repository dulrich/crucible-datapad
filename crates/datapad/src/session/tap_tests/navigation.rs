//! Tap tests: the dashboard, the index and item navigation.

use crate::coalesce::Drained;
use crate::config::AwayMode;
use crate::net::{Job, NetDone};
use crate::sched::{RedrawPolicy, Wave};
use crate::session::testkit::*;
use crate::session::{Draw, Drawn, NetCmd, Req, Session};
use crate::state::State;
use crate::view::View;
use feeds::cache::now_secs;
use screen::UpdateMode;
use std::time::Instant;
use ui::{QueueId, Target};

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
        &s.view,
        View::Item {
            page: 0,
            from,
            queue: QueueId::Today,
            ..
        } if **from == View::Index { queue: QueueId::Today, page: 0 }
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
    s.gate.turn_quiet = Some(now + std::time::Duration::from_secs(1));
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
    s.gate.turn_quiet = None;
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
        from: Box::new(View::Index {
            queue: QueueId::Today,
            page: 0,
        }),
        queue: QueueId::Today,
    };
    let r = s.on_tap(Some(&Target::MarkRead), Instant::now(), 0, no_drain);
    assert_eq!(r.net, [NetCmd::OutboxChanged]);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert!(s.outbox.lock().unwrap().marked("a"));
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
        open_list(s, q, now, 0);
        assert_eq!(s.view, View::Index { queue: q, page: 0 });
        s.render(0);
        s.on_tap(Some(&Target::Home), now, 0, no_drain);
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
    assert_eq!(r.net, [NetCmd::Job(Job::Fetch("w2".into()))]);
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
            from,
            queue: QueueId::Works,
            ..
        } if **from == View::Dashboard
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
            View::Item { from, queue, .. } if *queue == q && **from == View::Dashboard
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
            from: Box::new(View::Dashboard),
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
            from,
            ..
        } if **from == View::Dashboard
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
fn back_after_mark_read_returns_to_the_opening_index_page() {
    let mut t = session("backread");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    let n = 200;
    cache_index(s, n, |_| None);
    // Open the first row of index page 3.
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 3,
    };
    s.render(wall);
    let id = s.visible_rows()[0].clone();
    cache_item(s, &id);
    s.on_tap(Some(&Target::ReadingRow(id.clone())), now, wall, no_drain);
    assert_eq!(item_id(s), id);
    // Marked read, the item leaves the index: Back falls back to page 3 (where its old
    // neighbours now are), found from layout rather than by drawing every page.
    s.on_tap(Some(&Target::MarkRead), now, wall, no_drain);
    s.on_tap(Some(&Target::Back), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Backlog,
            page: 3
        }
    );
    s.render(wall);
    assert!(!s.visible_rows().contains(&id), "read item hidden");
}

#[test]
fn settings_back_touched_before_the_settings_frame_is_dropped() {
    let mut t = session("stale-settings");
    let s = &mut t.s;
    press(s, Target::Settings);
    assert!(matches!(s.view, View::Settings { .. }), "{:?}", s.view);
    let settings = s.view.clone();
    let before = Instant::now();
    // The Settings frame's send, as `apply` stamps it.
    s.gate.nav_quiet = Some(before + std::time::Duration::from_millis(5));
    let r = s.on_tap(Some(&Target::Back), before, 0, no_drain);
    assert_eq!(r, Req::default(), "dropped: nothing drawn or requested");
    assert_eq!(s.view, settings);
    assert!(
        s.on_down(5, 5, before).draws.is_empty(),
        "no stale highlight"
    );
    // Touched after the send: Back works.
    let after = before + std::time::Duration::from_millis(10);
    let r = s.on_tap(Some(&Target::Back), after, 0, no_drain);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.view, View::Dashboard);
}

#[test]
fn row_tap_held_behind_a_list_page_turn_is_dropped() {
    let mut t = session("stale-row");
    let s = &mut t.s;
    cache_index(s, 30, |_| Some("today"));
    s.view = View::Index {
        queue: QueueId::Today,
        page: 0,
    };
    s.render(now_secs());
    let row = result_targets(s).first().cloned().expect("a row");
    let before = Instant::now();
    let r = s.on_tap(Some(&Target::NextPage), before, 0, no_drain);
    assert_eq!(r.draws.len(), 1);
    // The turn's send stamps `nav_quiet` (and, on completion, `turn_quiet`).
    s.gate.nav_quiet = Some(before + std::time::Duration::from_millis(5));
    let page1 = s.view.clone();
    let r = s.on_tap(Some(&row), before, 0, no_drain);
    assert_eq!(r, Req::default(), "held row tap dropped");
    assert_eq!(s.view, page1);
    // A fresh row tap opens.
    s.render(now_secs());
    let row = result_targets(s).first().cloned().expect("a row on page 1");
    let Target::ReadingRow(id) = &row else {
        panic!("{row:?}")
    };
    cache_item(s, id);
    let after = before + std::time::Duration::from_millis(10);
    s.on_tap(Some(&row), after, 0, no_drain);
    assert!(matches!(s.view, View::Item { .. }), "{:?}", s.view);
}

// A tab select, its whole frame sent at `t + 5 ms`, then a second tap on the cell.
fn cell(s: &Session, q: QueueId, topmost: bool) -> (i32, i32) {
    let f = s.frame.as_ref().expect("frame");
    let mut cells: Vec<_> = f
        .targets
        .iter()
        .filter(|(_, t)| *t == Target::Queue(q))
        .map(|(r, _)| *r)
        .collect();
    cells.sort_by_key(|r| r.y);
    let r = if topmost { cells.first() } else { cells.last() }.expect("a cell");
    (r.x + (r.w / 2) as i32, r.y + (r.h / 2) as i32)
}

fn tap_cell(s: &mut Session, q: QueueId, topmost: bool, target: Target, at: Instant) -> Req {
    s.render(now_secs());
    let (x, y) = cell(s, q, topmost);
    let hit = Session::tab_cell_hit(s.frame.as_ref(), x, y);
    s.on_tap_at(Some(&target), hit, at, 0, |_, d| Drained::first(d))
}

fn select_sent(s: &mut Session, q: QueueId, t: Instant) {
    cache_index(s, 3, |_| Some("today"));
    let r = tap_cell(s, q, true, Target::Queue(q), t);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.queue_tab, q);
    let sent = t + std::time::Duration::from_millis(5);
    s.gate.sent(Drawn::Whole, Some(sent));
}

#[test]
fn stale_second_tap_in_the_just_selected_tab_cell_opens_the_list() {
    for q in [QueueId::Works, QueueId::Bookshelf] {
        let mut t = session("second-tap");
        let s = &mut t.s;
        let t0 = Instant::now();
        select_sent(s, q, t0);
        let stale = t0 + std::time::Duration::from_millis(2);
        tap_cell(s, q, true, Target::Queue(q), stale);
        assert!(
            match &s.view {
                View::Shelf { .. } => q == QueueId::Bookshelf,
                View::Index { queue, .. } => *queue == q,
                _ => false,
            },
            "{q:?}: {:?}",
            s.view
        );
        // Consumed: a third stale tap gets no exception.
        s.view = View::Dashboard;
        s.queue_tab = q;
        s.gate.nav_quiet = Some(t0 + std::time::Duration::from_millis(50));
        let r = tap_cell(s, q, true, Target::Queue(q), stale);
        assert_eq!(r, Req::default());
        assert_eq!(s.view, View::Dashboard);
    }
}

#[test]
fn second_tap_not_stale_opens_the_list_and_a_fresh_footer_tap_opens() {
    let mut t = session("second-fresh");
    let s = &mut t.s;
    let t0 = Instant::now();
    select_sent(s, QueueId::Works, t0);
    let after = t0 + std::time::Duration::from_millis(10);
    tap_cell(
        s,
        QueueId::Works,
        true,
        Target::Queue(QueueId::Works),
        after,
    );
    assert!(matches!(s.view, View::Index { .. }), "{:?}", s.view);
    let mut t = session("footer-fresh");
    let s = &mut t.s;
    select_sent(s, QueueId::Works, t0);
    tap_cell(
        s,
        QueueId::Works,
        false,
        Target::Queue(QueueId::Works),
        after,
    );
    assert!(matches!(s.view, View::Index { .. }), "{:?}", s.view);
}

#[test]
fn stale_taps_that_do_not_qualify_stay_dropped() {
    let t0 = Instant::now();
    let stale = t0 + std::time::Duration::from_millis(2);
    let q = QueueId::Works;
    // The footer `open list` button (same target, lower y).
    let mut t = session("second-footer");
    let s = &mut t.s;
    select_sent(s, q, t0);
    let r = tap_cell(s, q, false, Target::Queue(q), stale);
    assert_eq!(r, Req::default());
    assert_eq!(s.view, View::Dashboard);
    // A different tab.
    let mut t = session("second-other");
    let s = &mut t.s;
    select_sent(s, q, t0);
    let r = tap_cell(
        s,
        QueueId::Today,
        true,
        Target::Queue(QueueId::Today),
        stale,
    );
    assert_eq!(r, Req::default());
    assert_eq!(s.queue_tab, q);
    // A row.
    let mut t = session("second-row");
    let s = &mut t.s;
    select_sent(s, QueueId::Today, t0);
    s.render(now_secs());
    let row = result_targets(s).first().cloned().expect("a row");
    let r = s.on_tap_at(Some(&row), None, stale, 0, |_, d| Drained::first(d));
    assert_eq!(r, Req::default());
    // A swipe-like tap (no cell).
    let mut t = session("second-swipe");
    let s = &mut t.s;
    select_sent(s, q, t0);
    let r = s.on_tap_at(Some(&Target::Queue(q)), None, stale, 0, |_, d| {
        Drained::first(d)
    });
    assert_eq!(r, Req::default());
}

#[test]
fn failed_submission_or_a_replacing_whole_send_clears_the_exception() {
    let t0 = Instant::now();
    let stale = t0 + std::time::Duration::from_millis(2);
    let q = QueueId::Works;
    // Failed submission: never sent.
    let mut t = session("second-failed");
    let s = &mut t.s;
    cache_index(s, 3, |_| Some("today"));
    tap_cell(s, q, true, Target::Queue(q), t0);
    s.gate.nav_quiet = Some(t0 + std::time::Duration::from_millis(5));
    s.gate.sent(Drawn::Whole, None);
    let r = tap_cell(s, q, true, Target::Queue(q), stale);
    assert_eq!(r, Req::default());
    // A whole tick (or any other send) replaced the select frame.
    let mut t = session("second-replaced");
    let s = &mut t.s;
    select_sent(s, q, t0);
    s.gate.sent(Drawn::Tick, None);
    let r = tap_cell(s, q, true, Target::Queue(q), stale);
    assert_eq!(r, Req::default());
    // A whole send with no pending select clears it too.
    let mut t = session("second-nopending");
    let s = &mut t.s;
    select_sent(s, q, t0);
    let sent = t0 + std::time::Duration::from_millis(5);
    s.gate.sent(Drawn::Whole, Some(sent));
    let r = tap_cell(s, q, true, Target::Queue(q), stale);
    assert_eq!(r, Req::default());
}
