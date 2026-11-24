//! Tests of the tap handlers: dashboard, index, item, Settings and navigation.

use crate::bookshelf::ShelfResult;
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
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ui::{BookEntry, QueueId, Setting, Target};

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

fn shelf_row(title: &str) -> BookEntry {
    BookEntry {
        title: title.into(),
        author: None,
        path: format!("/mnt/us/documents/{title}.kfx"),
        last_access: Some(1),
        percent: Some(50),
        book: None,
    }
}

fn shelf_ok(titles: &[&str]) -> ShelfResult {
    ShelfResult {
        rows: Ok(titles.iter().map(|t| shelf_row(t)).collect()),
        diag: vec!["bookshelf: test note".into()],
    }
}

#[test]
fn bookshelf_open_starts_one_query_off_the_main_loop_and_a_result_lists_books() {
    let mut t = session("books");
    let starts = Arc::clone(&t.shelf_starts);
    let s = &mut t.s;
    assert!(s.books.is_empty());
    let now = Instant::now();
    s.queue_tab = QueueId::Bookshelf;
    // The fake would answer a query; the tap must not run it on this thread.
    s.ops = Box::new(Fake {
        books: Some("1|2".into()),
        ..Fake::default()
    });
    s.on_tap(Some(&Target::Queue(QueueId::Bookshelf)), now, 0, no_drain);
    assert!(s.books.is_empty(), "rows stay as they were at the tap");
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert!(s.shelf_pending);
    // A second open while one is pending starts none.
    s.view = View::Dashboard;
    s.on_tap(Some(&Target::Queue(QueueId::Bookshelf)), now, 0, no_drain);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    // The result lands: rows replace, the list is showing, so it redraws.
    let req = s.on_shelf(shelf_ok(&["A"]));
    assert!(!s.shelf_pending);
    assert_eq!(s.books.len(), 1);
    assert_eq!(s.books_note, None);
    assert_eq!(req.draws.len(), 1, "{req:?}");
    s.render(0);
    assert!(s
        .frame
        .as_ref()
        .unwrap()
        .targets
        .iter()
        .any(|(_, t)| *t == Target::Book("/mnt/us/documents/A.kfx".into())));
    // Done: the next open may start another.
    s.view = View::Dashboard;
    s.on_tap(Some(&Target::Queue(QueueId::Bookshelf)), now, 0, no_drain);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
}

#[test]
fn bookshelf_equal_result_draws_nothing_and_a_different_one_redraws() {
    let mut t = session("shelf-eq");
    let s = &mut t.s;
    s.view = View::Index {
        queue: QueueId::Bookshelf,
        page: 0,
    };
    assert!(!s.on_shelf(shelf_ok(&["A", "B"])).draws.is_empty());
    assert!(s.on_shelf(shelf_ok(&["A", "B"])).draws.is_empty());
    assert!(!s.on_shelf(shelf_ok(&["A"])).draws.is_empty());
    // The dashboard on the Bookshelf tab shows it too.
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Bookshelf;
    assert!(!s.on_shelf(shelf_ok(&["C"])).draws.is_empty());
}

#[test]
fn bookshelf_result_in_another_view_or_away_updates_rows_without_a_draw() {
    let mut t = session("shelf-other");
    let s = &mut t.s;
    s.view = View::Index {
        queue: QueueId::Today,
        page: 0,
    };
    assert!(s.on_shelf(shelf_ok(&["A"])).draws.is_empty());
    assert_eq!(s.books.len(), 1);
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Today;
    assert!(s.on_shelf(shelf_ok(&["A", "B"])).draws.is_empty());
    assert_eq!(s.books.len(), 2);
    // Away: no draw even on the list.
    s.view = View::Index {
        queue: QueueId::Bookshelf,
        page: 0,
    };
    s.on_power(0);
    assert!(s.light.away());
    assert!(s.on_shelf(shelf_ok(&["C"])).draws.is_empty());
    assert_eq!(s.books.len(), 1);
}

#[test]
fn bookshelf_error_result_follows_the_unavailable_handling() {
    let mut t = session("shelf-err");
    let s = &mut t.s;
    s.view = View::Index {
        queue: QueueId::Bookshelf,
        page: 0,
    };
    s.on_shelf(shelf_ok(&["A"]));
    s.shelf_pending = true;
    let req = s.on_shelf(ShelfResult {
        rows: Err("locked".into()),
        diag: vec![],
    });
    assert!(!s.shelf_pending);
    assert!(s.books.is_empty());
    assert_eq!(s.books_note.as_deref(), Some("Bookshelf unavailable"));
    assert!(s.books_err_logged);
    assert_eq!(req.draws.len(), 1, "the list changed, so it redraws");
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
fn auto_away_tap_sets_and_persists_the_pref() {
    let mut t = session("autoaway");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    for (i, m) in ui::AUTO_AWAY_CHOICES_MIN.iter().enumerate() {
        let r = s.on_tap(
            Some(&Target::Set(Setting::AutoAway(i as u8))),
            now,
            0,
            no_drain,
        );
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.prefs.auto_away_min, Some(*m));
        assert_eq!(s.auto_away_min(), *m, "in force at once");
        let (st, err) = State::load(&s.state_path);
        assert_eq!(err, None);
        assert_eq!(st.prefs.auto_away_min, Some(*m), "persisted");
    }
}

