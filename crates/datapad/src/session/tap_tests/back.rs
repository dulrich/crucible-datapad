//! Tap tests: Back and page turns from each view that holds the view it was opened from.

use crate::net::NetDone;
use crate::session::testkit::*;
use crate::session::Session;
use crate::view::tests::item;
use crate::view::View;
use feeds::cache::now_secs;
use ui::{QueueId, Target};

fn index(queue: QueueId, page: usize) -> View {
    View::Index { queue, page }
}

/// Put `view` on screen with `pages` pages, tap `t` and answer the view it leads to.
fn step(s: &mut Session, view: View, pages: usize, t: Target) -> View {
    s.view = view;
    s.frame = Some(paged_frame(pages));
    s.on_tap(Some(&t), std::time::Instant::now(), now_secs(), no_drain);
    s.view.clone()
}

fn note(page: usize, from: View) -> View {
    View::Item {
        item: item(),
        page,
        from: Box::new(from),
        queue: QueueId::Today,
    }
}

#[test]
fn index_and_item_pages_turn_and_back_returns_to_the_index_page() {
    let mut t = session("back-index");
    let s = &mut t.s;
    cache_index(s, 200, |_| Some("today"));
    let at = |page| index(QueueId::Today, page);
    assert_eq!(step(s, at(0), 3, Target::PrevPage), at(0), "clamped");
    assert_eq!(step(s, at(0), 3, Target::NextPage), at(1));
    assert_eq!(step(s, at(2), 3, Target::NextPage), at(2), "clamped");
    let first = note(0, at(0));
    assert_eq!(step(s, first.clone(), 1, Target::NextPage), first);
    assert_eq!(step(s, first, 1, Target::Back), at(0));
    let second = note(1, at(2));
    assert_eq!(step(s, second.clone(), 4, Target::Back), at(2));
    let next = step(s, second, 4, Target::NextPage);
    assert_eq!(next, note(2, at(2)));
    assert_eq!(step(s, next, 4, Target::Back), at(2));
    // A remembered page beyond the (re-paginated) index clamps to the last real page.
    let last = s.index_frame(QueueId::Today, 0, now_secs()).pages - 1;
    assert_eq!(step(s, note(0, at(last + 3)), 1, Target::Back), at(last));
}

#[test]
fn item_from_the_dashboard_keeps_it_over_a_page_turn_and_back() {
    let mut t = session("back-dash");
    let s = &mut t.s;
    let it = note(1, View::Dashboard);
    assert_eq!(step(s, it.clone(), 4, Target::Back), View::Dashboard);
    let next = step(s, it, 4, Target::NextPage);
    assert_eq!(next, note(2, View::Dashboard));
    assert_eq!(step(s, next, 4, Target::Back), View::Dashboard);
}

#[test]
fn book_page_turns_and_back_returns_to_its_shelf_page() {
    let (mut t, root) = book_session("back-book");
    let s = &mut t.s;
    shelf_of(&root, s, 40);
    s.view = index(QueueId::Bookshelf, 1);
    tap(s, Target::OpenBook("bk05".into()));
    goto_page(s, 3);
    tap(s, Target::NextPage);
    assert_eq!(at(s), (0, 4));
    tap(s, Target::Back);
    assert_eq!(s.view, index(QueueId::Bookshelf, 1));
}

#[test]
fn back_to_search_keeps_the_query_and_page_and_reads_the_rows_again() {
    let mut t = session("back-search");
    let s = &mut t.s;
    cache_index(s, 40, |_| Some("backlog"));
    s.view = index(QueueId::Backlog, 1);
    tap(s, Target::Search);
    type_text(s, "entry");
    press(s, Target::NextPage);
    let (search, pages) = (s.view.clone(), s.pages());
    assert_eq!(search.page(), 1);
    assert_eq!(step(s, search.clone(), 3, Target::NextPage).page(), 2);
    assert_eq!(step(s, search.clone(), 2, Target::NextPage), search);
    s.render(now_secs());
    let row = result_targets(s)[0].clone();
    for i in 0..40 {
        cache_item(s, &format!("e{i:02}"));
    }
    press(s, row);
    assert_eq!(s.view.from(), Some(&search));
    cache_index(s, 90, |_| Some("backlog"));
    s.on_net(NetDone::Refreshed(Ok(())));
    tap(s, Target::Back);
    assert_eq!(s.view, search, "query, page and the list under it");
    assert!(s.pages() > pages, "the snapshot was read again");
    tap(s, Target::Back);
    assert_eq!(s.view, index(QueueId::Backlog, 1));
}
