//! The Shelf and the online lists: requests, answers, notices and opening.

use super::*;
use crate::net::{Job, NetDone};
use crate::session::testkit::*;
use crate::session::Draw;
use crate::view::View;
use feeds::models::{book_id, BookIndexEntry, BookLetter, BookSort};
use std::time::Instant;
use ui::{BookEntry, QueueId, Target};

const TOTAL: u32 = 200;

fn entry(i: u32) -> BookIndexEntry {
    BookIndexEntry {
        id: format!("on{i:03}"),
        title: format!("Online {i:03}"),
        author: Some("A. Writer".into()),
        stem: format!("on{i:03}"),
        rev: "r1".into(),
        collection: "classics".into(),
    }
}

/// The exporter's page for `q` of a list of `total` books (`A` at 0, `M` at 100).
fn page_of(q: &BookListQuery, total: u32) -> BookList {
    let end = total.min(q.offset + q.limit);
    BookList {
        total,
        offset: q.offset,
        books: (q.offset.min(end)..end).map(entry).collect(),
        letters: [('A', 0), ('M', 100)]
            .into_iter()
            .filter(|(_, at)| *at < total)
            .map(|(letter, offset)| BookLetter { letter, offset })
            .collect(),
    }
}

/// The one list request in `req`.
fn asked(req: &Req) -> BookListQuery {
    match req.net.as_slice() {
        [NetCmd::Job(Job::Browse(q))] => q.clone(),
        n => panic!("not one list request: {n:?}"),
    }
}

fn answer(s: &mut Session, q: BookListQuery, total: u32) -> Req {
    let result = Ok(page_of(&q, total));
    let r = s.on_net(NetDone::BookList { query: q, result });
    s.render(0);
    r
}

fn fail(s: &mut Session, q: BookListQuery, e: BrowseErr) {
    let r = s.on_net(NetDone::BookList {
        query: q,
        result: Err(e),
    });
    assert_eq!(r.draws.len(), 1, "an error is drawn at once");
    s.render(0);
}

/// The notice of the Browse view on screen.
fn shown(s: &Session) -> Option<(&'static str, bool)> {
    let (base, at, n) = s.browse_need().expect("a browse view");
    let covered = covers(s.browse.held.as_ref(), &base, at, n);
    let total = s.held_list().map(|l| l.total);
    notice(
        covered,
        total == Some(0),
        s.browse.failed.as_ref().map(|(_, e)| *e),
        s.browse.answered,
    )
}

fn offset(s: &Session) -> u32 {
    match &s.view {
        View::Browse(b) => b.offset,
        v => panic!("not a list: {v:?}"),
    }
}

