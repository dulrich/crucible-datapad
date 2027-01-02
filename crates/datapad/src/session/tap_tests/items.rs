//! Tap tests: an open item, next/prev and Back across index pages.

use crate::net::{Job, NetDone};
use crate::sched::Wave;
use crate::session::testkit::*;
use crate::session::{NetCmd, Req};
use crate::view::View;
use feeds::cache::now_secs;
use std::time::Instant;
use ui::{QueueId, Target};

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
    assert_eq!(r.net, [NetCmd::Job(Job::Fetch("e02".into()))]);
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
                from,
                ..
            } if **from == View::Index { queue: QueueId::Backlog, page: 0 }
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