#[test]
fn auto_away_out_of_range_changes_nothing_and_draws_nothing() {
    let mut t = session("autoaway-oor");
    let s = &mut t.s;
    let now = Instant::now();
    s.view = View::Settings {
        from: Box::new(View::Dashboard),
    };
    s.on_tap(Some(&Target::Set(Setting::AutoAway(1))), now, 0, no_drain);
    let r = s.on_tap(Some(&Target::Set(Setting::AutoAway(4))), now, 0, no_drain);
    assert!(r.draws.is_empty());
    assert_eq!(s.prefs.auto_away_min, Some(5));
}

#[test]
fn settings_input_maps_auto_away_to_its_index_and_a_custom_value_to_none() {
    let mut t = session("autoaway-input");
    let s = &mut t.s;
    for (i, m) in ui::AUTO_AWAY_CHOICES_MIN.iter().enumerate() {
        s.prefs.auto_away_min = Some(*m);
        assert_eq!(s.settings_input().auto_away, i as u8, "{m} min");
    }
    s.prefs.auto_away_min = Some(7);
    assert_eq!(
        usize::from(s.settings_input().auto_away),
        ui::AUTO_AWAY_CHOICES_MIN.len(),
        "a custom 7 selects no segment"
    );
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
fn list_memo_of_an_unlisted_item_opens_page_one_and_a_stale_row_id_never_moves_the_shelf() {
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
fn bookshelf_reopens_on_its_last_viewed_page_clamped_to_the_page_count() {
    let (mut t, root) = book_session("shelf-memo");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    shelf_of(&root, s, 40);
    let pages = s.index_frame(QueueId::Bookshelf, 0, wall).pages;
    assert!(pages > 3, "multi-page shelf");
    // First open: page 1; two page turns; the dashboard and back reopen on page 3.
    list_forward(s, QueueId::Bookshelf, 2, now, wall);
    assert_eq!(s.view.page(), 2);
    s.on_tap(Some(&Target::Home), now, wall, no_drain);
    assert_eq!(s.view, View::Dashboard);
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
            page: 2
        }
    );
    // The memo is the page, so a shorter shelf clamps it on the render.
    s.shelf_page = 900;
    s.view = View::Dashboard;
    s.on_tap(
        Some(&Target::Queue(QueueId::Bookshelf)),
        now,
        wall,
        no_drain,
    );
    s.render(wall);
    assert_eq!(s.view.page(), pages - 1);
    assert_eq!(s.shelf_page, pages - 1);
    // A reading queue's memo is unaffected: Today still opens on page 1.
    s.view = View::Dashboard;
    s.queue_tab = QueueId::Today;
    s.on_tap(Some(&Target::Queue(QueueId::Today)), now, wall, no_drain);
    assert_eq!(s.view.page(), 0);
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

// ---- reader controls (WP-3) ----

use crate::input::{Dir, Gesture, Recogniser};
use crate::view::{drain_step, resolve};
use evdev::{RawEvent, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID};
use serde_json::json;

fn raw(typ: u16, code: u16, value: i32) -> RawEvent {
    RawEvent {
        sec: 0,
        usec: 0,
        typ,
        code,
        value,
    }
}

/// A touch-down at physical (x, y) at `t` ms, as the recogniser sees it.
fn rec_down(r: &mut Recogniser, x: i32, y: i32, t: u64) -> Option<Gesture> {
    r.event(raw(evdev::EV_ABS, ABS_MT_SLOT, 0), t);
    r.event(raw(evdev::EV_ABS, ABS_MT_TRACKING_ID, 7), t);
    r.event(raw(evdev::EV_ABS, ABS_MT_POSITION_X, x), t);
    r.event(raw(evdev::EV_ABS, ABS_MT_POSITION_Y, y), t);
    r.event(raw(evdev::EV_SYN, evdev::SYN_REPORT, 0), t)
}

fn rec_up(r: &mut Recogniser, t: u64) -> Option<Gesture> {
    r.event(raw(evdev::EV_ABS, ABS_MT_TRACKING_ID, -1), t);
    r.event(raw(evdev::EV_SYN, evdev::SYN_REPORT, 0), t)
}

/// A long item `long` opened from a Backlog index page, laid out and drawn.
fn open_long(s: &mut Session) {
    cache_long_item(s, "long", 120);
    open(s, "long");
    s.render(now_secs());
    assert!(s.pages() > 5, "multi-page fixture");
}

fn has_target(s: &Session, want: &Target) -> bool {
    s.frame
        .as_ref()
        .is_some_and(|f| f.targets.iter().any(|(_, t)| t == want))
}

fn centre_of(s: &Session, want: &Target) -> (i32, i32) {
    let (r, _) = s
        .frame
        .as_ref()
        .unwrap()
        .targets
        .iter()
        .find(|(_, t)| t == want)
        .unwrap_or_else(|| panic!("no target {want:?}"));
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}

/// A shelf of `n` index-only books `bk00..` (titles sort in id order), each on disk.
fn shelf_of(root: &std::path::Path, s: &mut Session, n: usize) {
    let mut entries = Vec::new();
    for i in 0..n {
        let id = format!("bk{i:02}");
        put_book(
            root,
            &id,
            "r1",
            &[text_section(0, 150), text_section(1, 5)],
            json!([]),
            json!([]),
        );
        entries.push(json!({"id": id, "title": format!("Book {i:02}"), "stem": format!("s{i}"), "rev": "r1"}));
    }
    std::fs::write(
        root.join("index.json"),
        json!({ "books": entries }).to_string(),
    )
    .unwrap();
    s.rejoin();
}

#[test]
fn controls_start_hidden_show_and_hide_with_an_overlay_redraw() {
    let mut t = session("ctl-show");
    let s = &mut t.s;
    let now = Instant::now();
    open_long(s);
    assert!(!s.controls_shown(), "an open starts hidden");
    assert!(has_target(s, &Target::ShowControls));
    assert!(!has_target(s, &Target::HideControls));
    let r = s.on_tap(Some(&Target::ShowControls), now, now_secs(), no_drain);
    assert_eq!(
        r.draws,
        [Draw::Overlay],
        "a partial overlay, not a whole draw"
    );
    assert!(s.controls_shown());
    s.render(now_secs());
    assert!(has_target(s, &Target::HideControls) && has_target(s, &Target::Home));
    assert!(
        !has_target(s, &Target::NextPage),
        "no page turn while shown"
    );
    let r = s.on_tap(Some(&Target::HideControls), now, now_secs(), no_drain);
    assert_eq!(r.draws, [Draw::Overlay]);
    assert!(!s.controls_shown());
    s.render(now_secs());
    assert!(has_target(s, &Target::NextPage) && !has_target(s, &Target::Home));
    // Neither redraw touched the position.
    assert_eq!(item_page(s), 0);
}

#[test]
fn body_tap_and_swipe_while_shown_hide_without_turning() {
    let mut t = session("ctl-noturn");
    let s = &mut t.s;
    let now = Instant::now();
    open_long(s);
    goto_page(s, 2);
    for how in ["tap", "swipe", "stray page target"] {
        s.on_tap(Some(&Target::ShowControls), now, now_secs(), no_drain);
        s.render(now_secs());
        assert!(s.controls_shown());
        let g = Gesture::Swipe(Dir::Left);
        let target = match how {
            "tap" => Some(Target::HideControls),
            "swipe" => resolve(&s.view, s.frame.as_ref(), s.controls_shown(), g),
            _ => Some(Target::NextPage),
        };
        // The gesture path: a swipe resolves to hide, and the drain would not fold it as a turn.
        if how == "swipe" {
            assert_eq!(target, Some(Target::HideControls));
            let step = drain_step(&s.view, s.frame.as_ref(), true, None, Some(g), now, |g| g);
            assert!(!matches!(step, crate::coalesce::Step::Turn(_)));
        }
        let r = s.on_tap(target.as_ref(), now, now_secs(), |_, _| panic!("no drain"));
        assert_eq!(r.draws, [Draw::Overlay], "{how}");
        assert!(!s.controls_shown(), "{how}");
        assert_eq!(item_page(s), 2, "{how}: no page turned");
        s.render(now_secs());
    }
}

#[test]
fn page_turns_and_note_references_work_while_hidden() {
    let (mut t, root) = book_session("ctl-hidden");
    let s = &mut t.s;
    let now = Instant::now();
    put_book(
        &root,
        "bk1",
        "r1",
        &[text_section(0, 150)],
        json!([]),
        json!([{"id": "n1", "blocks": [{"kind": "paragraph", "text": "A footnote."}]}]),
    );
    open_bk(s, "bk1");
    assert!(!s.controls_shown());
    let r = s.on_tap(Some(&Target::NextPage), now, now_secs(), no_drain);
    assert!(matches!(
        r.draws.as_slice(),
        [Draw::Whole { turned: true, .. }]
    ));
    assert_eq!(at(s), (0, 1));
    let r = s.on_tap(Some(&Target::PrevPage), now, now_secs(), no_drain);
    assert!(matches!(
        r.draws.as_slice(),
        [Draw::Whole { turned: true, .. }]
    ));
    // A note reference opens its footnote, drawn as before; Back returns hidden to that page.
    s.on_tap(Some(&Target::NextPage), now, now_secs(), no_drain);
    let page = at(s).1;
    s.on_tap(Some(&Target::Note("n1".into())), now, now_secs(), no_drain);
    assert!(matches!(s.view, View::Note { .. }));
    s.on_tap(Some(&Target::Back), now, now_secs(), no_drain);
    assert_eq!((at(s).1, s.controls_shown()), (page, false));
}

#[test]
fn stale_touch_never_lands_on_a_newly_shown_control_and_the_hold_still_exits() {
    let mut t = session("ctl-stale");
    let s = &mut t.s;
    let wall = now_secs();
    open_long(s);
    // The finger comes down on the top band's spot; the strip is about to be shown.
    let (lx, ly) = {
        s.on_tap(Some(&Target::ShowControls), Instant::now(), wall, no_drain);
        s.render(wall);
        let p = centre_of(s, &Target::Light(2));
        s.on_tap(Some(&Target::HideControls), Instant::now(), wall, no_drain);
        s.render(wall);
        p
    };
    let g = (ui::WIDTH, ui::HEIGHT);
    let mut rec = Recogniser::new(g.0, g.1, ui::EXIT_SIZE, s.orientation);
    let light_before = s.light.selected();
    // Down is buffered ...
    assert_eq!(rec_down(&mut rec, lx, ly, 0), Some(Gesture::Down(lx, ly)));
    let t_down = Instant::now();
    // ... then a show redraw (a tap by another finger, say) finishes and stamps its quiet window.
    s.on_tap(Some(&Target::ShowControls), Instant::now(), wall, no_drain);
    s.render(wall);
    s.overlay_quiet = Some(Instant::now());
    // ... and the release arrives after it: the tap resolves against the NEW frame to Light(2).
    let tap = rec_up(&mut rec, 40).expect("a tap");
    assert_eq!(tap, Gesture::Tap(lx, ly));
    let target = resolve(&s.view, s.frame.as_ref(), s.controls_shown(), tap);
    assert_eq!(
        target,
        Some(Target::Light(2)),
        "the new control is under the finger"
    );
    let r = s.on_tap(target.as_ref(), t_down, wall, no_drain);
    assert_eq!(r, Req::default(), "dropped before it is resolved");
    assert_eq!(s.light.selected(), light_before, "the light did not change");
    assert!(s.controls_shown());
    // A touch that comes down after the redraw works.
    let r = s.on_tap(target.as_ref(), Instant::now(), wall, no_drain);
    assert!(!r.draws.is_empty());
    assert_eq!(s.light.selected(), 2);
    // The exit hold in the top-left zone fires whatever the quiet window says, shown or hidden.
    for shown in [true, false] {
        s.controls = shown;
        s.overlay_quiet = Some(Instant::now() + std::time::Duration::from_secs(60));
        let mut rec = Recogniser::new(g.0, g.1, ui::EXIT_SIZE, s.orientation);
        rec_down(&mut rec, 50, 50, 0);
        assert_eq!(rec.poll(crate::input::HOLD_MS), Some(Gesture::Exit));
        // The loop's Exit arm runs `on_exit` before any quiet check: it saves the position.
        s.on_exit();
        assert!(s.prefs.note_anchor("long").is_some());
    }
}

#[test]
fn show_and_hide_zones_get_no_touch_down_highlight() {
    let mut t = session("ctl-nohl");
    let s = &mut t.s;
    open_long(s);
    let (x, y) = centre_of(s, &Target::ShowControls);
    assert!(s.on_down(x, y, Instant::now()).draws.is_empty());
    s.on_tap(
        Some(&Target::ShowControls),
        Instant::now(),
        now_secs(),
        no_drain,
    );
    s.render(now_secs());
    let (x, y) = centre_of(s, &Target::HideControls);
    assert!(s.on_down(x, y, Instant::now()).draws.is_empty());
    let (x, y) = centre_of(s, &Target::MarkRead);
    assert_eq!(
        s.on_down(x, y, Instant::now()).draws,
        [Draw::Highlight(x, y)]
    );
}

#[test]
fn prev_next_item_follows_the_after_nav_setting() {
    let mut t = session("ctl-nav");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    cache_index(s, 5, |_| None);
    for i in 0..5 {
        cache_item(s, &format!("e{i:02}"));
    }
    open(s, "e01");
    assert!(!s.controls_shown());
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    // Setting 0 (default): stay shown after the step.
    s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
    assert_eq!(item_id(s), "e02");
    assert!(s.controls_shown());
    // Setting 1: hide.
    s.prefs.after_nav = Some(1);
    s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
    assert_eq!(item_id(s), "e01");
    assert!(!s.controls_shown());
    // A list row open is always hidden.
    s.prefs.after_nav = Some(0);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 0,
    };
    s.on_tap(Some(&Target::ReadingRow("e03".into())), now, wall, no_drain);
    assert!(!s.controls_shown());
}

