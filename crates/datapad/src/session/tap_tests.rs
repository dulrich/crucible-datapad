//! Tests of the tap handlers: dashboard, index, item, Settings and navigation.

use crate::config::{AwayMode, Config, UsbMode};
use crate::light::Light;
use crate::net::{NetDone, Outbox};
use crate::sched::{RedrawPolicy, Wave};
use crate::session::testkit::*;
use crate::session::{Draw, NetCmd, Req, Session};
use crate::state::State;
use crate::sysops::tests::Fake;
use crate::view::{Origin, View};
use feeds::cache::{now_secs, Cache};
use screen::{Orientation, UpdateMode};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ui::{QueueId, Setting, Target};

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

/// Page `n` forward from page 0 of `queue` (via the dashboard), rendering each shown page.
fn list_forward(s: &mut Session, queue: QueueId, n: usize, now: Instant, wall: u64) {
    s.queue_tab = queue;
    s.view = View::Dashboard;
    s.on_tap(Some(&Target::Queue(queue)), now, wall, no_drain);
    s.render(wall);
    for _ in 0..n {
        s.on_tap(Some(&Target::NextPage), now, wall, no_drain);
        s.render(wall);
    }
}

#[test]
fn list_reopens_at_last_page_and_each_queue_keeps_its_own() {
    let mut t = session("listmemo");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    // 60 entries: e00..e29 in today, e30..e59 in works.
    cache_index(s, 60, |i| Some(if i < 30 { "today" } else { "works" }));
    s.render(wall);
    list_forward(s, QueueId::Today, 1, now, wall);
    let View::Index {
        page: today_page, ..
    } = s.view
    else {
        panic!("not an index")
    };
    assert_eq!(today_page, 1, "paged forward");
    list_forward(s, QueueId::Works, 2, now, wall);
    let View::Index {
        page: works_page, ..
    } = s.view
    else {
        panic!("not an index")
    };
    assert_eq!(works_page, 2);
    for (q, want) in [(QueueId::Today, today_page), (QueueId::Works, works_page)] {
        s.view = View::Dashboard;
        s.queue_tab = q;
        s.on_tap(Some(&Target::Queue(q)), now, wall, no_drain);
        assert_eq!(
            s.view,
            View::Index {
                queue: q,
                page: want
            },
            "{q:?}"
        );
    }
    // Backlog was never viewed: page 1.
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Backlog;
    s.on_tap(Some(&Target::Queue(QueueId::Backlog)), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Backlog,
            page: 0
        }
    );
}

#[test]
fn list_memo_of_an_unlisted_item_opens_page_one_and_bookshelf_always_does() {
    let mut t = session("listgone");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    cache_index(s, 40, |_| Some("today"));
    s.render(wall);
    list_forward(s, QueueId::Today, 1, now, wall);
    s.list_top.retain(|(q, _)| *q != QueueId::Today);
    s.list_top.push((QueueId::Today, "gone-id".into()));
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Today;
    s.on_tap(Some(&Target::Queue(QueueId::Today)), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Today,
            page: 0
        }
    );
    s.list_top.push((QueueId::Bookshelf, "x".into()));
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Bookshelf;
    s.on_tap(
        Some(&Target::Queue(QueueId::Bookshelf)),
        now,
        wall,
        no_drain,
    );
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Bookshelf,
            page: 0
        }
    );
}

#[test]
fn settings_from_a_list_returns_to_that_list_page() {
    for queue in [QueueId::Today, QueueId::Bookshelf] {
        let mut t = session("setlist");
        let s = &mut t.s;
        let now = Instant::now();
        let list = View::Index { queue, page: 1 };
        s.view = list.clone();
        let r = s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert!(matches!(&s.view, View::Settings { from } if **from == list));
        let r = s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, list, "{queue:?}: the exact list page");
        // The strip's home icon goes to the dashboard, as Back does.
        let r = s.on_tap(Some(&Target::Home), now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.view, View::Dashboard);
    }
}

#[test]
fn exit_button_yields_the_exit_intent_and_nothing_else_does() {
    let mut t = session("exitbtn");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    for other in [Target::Back, Target::Set(Setting::Density(0))] {
        s.on_tap(Some(&other), now, 0, no_drain);
        assert_eq!(s.after, crate::event_loop::After::None, "{other:?}");
        s.view = View::Settings {
            from: Box::new(View::Dashboard),
        };
    }
    let r = s.on_tap(Some(&Target::Exit), now, 0, no_drain);
    assert!(r.draws.is_empty());
    assert_eq!(s.after, crate::event_loop::After::Exit);
}

#[test]
fn after_nav_setting_is_stored_shown_persisted_and_range_checked() {
    let mut t = session("afternav");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    assert_eq!(s.settings_input().after_nav, 0, "default: stay shown");
    let r = s.on_tap(Some(&Target::Set(Setting::AfterNav(1))), now, 0, no_drain);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.settings_input().after_nav, 1);
    let r = s.on_tap(Some(&Target::Set(Setting::AfterNav(2))), now, 0, no_drain);
    assert!(r.draws.is_empty(), "out of range is refused");
    assert_eq!(s.prefs.after_nav, Some(1), "not coerced");
    let (st, err) = State::load(&s.state_path);
    assert_eq!((err, st.prefs.after_nav), (None, Some(1)));
    // The version line is built from the crate version and a 7 character build id.
    let v = s.settings_input().version;
    assert!(
        v.starts_with(concat!("datapad ", env!("CARGO_PKG_VERSION"), " (")),
        "{v}"
    );
}
