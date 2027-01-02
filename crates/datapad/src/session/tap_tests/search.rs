//! Tap tests: the search view.

use crate::bookshelf::ShelfResult;
use crate::net::{Job, NetDone};
use crate::sched::Wave;
use crate::session::testkit::*;
use crate::session::{Draw, NetCmd, Req, Session};
use crate::view::View;
use feeds::cache::now_secs;
use screen::Orientation;
use std::time::Instant;
use ui::{BookEntry, QueueId, Target};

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
            from,
            queue: QueueId::Backlog,
            ..
        } if matches!(**from, View::Search { .. })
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
            from,
            ..
        } if matches!(**from, View::Search { .. })
    ));
    press(s, Target::ShowControls);
    press(s, Target::PrevItem);
    assert_eq!(item_id(s), "b2");
    assert!(matches!(
        &s.view,
        View::Item {
            queue: QueueId::Works,
            from,
            ..
        } if matches!(**from, View::Search { .. })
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
    assert_eq!(r.net, [NetCmd::Job(Job::Fetch("d4".into()))]);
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
            from,
            queue: QueueId::Backlog,
            ..
        } if matches!(**from, View::Search { .. })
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
    assert_eq!(r.net, [NetCmd::Job(Job::BookOpen("bk1".into(), None))]);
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
            from,
            ..
        } if matches!(**from, View::Search { .. })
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

#[test]
fn search_rows_are_read_again_when_a_reader_returns_to_search() {
    let mut t = search_session("search-reentry");
    let s = &mut t.s;
    type_text(s, "title");
    let shown = result_targets(s);
    let Some(Target::ReadingRow(open_id)) = shown.first().cloned() else {
        panic!("no reading row on the page");
    };
    cache_item(s, &open_id);
    press(s, shown[0].clone());
    assert!(matches!(
        &s.view,
        View::Item {
            from,
            ..
        } if matches!(**from, View::Search { .. })
    ));
    // The index changes while the reader is open.
    cache_index_sets(s, &[(open_id.as_str(), &["today"]), ("zz", &["today"])]);
    // As in production, the refresh that wrote the file reports `Refreshed`.
    s.on_net(NetDone::Refreshed(Ok(())));
    press(s, Target::ShowControls);
    press(s, Target::List);
    assert!(matches!(&s.view, View::Search { query, .. } if query == "title"));
    assert!(
        result_targets(s).contains(&Target::ReadingRow("zz".into())),
        "the snapshot was read again on re-entry"
    );
}

#[test]
fn search_remembers_the_clamped_page_not_the_requested_one() {
    let mut t = search_session("search-clamped");
    let s = &mut t.s;
    type_text(s, "title");
    s.view.set_page(99);
    s.render(now_secs());
    let View::Search { page: shown, .. } = &s.view else {
        panic!("not search: {:?}", s.view);
    };
    let shown = *shown;
    assert_ne!(shown, 99, "the render clamps the page");
    press(s, Target::Home);
    press(s, Target::Search);
    assert!(matches!(&s.view, View::Search { page, .. } if *page == shown));
}

#[test]
fn search_query_is_never_written_to_the_state_file() {
    let mut t = search_session("search-memory-only");
    let s = &mut t.s;
    type_text(s, "zqx");
    press(s, Target::Home);
    s.persist();
    let state = std::fs::read_to_string(&s.state_path).expect("state.json written");
    assert!(!state.contains("zqx"), "{state}");
}