#[test]
fn uncached_next_note_follows_the_setting_when_it_opens_and_opens_hidden_when_abandoned() {
    for (setting, want) in [(0u8, true), (1, false)] {
        let mut t = session("ctl-defer");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        s.prefs.after_nav = Some(setting);
        cache_index(s, 4, |_| None);
        cache_item(s, "e01");
        open(s, "e01");
        s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
        // e02 is not cached: the open is pending, the cause is kept.
        let r = s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(r.net, [NetCmd::Fetch("e02".into())]);
        assert_eq!(s.pending_nav.as_deref(), Some("e02"));
        cache_item(s, "e02");
        s.on_net(NetDone::Fetched {
            id: "e02".into(),
            ok: true,
        });
        assert_eq!(item_id(s), "e02");
        assert_eq!(s.controls_shown(), want, "setting {setting}");
        assert_eq!(s.pending_nav, None);
    }
    // Abandoned (any tap), or a failed fetch: the cause is gone, and a later ordinary open is hidden.
    let mut t = session("ctl-defer2");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    cache_index(s, 4, |_| None);
    cache_item(s, "e01");
    open(s, "e01");
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
    assert!(s.pending_nav.is_some());
    s.on_tap(None, now, wall, no_drain);
    assert_eq!(s.pending_nav, None, "a tap abandons the open and its cause");
    cache_item(s, "e02");
    s.on_net(NetDone::Fetched {
        id: "e02".into(),
        ok: true,
    });
    assert_eq!(
        item_id(s),
        "e01",
        "a late fetch of an abandoned open is ignored"
    );
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 0,
    };
    s.on_tap(Some(&Target::ReadingRow("e02".into())), now, wall, no_drain);
    assert!(!s.controls_shown(), "an ordinary open is hidden");
    // A failed deferred open clears the cause too.
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
    assert_eq!(s.pending_nav.as_deref(), Some("e03"));
    s.on_net(NetDone::Fetched {
        id: "e03".into(),
        ok: false,
    });
    assert_eq!(s.pending_nav, None);
}

