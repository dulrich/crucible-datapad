//! The immersive reader page states: hidden (text plus an info line) and shown (the strip and the
//! bottom panel drawn over the same page).

mod common;

use common::{book_layout, book_nav, center, controls, item, nav, L, P};
use screen::Rect;
use ui::{
    dashboard, hit_test, note_page, reading_index, Fonts, Frame, IndexMarks, ItemLayout,
    Orientation, QueueId, ReaderControls, Source, Target,
};

/// The strip's height, and the tallest the panel can be (three title lines, source and position
/// lines, bar and button row), as the rows outside of which a shown page equals a hidden one.
const STRIP_H: usize = 111;
const PANEL_MAX_H: usize = 340;

fn is_control(t: &Target) -> bool {
    !matches!(
        t,
        Target::HideControls
            | Target::ShowControls
            | Target::PrevPage
            | Target::NextPage
            | Target::Note(_)
    )
}

fn pages(f: &Fonts, o: Orientation) -> Vec<(&'static str, ItemLayout, bool)> {
    vec![
        (
            "note",
            ItemLayout::new(f, &item("T", 30), o, 1, &|_| None),
            false,
        ),
        ("book", long_book(f, o), true),
    ]
}

/// A multi-page book section (the fixture's blocks repeated, note references included).
fn long_book(f: &Fonts, o: Orientation) -> ItemLayout {
    let blocks = common::book_blocks();
    let many: Vec<_> = (0..12).flat_map(|_| blocks.clone()).collect();
    ItemLayout::from_blocks(f, "Nineteen Eighty-Four", None, &many, o, 1, &|_| None)
}

fn frame(f: &Fonts, l: &ItemLayout, book: bool, page: usize, shown: bool) -> Frame {
    let ctl = ReaderControls {
        title: "A title",
        source: if book {
            Source::Book {
                author: Some("An Author"),
            }
        } else {
            controls().source
        },
        ..controls()
    };
    let c = shown.then_some(&ctl);
    let n = if book { book_nav() } else { nav(5) };
    l.page_frame(f, page, &n, c)
}

#[test]
fn page_text_and_page_count_are_identical_hidden_and_shown() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for (name, l, book) in pages(&f, o) {
            let count = l.page_count();
            assert!(count >= 2, "{o:?} {name}: multi-page");
            for page in 0..count {
                let (a, b) = (
                    frame(&f, &l, book, page, false),
                    frame(&f, &l, book, page, true),
                );
                assert_eq!((a.pages, b.pages), (count, count));
                let (w, h) = a.size();
                let (w, h) = (w as usize, h as usize);
                let rows =
                    |fr: &Frame| fr.surface.data()[STRIP_H * w..(h - PANEL_MAX_H) * w].to_vec();
                assert_eq!(
                    rows(&a),
                    rows(&b),
                    "{o:?} {name} p{page}: outside the overlay"
                );
                assert!(rows(&a).iter().any(|p| *p < 128), "text present");
                assert_ne!(a.surface.data(), b.surface.data());
            }
        }
    }
}

#[test]
fn hidden_hit_order_band_notes_then_thirds() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = book_layout(&f, o).page_frame(&f, 0, &book_nav(), None);
        let (w, h) = fr.size();
        let (w, h) = (w as i32, h as i32);
        // The top margin band (the exit zone's square included) and the info line show controls.
        for (x, y) in [
            (5, 5),
            (w / 2, 90),
            (w - 5, 50),
            (100, h - 30),
            (w - 100, h - 5),
        ] {
            assert_eq!(
                hit_test(&fr, x, y),
                Some(Target::ShowControls),
                "{o:?} ({x},{y})"
            );
        }
        // Note references come ahead of the thirds.
        let (r, id) = fr
            .targets
            .iter()
            .find_map(|(r, t)| match t {
                Target::Note(id) => Some((*r, id.clone())),
                _ => None,
            })
            .expect("a note reference");
        let (cx, cy) = center(r);
        assert_eq!(hit_test(&fr, cx, cy), Some(Target::Note(id)));
        // The thirds turn pages, the middle third does nothing.
        let ys = [150, 600, h - 100];
        for y in ys {
            if fr
                .targets
                .iter()
                .any(|(r, t)| matches!(t, Target::Note(_)) && r.contains(w / 6, y))
            {
                continue;
            }
            assert_eq!(hit_test(&fr, 20, y), Some(Target::PrevPage), "{o:?} y{y}");
        }
        assert_eq!(hit_test(&fr, w - 20, 700), Some(Target::NextPage));
        assert_eq!(hit_test(&fr, w / 2, 700), None);
        assert!(!fr.targets.iter().any(|(_, t)| *t == Target::HideControls));
    }
}