/// Tap `first` through the frame and fold `queued` behind it through the key drain, as the event
/// loop does: keys apply in order, the first non-key is the barrier (left unapplied, returned
/// with the targets still queued).
fn press_batch(s: &mut Session, first: Target, queued: &[Target]) -> (Req, Option<Target>, usize) {
    use crate::coalesce::{drain_keys, KeyStep};
    s.render(now_secs());
    let f = s.frame.as_ref().expect("frame");
    let (r, _) = f
        .targets
        .iter()
        .find(|(_, t)| *t == first)
        .expect("on frame");
    let g = crate::input::Gesture::Tap(r.x + (r.w / 2) as i32, r.y + (r.h / 2) as i32);
    let target = crate::view::resolve(&s.view, s.frame.as_ref(), s.controls_shown(), g);
    let mut q: std::collections::VecDeque<Target> = queued.iter().cloned().collect();
    let mut barrier = None;
    let req = s.on_tap_keys(
        target.as_ref(),
        Instant::now(),
        now_secs(),
        no_drain,
        |_| {
            let b = drain_keys(
                || q.pop_front(),
                |t| {
                    if crate::coalesce::is_key(&t) {
                        KeyStep::Key(t)
                    } else {
                        KeyStep::Barrier(t)
                    }
                },
            );
            barrier = b.barrier;
            b.keys
        },
    );
    s.render(now_secs());
    (req, barrier, q.len())
}

fn query_of(s: &Session) -> String {
    s.search_state().0
}

#[test]
fn a_key_burst_is_one_search_redraw_with_the_query_in_order() {
    let mut t = search_session("search-burst");
    let s = &mut t.s;
    let (r, barrier, left) = press_batch(
        s,
        Target::Key('t'),
        &[
            Target::Key('i'),
            Target::Key('x'),
            Target::KeyBackspace,
            Target::Key('t'),
            Target::Key('l'),
        ],
    );
    assert_eq!(r.draws, [Draw::Search]);
    assert_eq!((query_of(s).as_str(), barrier, left), ("titl", None, 0));
}

#[test]
fn a_net_unchanged_key_batch_on_page_zero_draws_nothing() {
    let mut t = search_session("search-net-zero");
    let s = &mut t.s;
    let (r, _, _) = press_batch(s, Target::Key('t'), &[Target::KeyBackspace]);
    assert!(r.draws.is_empty(), "{:?}", r.draws);
    assert_eq!(query_of(s), "");
}

#[test]
fn a_letter_and_backspace_from_page_two_redraws_page_zero() {
    let mut t = session("search-batch-page");
    cache_index(&t.s, 40, |_| Some("backlog"));
    press_open_search(&mut t.s);
    let s = &mut t.s;
    type_text(s, "entry");
    press(s, Target::NextPage);
    assert_eq!(s.view.page(), 1);
    let (r, _, _) = press_batch(s, Target::Key('x'), &[Target::KeyBackspace]);
    assert_eq!(r.draws, [Draw::Search]);
    assert_eq!((query_of(s).as_str(), s.view.page()), ("entry", 0));
}

#[test]
fn a_non_key_target_behind_keys_is_the_barrier_and_is_not_applied() {
    let mut t = search_session("search-barrier");
    let s = &mut t.s;
    let (r, barrier, left) = press_batch(
        s,
        Target::Key('t'),
        &[
            Target::Key('i'),
            Target::Home,
            Target::Key('z'),
            Target::KeyClear,
        ],
    );
    assert_eq!(r.draws, [Draw::Search]);
    assert_eq!(query_of(s), "ti");
    assert_eq!(barrier, Some(Target::Home));
    assert_eq!(left, 2, "the rest stays queued");
    assert!(
        matches!(s.view, View::Search { .. }),
        "Home was not applied"
    );
}

#[test]
fn result_row_touched_before_the_search_redraw_is_dropped_but_keys_type() {
    let mut t = search_session("stale-search");
    let s = &mut t.s;
    type_text(s, "title");
    let row = result_targets(s).first().cloned().expect("a result");
    let before = Instant::now();
    s.search_quiet = Some(before + std::time::Duration::from_millis(5));
    let view = s.view.clone();
    let r = s.on_tap(Some(&row), before, 0, no_drain);
    assert_eq!(r, Req::default(), "stale row dropped");
    assert_eq!(s.view, view);
    // A key touched down before the same redraw still types.
    let r = s.on_tap(Some(&Target::Key('s')), before, 0, no_drain);
    assert_eq!(r.draws, [Draw::Search]);
    assert!(matches!(&s.view, View::Search { query, .. } if query == "titles"));
}