#[test]
fn book_section_steps_follow_the_setting_and_toc_returns_hidden() {
    let (mut t, _root) = three_sections("ctl-sec");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
    assert_eq!(at(s), (1, 0));
    assert!(s.controls_shown(), "stay shown by default");
    s.prefs.after_nav = Some(1);
    s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
    assert!(!s.controls_shown());
    // Contents and back: hidden, same page.
    s.prefs.after_nav = Some(0);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.render(wall);
    goto_page(s, 2);
    s.on_tap(Some(&Target::Toc), now, wall, no_drain);
    assert!(matches!(s.view, View::Toc { .. }));
    s.on_tap(Some(&Target::Back), now, wall, no_drain);
    assert_eq!((at(s), s.controls_shown()), ((0, 2), false));
}

#[test]
fn home_from_a_note_and_from_a_book_go_to_the_dashboard_and_save_the_anchor() {
    let mut t = session("ctl-home");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    open_long(s);
    goto_page(s, 3);
    let a = anchor_at(s, 3);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    let r = s.on_tap(Some(&Target::Home), now, wall, no_drain);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.view, View::Dashboard);
    assert_eq!(note_anchor_of(s, "long"), a, "saved as Back does");
    // A book.
    let (mut t, _root) = three_sections("ctl-home2");
    let s = &mut t.s;
    goto_page(s, 2);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::Home), now, wall, no_drain);
    assert_eq!(s.view, View::Dashboard);
    assert!(s.open_book_src().is_none(), "closed");
    assert_eq!(s.prefs.book_anchor("bk1", "r1").map(|a| a.section), Some(0));
    assert!(s.prefs.book_anchor("bk1", "r1").unwrap().block > 0);
}