#[test]
fn shown_hit_order_controls_then_hide_everywhere_else() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for (name, l, book) in pages(&f, o) {
            let fr = frame(&f, &l, book, 1, true);
            let (w, h) = fr.size();
            let (w, h) = (w as i32, h as i32);
            let last = fr.targets.last().unwrap();
            assert_eq!(
                last.1,
                Target::HideControls,
                "{o:?} {name}: hide comes last"
            );
            assert_eq!(
                fr.targets
                    .iter()
                    .filter(|(_, t)| *t == Target::HideControls)
                    .count(),
                1
            );
            for (r, t) in &fr.targets {
                if is_control(t) {
                    let (x, y) = center(*r);
                    assert_eq!(hit_test(&fr, x, y), Some(t.clone()), "{o:?} {name} {t:?}");
                }
            }
            // No page turn, note reference or show target while shown; the body hides.
            assert!(!fr.targets.iter().any(|(_, t)| matches!(
                t,
                Target::PrevPage | Target::NextPage | Target::Note(_) | Target::ShowControls
            )));
            for (x, y) in [
                (20, 700),
                (w / 2, 700),
                (w - 20, 700),
                (w / 2, 200),
                (3, h - 3),
            ] {
                assert_eq!(
                    hit_test(&fr, x, y),
                    Some(Target::HideControls),
                    "{o:?} {name} ({x},{y})"
                );
            }
        }
    }
}

#[test]
fn shown_controls_are_touch_sized_disjoint_and_match_the_dashboard_cluster() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let (fw, fh) = ui::size(o);
        let dash = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let cluster = |fr: &Frame| -> Vec<(Rect, Target)> {
            fr.targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::Light(_) | Target::Rotate | Target::Settings))
                .cloned()
                .collect()
        };
        for (name, l, book) in pages(&f, o) {
            let fr = frame(&f, &l, book, 0, true);
            let ctl: Vec<&(Rect, Target)> =
                fr.targets.iter().filter(|(_, t)| is_control(t)).collect();
            // 3 light, rotate, settings, home, list and the three buttons (one fewer when an end is disabled)
            assert!(ctl.len() >= 9, "{o:?} {name}: {} controls", ctl.len());
            for (i, (r, t)) in ctl.iter().enumerate() {
                assert!(
                    r.w >= 80 || matches!(t, Target::Light(_)) || (r.w >= 76 && *t == Target::List),
                    "{o:?} {name} {t:?} w"
                );
                assert!(r.h >= 80, "{o:?} {name} {t:?} h");
                assert!(r.x >= 0 && r.y >= 0, "{o:?} {name} {t:?} origin");
                assert!(r.x + r.w as i32 <= fw as i32 && r.y + r.h as i32 <= fh as i32);
                for (r2, t2) in &ctl[i + 1..] {
                    assert!(!r.intersects(r2), "{o:?} {name}: {t:?} overlaps {t2:?}");
                }
            }
            assert_eq!(cluster(&fr), cluster(&dash), "{o:?} {name}: strip cluster");
            assert!(fr.targets.iter().any(|(_, t)| *t == Target::Home));
            assert!(fr.targets.iter().any(|(_, t)| *t == Target::List));
        }
    }
}