fn row_ids(s: &Session) -> Vec<String> {
    s.frame
        .iter()
        .flat_map(|f| f.targets.iter())
        .filter_map(|(_, t)| match t {
            Target::OpenBook(id) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// Dashboard tab, Shelf, `All books`: the list on screen and its first request.
fn all_books(s: &mut Session) -> BookListQuery {
    s.queue_tab = QueueId::Bookshelf;
    tap(s, Target::Queue(QueueId::Bookshelf));
    assert!(matches!(s.view, View::Shelf { .. }));
    assert!(!s.browsing());
    asked(&press(s, Target::Collection(None)))
}

/// What the worker does for a browsed `BookOpen`, then its report.
fn arrive(t_root: &std::path::Path, s: &mut Session, e: &BookIndexEntry) -> Req {
    put_book(
        t_root,
        &e.id,
        &e.rev,
        &[text_section(0, 20)],
        serde_json::json!([]),
        serde_json::json!([]),
    );
    assert!(s.store.upsert_entry(e));
    let r = s.on_net(NetDone::BookOpened {
        id: e.id.clone(),
        ok: true,
    });
    s.render(0);
    r
}

#[test]
fn shelf_to_a_book_and_back_keeps_the_rows() {
    let (mut t, root) = book_session("shelfwalk");
    let s = &mut t.s;
    let n = ui::browse_rows(s.orientation);
    let cached = serde_json::json!({"collections": [{"name": "classics", "books": TOTAL}]});
    std::fs::write(root.join("collections.json"), cached.to_string()).unwrap();
    s.queue_tab = QueueId::Bookshelf;
    tap(s, Target::Queue(QueueId::Bookshelf));
    let classics = Some("classics".into());
    let q = asked(&press(s, Target::Collection(classics.clone())));
    assert_eq!((q.offset, q.limit, q.collection.clone()), (0, 64, classics));
    assert!(s.browsing());
    answer(s, q, TOTAL);
    assert_eq!(row_ids(s)[0], "on000");

    assert!(tap(s, Target::NextPage).net.is_empty(), "held");
    assert_eq!((offset(s), row_ids(s)[0].clone()), (n, format!("on{n:03}")));
    assert!(tap(s, Target::PrevPage).net.is_empty());
    assert_eq!(offset(s), 0);

    press(s, Target::Letters);
    let q = asked(&press(s, Target::Letter('M')));
    assert_eq!((offset(s), q.offset), (100, 100));
    answer(s, q, TOTAL);
    let rows = row_ids(s);
    assert_eq!(rows[0], "on100");

    let req = press(s, Target::OpenBook("on100".into()));
    assert_eq!(
        req.net,
        [NetCmd::Job(Job::BookOpen(entry(100).id, Some(entry(100))))]
    );
    assert_eq!(s.pending_book.as_deref(), Some("on100"));
    arrive(&root, s, &entry(100));
    assert_eq!(at(s), (0, 0));

    let req = tap(s, Target::Back);
    assert!(req.net.is_empty(), "{req:?}");
    assert_eq!((offset(s), row_ids(s)), (100, rows));
}

#[test]
fn a_browsed_book_opens_from_the_local_list_without_the_network() {
    let (mut t, root) = book_session("shelfoffline");
    let s = &mut t.s;
    let q = all_books(s);
    answer(s, q, TOTAL);
    press(s, Target::OpenBook("on001".into()));
    arrive(&root, s, &entry(1));
    tap(s, Target::Back);
    tap(s, Target::Home);
    tap(s, Target::Queue(QueueId::Bookshelf));
    press(s, Target::LocalBooks);
    press(s, Target::OpenBook("on001".into()));
    assert_eq!(at(s), (0, 0));
}

#[test]
fn a_stored_copy_of_an_older_rev_opens_at_once_and_is_fetched_behind() {
    let (mut t, root) = book_session("shelfrev");
    let s = &mut t.s;
    put_book(
        &root,
        "on002",
        "r0",
        &[text_section(0, 20)],
        serde_json::json!([]),
        serde_json::json!([]),
    );
    let q = all_books(s);
    answer(s, q, TOTAL);
    let req = press(s, Target::OpenBook("on002".into()));
    assert_eq!(
        req.net,
        [NetCmd::Job(Job::BookOpen(entry(2).id, Some(entry(2))))]
    );
    assert_eq!(at(s), (0, 0));
}

#[test]
fn a_late_answer_is_dropped() {
    let mut t = session("shelflate");
    let s = &mut t.s;
    let first = all_books(s);
    let second = asked(&tap(s, Target::Sort(BookSort::Title)));
    assert_eq!(second.sort, BookSort::Title);
    let r = answer(s, first, TOTAL);
    assert!(r.draws.is_empty() && r.net.is_empty(), "{r:?}");
    assert!(row_ids(s).is_empty());
    assert_eq!(s.browse.pending, Some(second.clone()));
    answer(s, second, TOTAL);
    assert_eq!(row_ids(s)[0], "on000");
}

#[test]
fn a_new_request_clears_the_old_failure() {
    let mut t = session("shelffailed");
    let s = &mut t.s;
    let q = all_books(s);
    fail(s, q, BrowseErr::NoConnection);
    assert_eq!(shown(s), Some(("No connection to the library", true)));
    let q = asked(&tap(s, Target::Sort(BookSort::Title)));
    assert_eq!(s.browse.failed, None);
    assert_eq!(shown(s), Some(("Connecting to the library\u{2026}", false)));
    answer(s, q, TOTAL);
    assert_eq!(shown(s), None);
}

#[test]
fn each_notice_and_the_error_tap() {
    let mut t = session("shelfnotice");
    let s = &mut t.s;
    let q = all_books(s);
    assert_eq!(shown(s), Some(("Connecting to the library\u{2026}", false)));
    fail(s, q, BrowseErr::NotServed);
    assert_eq!(shown(s), Some(("Books are not available right now", true)));
    // Not retried by itself.
    assert!(s.on_tap(None, Instant::now(), 0, no_drain).net.is_empty());
    let q = asked(&press(s, Target::Retry));
    // No page has arrived yet, so this is still the first wait.
    assert_eq!(shown(s), Some(("Connecting to the library\u{2026}", false)));
    answer(s, q, TOTAL);
    let q = asked(&tap(s, Target::Sort(BookSort::Title)));
    assert_eq!(shown(s), Some(("Loading\u{2026}", false)));
    answer(s, q, 0);
    assert_eq!(shown(s), Some(("No books found", false)));
}

#[test]
fn an_answer_past_the_end_moves_to_the_last_page() {
    let mut t = session("shelfshrunk");
    let s = &mut t.s;
    let n = ui::browse_rows(s.orientation);
    let q = all_books(s);
    answer(s, q, TOTAL);
    press(s, Target::Letters);
    let q = asked(&press(s, Target::Letter('M')));
    answer(s, q, 50);
    assert_eq!(offset(s), 49 / n * n);
}

#[test]
fn leaving_and_away_forget_the_request_and_a_wake_asks_again() {
    let mut t = session("shelfaway");
    let s = &mut t.s;
    let q = all_books(s);
    tap(s, Target::Home);
    assert!(!s.browsing());
    assert_eq!(s.browse.pending, None);
    assert!(answer(s, q, TOTAL).draws.is_empty());

    let q = all_books(s);
    let r = s.on_power(0);
    assert!(!s.browsing());
    assert_eq!(s.browse.pending, None);
    assert!(!r
        .net
        .iter()
        .any(|c| matches!(c, NetCmd::Job(Job::Browse(_)))));
    assert!(answer(s, q.clone(), TOTAL).draws.is_empty());
    let r = s.on_power(1);
    assert!(r.net.contains(&NetCmd::Job(Job::Browse(q))), "{r:?}");
    assert!(s.browsing());
}

#[test]
fn the_library_key_sends_a_non_blank_query_and_search_returns_to_the_shelf() {
    let mut t = session("shelflibrary");
    let s = &mut t.s;
    tap(s, Target::Search);
    type_text(s, " ");
    assert!(press(s, Target::SearchLibrary).net.is_empty());
    assert!(matches!(s.view, View::Search { .. }));
    type_text(s, "ab");
    let q = asked(&press(s, Target::SearchLibrary));
    assert_eq!((q.q.as_str(), q.collection.as_deref()), (" ab", None));
    answer(s, q, TOTAL);
    // `list` returns to the search it came from.
    tap(s, Target::List);
    assert!(matches!(s.view, View::Search { .. }));
    press(s, Target::SearchLibrary);
    // The magnifier of an online list opens a search whose origin is the Shelf.
    press(s, Target::Search);
    match &s.view {
        View::Search { from, .. } => assert_eq!(**from, View::Shelf { page: 0 }),
        v => panic!("not search: {v:?}"),
    }
    tap(s, Target::Back);
    assert!(matches!(s.view, View::Shelf { .. }));
}

#[test]
fn paging_back_past_the_held_rows_asks_for_the_page_ending_there() {
    let mut t = session("shelfback");
    let s = &mut t.s;
    let n = ui::browse_rows(s.orientation);
    let q = all_books(s);
    answer(s, q, TOTAL);
    press(s, Target::Letters);
    let q = asked(&press(s, Target::Letter('M')));
    answer(s, q, TOTAL);
    let r = tap(s, Target::PrevPage);
    assert_eq!(offset(s), 100 - n);
    assert_eq!(asked(&r).offset, 100 - n + n - 64);
    assert!(!r.draws.is_empty() && r.draws.iter().any(|d| matches!(d, Draw::Whole { .. })));
}

#[test]
fn another_tap_abandons_a_busy_row() {
    let mut t = session("shelfabandon");
    let s = &mut t.s;
    let q = all_books(s);
    answer(s, q, TOTAL);
    press(s, Target::OpenBook("on000".into()));
    let r = s.on_tap(None, Instant::now(), 0, no_drain);
    assert_eq!(s.pending_book, None);
    assert_eq!(r.draws.len(), 1, "{r:?}");
}

#[test]
fn a_failed_cc_db_read_keeps_the_shared_ids() {
    let mut t = session("shelfids");
    let s = &mut t.s;
    let row = BookEntry {
        title: "A".into(),
        author: None,
        path: "/mnt/us/documents/A_1.kfx".into(),
        last_access: None,
        percent: None,
        book: None,
    };
    s.apply_books(Ok(vec![row]));
    let want = Some(vec![book_id("A_1")]);
    assert_eq!(*crate::net::lock(&s.shelf_ids), want);
    s.apply_books(Err("locked".into()));
    assert_eq!(*crate::net::lock(&s.shelf_ids), want);
}

/// A file the memo holds is read again only after the net event that follows its write.
#[test]
fn book_files_and_quote_sets_are_parsed_once_per_write() {
    let (mut t, root) = book_session("shelfmemo");
    let s = &mut t.s;
    let write = |s: &Session, n: u32| {
        let books: Vec<_> = (0..n).map(entry).collect();
        let index = serde_json::json!({ "books": books });
        std::fs::write(root.join("index.json"), index.to_string()).unwrap();
        let cols = serde_json::json!({"collections": [{"name": "classics", "books": n}]});
        std::fs::write(root.join("collections.json"), cols.to_string()).unwrap();
        let sets = serde_json::json!([{"id": "a", "label": "a", "count": n}]);
        let key = crate::away::K_AWAY_SETS;
        s.cache.write(key, &sets.to_string()).unwrap();
    };
    let held = |s: &Session| {
        let index = s.memo.book_index(&s.store);
        let cols = s.memo.collections(&s.store);
        (
            index.as_ref().as_ref().map_or(0, |i| i.books.len()),
            cols.collections[0].books,
            s.memo.quote_sets(&s.cache)[0].count,
        )
    };
    write(s, 1);
    s.on_net(NetDone::BookIndex);
    assert_eq!(held(s), (1, 1, 1));
    write(s, 2);
    s.join_rows();
    assert_eq!((held(s), s.books.len()), ((1, 1, 1), 1), "no event yet");
    // The book lookups of a refresh are still to come.
    s.on_net(NetDone::Refreshed(Ok(())));
    assert_eq!(held(s), (1, 1, 2));
    s.on_net(NetDone::BookOpened {
        id: "on000".into(),
        ok: false,
    });
    assert_eq!((held(s), s.books.len()), ((2, 1, 2), 2));
    s.on_net(NetDone::BookIndex);
    assert_eq!(held(s), (2, 2, 2));
}