#[test]
fn list_from_a_note_opens_the_page_that_holds_it() {
    let mut t = session("ctl-list");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    cache_index(s, 200, |_| None);
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 3,
    };
    s.render(wall);
    let id = s.visible_rows()[0].clone();
    cache_item(s, &id);
    // Opened from the dashboard (it is not on screen there): list still opens its page.
    s.queue_tab = QueueId::Backlog;
    s.view = View::Dashboard;
    s.on_tap(Some(&Target::ReadingRow(id.clone())), now, wall, no_drain);
    assert!(matches!(
        &s.view,
        View::Item {
            origin: Origin::Dashboard,
            ..
        }
    ));
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Backlog,
            page: 3
        }
    );
    // Marked read while open: the page it would be on if it were still listed.
    s.on_tap(Some(&Target::ReadingRow(id.clone())), now, wall, no_drain);
    s.on_tap(Some(&Target::MarkRead), now, wall, no_drain);
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Backlog,
            page: 3
        }
    );
    // Gone from the feed: the clamped page it was opened from, or page 1 from the dashboard.
    cache_item(s, "gone");
    s.on_tap(
        Some(&Target::ReadingRow("gone".into())),
        now,
        wall,
        no_drain,
    );
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(s.view.page(), 3, "from index page 3");
    s.view = View::Dashboard;
    s.on_tap(
        Some(&Target::ReadingRow("gone".into())),
        now,
        wall,
        no_drain,
    );
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(s.view.page(), 0, "from the dashboard");
    // From a page past the end the origin clamps.
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 900,
    };
    s.on_tap(
        Some(&Target::ReadingRow("gone".into())),
        now,
        wall,
        no_drain,
    );
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    let last = {
        s.render(wall);
        s.pages() - 1
    };
    assert_eq!(s.view.page(), last);
}

#[test]
fn list_from_a_book_rejoins_the_shelf_and_finds_its_new_row() {
    let (mut t, root) = book_session("ctl-blist");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    shelf_of(&root, s, 40);
    // Open the last book from a late shelf page; opening moves it to the top of the shelf.
    let pages = s.index_frame(QueueId::Bookshelf, 0, wall).pages;
    assert!(pages > 3, "multi-page shelf");
    s.view = View::Index {
        queue: QueueId::Bookshelf,
        page: pages - 1,
    };
    s.on_tap(Some(&Target::OpenBook("bk39".into())), now, wall, no_drain);
    assert!(matches!(&s.view, View::Book { origin: Origin::Index(p), .. } if *p == pages - 1));
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Bookshelf,
            page: 0
        },
        "the row moved to page 1 on the rejoin"
    );
    assert!(s.open_book_src().is_none());
    // A row that cannot be resolved: the clamped origin page, or page 1 from the dashboard.
    s.view = View::Dashboard;
    s.on_tap(Some(&Target::OpenBook("bk05".into())), now, wall, no_drain);
    assert!(matches!(
        &s.view,
        View::Book {
            origin: Origin::Dashboard,
            ..
        }
    ));
    std::fs::remove_file(root.join("index.json")).unwrap();
    s.on_tap(Some(&Target::List), now, wall, no_drain);
    assert_eq!(s.view.page(), 0);
}

