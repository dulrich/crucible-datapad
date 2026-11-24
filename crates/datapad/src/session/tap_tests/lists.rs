//! Tap tests: a list reopening on its last page.

use crate::session::testkit::*;
use crate::session::Session;
use crate::view::View;
use feeds::cache::now_secs;
use std::time::Instant;
use ui::{QueueId, Target};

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
