//! The shared top strip: the same cluster on the dashboard and both lists, touch sizes, the
//! top-left exit zone and the layout-only Bookshelf page lookup.
mod common;

use common::{center, dashboard_input, idx_feed, L, P};
use screen::Rect;
use ui::{
    bookshelf_index, bookshelf_index_page_of, dashboard, exit_rect, hit_test, reading_index,
    BookEntry, Fonts, Frame, IndexMarks, Target, EXIT_SIZE,
};

fn is_cluster(t: &Target) -> bool {
    matches!(t, Target::Light(_) | Target::Rotate | Target::Settings)
}

fn cluster(fr: &Frame) -> Vec<(Rect, Target)> {
    let mut v: Vec<_> = fr
        .targets
        .iter()
        .filter(|(_, t)| is_cluster(t))
        .cloned()
        .collect();
    v.sort_by_key(|(r, _)| r.x);
    v
}

fn shelf(n: usize) -> Vec<BookEntry> {
    (0..n)
        .map(|i| BookEntry {
            title: if i % 3 == 0 {
                format!(
                    "A rather long book title number {i} that wraps onto a second line of the row"
                )
            } else {
                format!("Book {i}")
            },
            author: Some("An Author".into()),
            path: format!("/mnt/us/documents/b{i}.azw3"),
            last_access: None,
            percent: Some(10),
            book: Some(format!("book-{i}")),
        })
        .collect()
}

#[test]
fn cluster_rects_are_identical_on_dashboard_and_both_lists() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let dash = dashboard(&f, &dashboard_input(Some(30)), o);
        let list = reading_index(&f, &idx_feed(12), None, 0, o, &IndexMarks::default(), 1);
        let books = bookshelf_index(&f, &shelf(8), 0, o, None, 2);
        let want = cluster(&dash);
        let names: Vec<_> = want.iter().map(|(_, t)| t.clone()).collect();
        assert_eq!(
            names,
            [
                Target::Light(0),
                Target::Light(1),
                Target::Light(2),
                Target::Rotate,
                Target::Settings
            ]
        );
        assert_eq!(cluster(&list), want, "{o:?} reading list");
        assert_eq!(cluster(&books), want, "{o:?} bookshelf");
        // Right edge is a fixed 16 px from the frame edge, the top 16 px down.
        let (r, _) = want.last().unwrap();
        assert_eq!(r.x + r.w as i32, ui::size(o).0 as i32 - 16);
        assert_eq!(r.y, 16);
    }
}

#[test]
fn strip_controls_are_fingertip_size_inside_the_frame_and_disjoint() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let (w, h) = ui::size(o);
        let frames = [
            dashboard(&f, &dashboard_input(Some(30)), o),
            reading_index(&f, &idx_feed(12), None, 0, o, &IndexMarks::default(), 0),
            bookshelf_index(&f, &shelf(8), 0, o, None, 0),
        ];
        for fr in &frames {
            let strip: Vec<_> = fr
                .targets
                .iter()
                .filter(|(r, t)| (is_cluster(t) || *t == Target::Home) && r.y < 115)
                .collect();
            assert!(strip.len() >= 5);
            for (i, (r, t)) in strip.iter().enumerate() {
                assert!(r.w >= 80 && r.h >= 80, "{o:?} {t:?} {r:?}");
                assert!(r.x >= 0 && r.y >= 0, "{o:?} {t:?}");
                assert!(r.x + r.w as i32 <= w as i32 && r.y + r.h as i32 <= h as i32);
                for (r2, t2) in &strip[i + 1..] {
                    assert!(!r.intersects(r2), "{o:?} {t:?} overlaps {t2:?}");
                }
            }
        }
    }
}