#[test]
fn light_and_rotate_keep_position_and_the_shown_state() {
    let mut t = session("ctl-lr");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    open_long(s);
    goto_page(s, 4);
    let a = anchor_at(s, 4);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::Light(2)), now, wall, no_drain);
    assert!(s.controls_shown());
    assert_eq!(item_page(s), 4);
    s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
    s.render(wall);
    assert!(s.controls_shown(), "rotate keeps the controls");
    assert_eq!(s.orientation, Orientation::Landscape);
    let l = s.layout().unwrap();
    assert_eq!(item_page(s), l.page_of(a.0, a.1), "same text position");
    // A book too.
    let (mut t, _root) = three_sections("ctl-lr2");
    let s = &mut t.s;
    goto_page(s, 3);
    let (sec, b, c, _) = s.position().unwrap();
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::Light(0)), now, wall, no_drain);
    s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
    s.render(wall);
    assert!(s.controls_shown());
    assert_eq!(at(s), (sec, sec_layout(s).page_of(b, c)));
}

#[test]
fn settings_round_trip_and_wake_return_hidden_to_the_same_page() {
    let mut t = session("ctl-rt");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    open_long(s);
    goto_page(s, 3);
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_tap(Some(&Target::Settings), now, wall, no_drain);
    s.on_tap(Some(&Target::Back), now, wall, no_drain);
    s.render(wall);
    assert!(matches!(s.view, View::Item { .. }));
    assert_eq!((item_page(s), s.controls_shown()), (3, false));
    // Away and wake with the controls shown: hidden after the wake.
    s.on_tap(Some(&Target::ShowControls), now, wall, no_drain);
    s.on_power(wall);
    assert!(s.light.away());
    s.on_power(wall);
    assert!(!s.light.away());
    assert_eq!((item_page(s), s.controls_shown()), (3, false));
}

#[test]
fn late_image_reflow_keeps_the_shown_state_and_the_text_position() {
    let (mut t, root) = book_session("ctl-img");
    let (w, h) = (300usize, 1200usize);
    let mut sec = text_section(0, 100);
    sec.insert(
        2,
        json!({"kind": "image", "src": "bk1/r1/img/0.pgm", "alt": "pic", "w": w, "h": h}),
    );
    put_book(&root, "bk1", "r1", &[sec], json!([]), json!([]));
    let s = &mut t.s;
    open_bk(s, "bk1");
    let target_page = sec_layout(s).page_of(61, 0);
    goto_page(s, target_page);
    let (_, b, c, _) = s.position().unwrap();
    s.on_tap(
        Some(&Target::ShowControls),
        Instant::now(),
        now_secs(),
        no_drain,
    );
    let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
    pgm.extend(vec![0x80u8; w * h]);
    std::fs::write(root.join("bk1/r1/img/0.pgm"), pgm).unwrap();
    assert!(s.refresh_images());
    s.render(now_secs());
    assert!(s.controls_shown(), "still shown after the reflow");
    assert!(has_target(s, &Target::HideControls));
    assert_eq!(at(s).1, sec_layout(s).page_of(b, c), "text did not move");
}

#[test]
fn a_slow_light_write_does_not_delay_the_next_tap() {
    use crate::effects::tests::kit;
    use std::time::Duration;
    let mut t = session("slowlight");
    let s = &mut t.s;
    let k = kit();
    s.fx = Box::new(k.w);
    // The first light write blocks on the gate; the second tap is handled while it is in flight.
    tap(s, Target::Light(2));
    assert!(k.started.recv_timeout(Duration::from_secs(5)).is_ok());
    tap(s, Target::Light(0));
    assert_eq!(s.light.selected(), 0, "the second tap was handled");
    assert!(!s.fx.light_idle(), "its write is pending");
    k.release.send(()).unwrap();
    k.release.send(()).unwrap();
    for _ in 0..2 {
        let d = k.done.recv_timeout(Duration::from_secs(5)).unwrap();
        s.on_fx(d);
    }
    assert!(s.fx.light_idle());
    s.fx.close();
    let calls = k.calls.lock().unwrap().clone();
    assert_eq!(
        calls[calls.len() - 2..],
        ["set flIntensity 0", "backlight off"]
    );
}

// ---- search ----

fn book_row(title: &str, author: &str, id: Option<&str>) -> BookEntry {
    BookEntry {
        title: title.into(),
        author: Some(author.into()),
        path: format!("/mnt/us/documents/{title}.azw3"),
        last_access: None,
        percent: None,
        book: id.map(String::from),
    }
}

fn rows(ids: &[&str]) -> Vec<Target> {
    ids.iter()
        .map(|i| Target::ReadingRow((*i).into()))
        .collect()
}

/// Every result across the pages (ends back on page 0).
fn all_results(s: &mut Session) -> Vec<Target> {
    let mut out = result_targets(s);
    while s.view.turned_page(&Target::NextPage, s.pages()).is_some() {
        press(s, Target::NextPage);
        out.extend(result_targets(s));
    }
    while s.view.page() > 0 {
        press(s, Target::PrevPage);
    }
    out
}