/// Topmost row (at or below the strip) where `a` and `b` differ.
fn first_diff_row(a: &Frame, b: &Frame) -> usize {
    let w = a.size().0 as usize;
    let h = a.size().1 as usize;
    (STRIP_H..h)
        .find(|y| a.surface.data()[y * w..(y + 1) * w] != b.surface.data()[y * w..(y + 1) * w])
        .expect("differs")
}

#[test]
fn title_caps_at_three_lines_and_a_short_title_shrinks_the_panel() {
    let f = Fonts::embedded();
    let word = "uncomfortably ";
    for o in [P, L] {
        let l = ItemLayout::new(&f, &item("T", 30), o, 1, &|_| None);
        let hidden = l.page_frame(&f, 1, &nav(5), None);
        let shown = |t: &str, author: Option<&str>| {
            let c = ReaderControls {
                title: t,
                source: Source::Note {
                    queue: Some(QueueId::Today),
                    publication: author,
                    date: None,
                    marked: false,
                },
                ..controls()
            };
            l.page_frame(&f, 1, &nav(5), Some(&c))
        };
        let short = shown("Short", None);
        let long5 = shown(&word.repeat(25), None);
        let long9 = shown(&word.repeat(60), None);
        let (ts, t5, t9) = (
            first_diff_row(&hidden, &short),
            first_diff_row(&hidden, &long5),
            first_diff_row(&hidden, &long9),
        );
        assert!(
            t5 < ts,
            "{o:?}: a long title grows the panel upward ({t5} vs {ts})"
        );
        assert_eq!(t5, t9, "{o:?}: at most three title lines");
        // A source line adds a row; the button row never moves.
        let with_src = shown("Short", Some("Synthetic Weekly"));
        assert!(first_diff_row(&hidden, &with_src) < ts);
        let btn_rows = |fr: &Frame| -> Vec<Rect> {
            fr.targets
                .iter()
                .filter(|(_, t)| {
                    matches!(t, Target::PrevItem | Target::MarkRead | Target::NextItem)
                })
                .map(|(r, _)| *r)
                .collect()
        };
        assert_eq!(btn_rows(&short), btn_rows(&long9));
        assert_eq!(btn_rows(&short), btn_rows(&with_src));
        assert_eq!(btn_rows(&short).len(), 3);
    }
}

#[test]
fn footnote_list_and_toc_geometry_keeps_the_classic_chrome() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let (w, h) = ui::size(o);
        let (w, h) = (w as i32, h as i32);
        let fr = note_page(&f, &common::note(), 0, o, 1, &|_| None);
        assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
        assert_eq!(hit_test(&fr, 20, 170), Some(Target::PrevPage));
        assert_eq!(hit_test(&fr, 20, 169), None);
        assert_eq!(hit_test(&fr, w - 20, h - 5), Some(Target::NextPage));
        assert!(!fr
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::ShowControls | Target::HideControls)));
        let idx = reading_index(
            &f,
            &common::idx_feed(8),
            None,
            0,
            o,
            &IndexMarks::default(),
            0,
        );
        assert!(!idx
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::ShowControls | Target::HideControls)));
    }
    // A footnote paginates in the classic body; an item or book section in the larger immersive one.
    let blocks = common::book_blocks();
    let many: Vec<_> = (0..12).flat_map(|_| blocks.clone()).collect();
    let note = feeds::models::Note {
        id: "n".into(),
        blocks: many.clone(),
    };
    let classic = ItemLayout::for_note(&f, &note, P, 1, &|_| None).page_count();
    let immersive = ItemLayout::from_blocks(&f, "S", None, &many, P, 1, &|_| None).page_count();
    assert!(immersive < classic, "{immersive} vs {classic}");
}
