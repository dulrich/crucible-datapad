//! Tap tests: the Bookshelf list and its off-loop reads.

use crate::bookshelf::ShelfResult;
use crate::session::testkit::*;
use crate::sysops::tests::Fake;
use crate::view::View;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use ui::{BookEntry, QueueId, Target};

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
    s.on_tap(Some(&Target::LocalBooks), Instant::now(), 0, no_drain);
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