fn search_session(tag: &str) -> T {
    let mut t = session(tag);
    cache_index_sets(
        &t.s,
        &[
            ("a1", &["today", "works"]),
            ("b2", &["works"]),
            ("c3", &["works"]),
            ("d4", &["backlog"]),
        ],
    );
    t.s.books = vec![
        book_row("Title Stock", "Ann Author", None),
        book_row("Title Converted", "Bob Writer", Some("bk1")),
    ];
    press_open_search(&mut t.s);
    t
}

fn press_open_search(s: &mut Session) {
    s.view = View::Dashboard;
    press(s, Target::Search);
    assert!(matches!(s.view, View::Search { .. }), "{:?}", s.view);
}

#[test]
fn search_types_filters_backspaces_and_clears() {
    let mut t = search_session("search-type");
    let s = &mut t.s;
    assert!(result_targets(s).is_empty(), "an empty query shows nothing");
    type_text(s, "title");
    // Queue order Today, Works, Backlog (a1 once, under Today), then the books.
    let all = [
        rows(&["a1", "b2", "c3", "d4"]),
        vec![
            Target::Book("/mnt/us/documents/Title Stock.azw3".into()),
            Target::OpenBook("bk1".into()),
        ],
    ]
    .concat();
    assert_eq!(all_results(s), all);
    type_text(s, " b2");
    assert_eq!(result_targets(s), rows(&["b2"]));
    for _ in 0..3 {
        press(s, Target::KeyBackspace);
    }
    assert_eq!(all_results(s), all, "backspace widens again");
    type_text(s, " bob");
    // Multi-term: every term in some field (title and author both count).
    assert_eq!(result_targets(s), [Target::OpenBook("bk1".into())]);
    press(s, Target::KeyClear);
    assert!(matches!(&s.view, View::Search { query, .. } if query.is_empty()));
    assert!(result_targets(s).is_empty());
    // Nothing to delete or clear: nothing to draw.
    let r = press(s, Target::KeyBackspace);
    assert_eq!(r, Req::default());
}

#[test]
fn search_keystroke_is_a_partial_of_the_search_rects_not_a_whole_frame() {
    let mut t = search_session("search-partial");
    let s = &mut t.s;
    let r = press(s, Target::Key('t'));
    assert_eq!(r.draws, [Draw::Search], "no whole-frame draw");
    let f = s.frame.as_ref().unwrap();
    assert_eq!(f.dynamic, ui::search_rects(s.orientation).to_vec());
    // Not subject to the page-turn quiet window: a key right after a page turn still types.
    s.turn_quiet = Some(Instant::now() + std::time::Duration::from_secs(60));
    let r = press(s, Target::Key('i'));
    assert_eq!(r.draws, [Draw::Search]);
    assert!(matches!(&s.view, View::Search { query, .. } if query == "ti"));
}

#[test]
fn search_pages_through_many_results() {
    let mut t = session("search-page");
    cache_index(&t.s, 40, |_| Some("backlog"));
    press_open_search(&mut t.s);
    let s = &mut t.s;
    type_text(s, "entry");
    assert!(s.pages() > 1, "40 rows page");
    let first = result_targets(s);
    let r = press(s, Target::NextPage);
    assert_eq!(r.draws, [Draw::Search]);
    assert_eq!(s.view.page(), 1);
    assert_ne!(result_targets(s), first);
    press(s, Target::PrevPage);
    assert_eq!(result_targets(s), first);
    // A query edit resets the page.
    press(s, Target::NextPage);
    press(s, Target::Key(' '));
    assert_eq!(s.view.page(), 0);
}

#[test]
fn search_opens_a_result_and_list_returns_to_the_same_query_and_page() {
    let mut t = session("search-list");
    cache_index(&t.s, 40, |_| Some("backlog"));
    press_open_search(&mut t.s);
    let s = &mut t.s;
    type_text(s, "entry");
    press(s, Target::NextPage);
    let page = s.view.page();
    let shown = result_targets(s);
    let Some(Target::ReadingRow(open_id)) = shown.first().cloned() else {
        panic!("no row on the page");
    };
    cache_item(s, &open_id);
    press(s, shown[0].clone());
    assert!(matches!(
        &s.view,
        View::Item {
            origin: Origin::Search,
            queue: QueueId::Backlog,
            ..
        }
    ));
    // The controls are hidden on open: show them, then `list`.
    press(s, Target::ShowControls);
    let r = press(s, Target::List);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    match &s.view {
        View::Search { query, page: p, .. } => assert_eq!((query.as_str(), *p), ("entry", page)),
        v => panic!("not search: {v:?}"),
    }
    assert_eq!(result_targets(s), shown, "the same results come back");
    // Home still goes to the dashboard.
    press(s, shown[0].clone());
    press(s, Target::ShowControls);
    press(s, Target::Home);
    assert_eq!(s.view, View::Dashboard);
    // Reopening shows the last query and page again.
    press(s, Target::Search);
    assert!(
        matches!(&s.view, View::Search { query, page: p, .. } if query == "entry" && *p == page)
    );
}