#[test]
fn exit_zone_is_top_left_and_a_tap_there_never_exits() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let z = exit_rect(ui::size(o).0);
        assert_eq!(z, Rect::new(0, 0, EXIT_SIZE, EXIT_SIZE), "{o:?}");
        let dash = dashboard(&f, &dashboard_input(Some(30)), o);
        let list = reading_index(&f, &idx_feed(12), None, 0, o, &IndexMarks::default(), 0);
        for fr in [&dash, &list] {
            for y in (0..160).step_by(4) {
                for x in (0..160).step_by(4) {
                    assert_ne!(hit_test(fr, x, y), Some(Target::Exit), "{o:?} ({x},{y})");
                }
            }
            // The old top-right corner is no special place either.
            let w = ui::size(o).0 as i32;
            assert_ne!(hit_test(fr, w - 1, 0), Some(Target::Exit));
        }
        // The drawn targets are reached: the clock card on the dashboard, `home` on a list.
        let (cx, cy) = center(Rect::new(16, 16, 80, 80));
        assert_eq!(
            hit_test(&dash, cx, cy),
            Some(Target::Card(ui::CardId::Clock))
        );
        assert_eq!(hit_test(&list, cx, cy), Some(Target::Home));
        // A frame can still draw an Exit target (Settings' button): hit returns it there only.
        let set = ui::settings(&f, &common::settings_input(), o);
        let (r, _) = set
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Exit)
            .unwrap();
        let (x, y) = center(*r);
        assert_eq!(hit_test(&set, x, y), Some(Target::Exit));
    }
}

#[test]
fn light_segment_is_the_selected_one() {
    let f = Fonts::embedded();
    let a = reading_index(&f, &idx_feed(12), None, 0, P, &IndexMarks::default(), 0);
    let b = reading_index(&f, &idx_feed(12), None, 0, P, &IndexMarks::default(), 2);
    assert_ne!(common::hash(&a), common::hash(&b));
    let (c, d) = (
        bookshelf_index(&f, &shelf(3), 0, P, None, 1),
        bookshelf_index(&f, &shelf(3), 0, P, None, 2),
    );
    assert_ne!(common::hash(&c), common::hash(&d));
}

#[test]
fn bookshelf_page_of_agrees_with_the_rendered_paging() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let books = shelf(40);
        let pages = bookshelf_index(&f, &books, 0, o, None, 0).pages;
        assert!(pages > 2, "{o:?} spans pages");
        for p in 0..pages {
            let fr = bookshelf_index(&f, &books, p, o, None, 0);
            for (_, t) in &fr.targets {
                if let Target::OpenBook(id) = t {
                    assert_eq!(bookshelf_index_page_of(&f, &books, o, id), Some(p), "{id}");
                }
            }
        }
        assert_eq!(bookshelf_index_page_of(&f, &books, o, "nope"), None);
        // A row without a converted id is never found.
        let mut plain = shelf(3);
        plain[1].book = None;
        assert_eq!(bookshelf_index_page_of(&f, &plain, o, "book-1"), None);
    }
}

/// A minute tick (clock) or a status change moves strip pixels only inside the dynamic rects (the
/// date is static: see `date_pixels_lie_outside_every_dynamic_rect` in `render.rs`).
#[test]
fn dashboard_strip_text_changes_stay_inside_dynamic_rects() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let base_in = dashboard_input(Some(30));
        let mut other = base_in.clone();
        other.clock = "23:59".into();
        other.device.battery_pct = Some(9);
        other.device.last_refresh = Some("23:58".into());
        let (a, b) = (dashboard(&f, &base_in, o), dashboard(&f, &other, o));
        let (w, h) = a.size();
        let mut changed = 0;
        for y in 0..h {
            for x in 0..w {
                // The clock also moves the sun and moon below the strip (a full redraw's business).
                if y < 115 && a.surface.pixel(x, y) != b.surface.pixel(x, y) {
                    changed += 1;
                    assert!(
                        a.dynamic.iter().any(|r| r.contains(x as i32, y as i32)),
                        "{o:?}: change outside dynamic rects at ({x},{y})"
                    );
                }
            }
        }
        assert!(changed > 0);
        // The dynamic rects stay inside the strip and clear of its controls.
        for d in &a.dynamic {
            assert!(d.y + d.h as i32 <= 112, "{o:?} {d:?}");
            for (r, t) in a
                .targets
                .iter()
                .filter(|(_, t)| is_cluster(t) || *t == Target::Refresh)
            {
                assert!(!d.intersects(r), "{o:?} {d:?} overlaps {t:?}");
            }
        }
    }
}