#[test]
fn search_prev_next_walk_the_queue_the_row_showed() {
    let mut t = search_session("search-queue");
    let s = &mut t.s;
    for id in ["a1", "b2", "c3"] {
        cache_item(s, id);
    }
    type_text(s, "title");
    // c3 is shown under Works: prev from it is b2 (Works order is a1, b2, c3).
    press(s, Target::ReadingRow("c3".into()));
    assert!(matches!(
        &s.view,
        View::Item {
            queue: QueueId::Works,
            origin: Origin::Search,
            ..
        }
    ));
    press(s, Target::ShowControls);
    press(s, Target::PrevItem);
    assert_eq!(item_id(s), "b2");
    assert!(matches!(
        &s.view,
        View::Item {
            queue: QueueId::Works,
            origin: Origin::Search,
            ..
        }
    ));
    // a1 is in Today and Works but its row showed Today (prev/next left the controls shown).
    press(s, Target::List);
    press(s, Target::ReadingRow("a1".into()));
    assert!(matches!(
        &s.view,
        View::Item {
            queue: QueueId::Today,
            ..
        }
    ));
}

#[test]
fn search_cold_note_fetches_then_opens_with_the_search_origin() {
    let mut t = search_session("search-cold-note");
    let s = &mut t.s;
    type_text(s, "d4");
    let r = press(s, Target::ReadingRow("d4".into()));
    assert_eq!(r.net, [NetCmd::Fetch("d4".into())]);
    assert!(matches!(s.view, View::Search { .. }), "stays on search");
    assert_eq!(s.pending.as_deref(), Some("d4"));
    cache_item(s, "d4");
    s.on_net(NetDone::Fetched {
        id: "d4".into(),
        ok: true,
    });
    assert!(matches!(
        &s.view,
        View::Item {
            origin: Origin::Search,
            queue: QueueId::Backlog,
            ..
        }
    ));
}

#[test]
fn search_cold_book_opens_when_its_job_completes_with_the_search_origin() {
    let (mut t, root) = book_session("search-cold-book");
    t.s.books = vec![book_row("Title Converted", "Bob Writer", Some("bk1"))];
    press_open_search(&mut t.s);
    let s = &mut t.s;
    type_text(s, "converted");
    let r = press(s, Target::OpenBook("bk1".into()));
    assert_eq!(r.net, [NetCmd::BookOpen("bk1".into())]);
    assert!(matches!(s.view, View::Search { .. }));
    put_book(
        &root,
        "bk1",
        "r1",
        &[text_section(0, 150)],
        serde_json::json!([]),
        serde_json::json!([]),
    );
    s.on_net(NetDone::BookOpened {
        id: "bk1".into(),
        ok: true,
    });
    assert!(matches!(
        &s.view,
        View::Book {
            origin: Origin::Search,
            ..
        }
    ));
    // `list` returns to the same search.
    s.render(now_secs());
    press(s, Target::ShowControls);
    press(s, Target::List);
    assert!(matches!(&s.view, View::Search { query, .. } if query == "converted"));
}

#[test]
fn search_stock_row_uses_the_hand_off_and_settings_returns_to_search() {
    let mut t = search_session("search-stock");
    let s = &mut t.s;
    type_text(s, "stock");
    press(s, Target::Settings);
    assert!(matches!(s.view, View::Settings { .. }));
    press(s, Target::Back);
    assert!(matches!(&s.view, View::Search { query, .. } if query == "stock"));
    press(s, Target::Book("/mnt/us/documents/Title Stock.azw3".into()));
    assert_eq!(
        s.after,
        crate::event_loop::After::OpenBook("/mnt/us/documents/Title Stock.azw3".into())
    );
}

#[test]
fn search_rows_hold_one_snapshot_while_a_refresh_or_shelf_result_lands() {
    let mut t = search_session("search-snapshot");
    let s = &mut t.s;
    type_text(s, "title");
    let before = result_targets(s);
    let pixels = s.frame.as_ref().unwrap().surface.clone();
    // The index and the Bookshelf change underneath.
    cache_index_sets(s, &[("zz", &["today"])]);
    s.books.clear();
    let r = s.on_net(NetDone::Refreshed(Ok(())));
    assert!(r.draws.is_empty(), "no draw over the search view");
    s.on_net(NetDone::BookIndex);
    let r = s.on_shelf(ShelfResult {
        rows: Ok(vec![book_row("Other", "X", None)]),
        diag: Vec::new(),
    });
    assert!(r.draws.is_empty());
    s.render(now_secs());
    assert_eq!(result_targets(s), before, "hit map still from the snapshot");
    assert!(s.frame.as_ref().unwrap().surface == pixels, "pixels too");
    // Reopened, search reads the new rows.
    press(s, Target::Home);
    press(s, Target::Search);
    assert_eq!(result_targets(s), rows(&["zz"]));
}

#[test]
fn search_rotate_and_home() {
    let mut t = search_session("search-rotate");
    let s = &mut t.s;
    type_text(s, "title");
    let r = press(s, Target::Rotate);
    assert!(
        matches!(r.draws[..], [Draw::Whole { .. }]),
        "a whole redraw"
    );
    assert!(matches!(&s.view, View::Search { query, page: 0, .. } if query == "title"));
    assert_eq!(s.orientation, Orientation::Landscape);
    press(s, Target::Home);
    assert_eq!(s.view, View::Dashboard);
}
