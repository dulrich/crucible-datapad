mod common;

use common::{book_blocks, book_layout, book_nav, converted_shelf, idx_feed, L, P};
use feeds::models::{Block, BlockKind};
use ui::{
    bookshelf_index, dashboard, hit_test, note_page, reading_index, toc_index, BarNav, Fonts, Gray,
    IndexMarks, ItemLayout, Orientation, QueueId, Target,
};

fn para(t: &str) -> Block {
    Block {
        kind: BlockKind::Paragraph,
        text: t.into(),
        ..Block::default()
    }
}

/// Many paragraphs with an image block in the middle (sized by `img`).
fn long_blocks(img: (u32, u32)) -> Vec<Block> {
    let mut v = Vec::new();
    for i in 0..160 {
        let mut b = para(&format!("Para {i}: the quick  brown fox\njumps over the lazy dög, naïve café — again and again until the line wraps around the measure."));
        b.italic = vec![(8, 30)];
        v.push(b);
        if i == 50 {
            v.push(Block {
                kind: BlockKind::Image,
                src: Some("x/img/0.pgm".into()),
                w: Some(img.0),
                h: Some(img.1),
                ..Block::default()
            });
        }
    }
    v
}

fn lay<'a>(
    f: &Fonts,
    blocks: &[Block],
    o: Orientation,
    preset: u8,
    img: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> ItemLayout {
    ItemLayout::from_blocks(f, "t", None, blocks, o, preset, &common::dims(img))
}

#[test]
fn noteref_tap_hits_note_target_ahead_of_page_zones() {
    let f = Fonts::embedded();
    let fr = book_layout(&f, P).page_frame(&f, 0, &book_nav(), None, &|_| None);
    let notes: Vec<_> = fr
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::Note(_)))
        .collect();
    assert!(!notes.is_empty());
    let (r, t) = notes[0];
    assert_eq!(*t, Target::Note("n1".into()));
    let (cx, cy) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
    assert_eq!(hit_test(&fr, cx, cy), Some(Target::Note("n1".into())));
    // Elsewhere in the body the page zones still turn pages.
    assert_eq!(hit_test(&fr, 10, 800), Some(Target::PrevPage));
    // the note rect is at least fingertip wide
    assert!(r.w >= 48);
}

#[test]
fn note_span_across_a_wrap_gets_one_rect_per_line() {
    let f = Fonts::embedded();
    let text = "word ".repeat(40);
    let mut b = para(&text);
    b.notes = vec![(0, 190, "long".into())];
    let l = lay(&f, &[b], P, 1, &|_| None);
    let fr = l.note_frame(&f, 0);
    let rects: Vec<_> = fr
        .targets
        .iter()
        .filter(|(_, t)| *t == Target::Note("long".into()))
        .collect();
    assert!(rects.len() >= 3, "{}", rects.len());
    let mut ys: Vec<i32> = rects.iter().map(|(r, _)| r.y).collect();
    ys.dedup();
    assert_eq!(ys.len(), rects.len(), "distinct lines");
}

#[test]
fn anchors_survive_image_arrival_size_and_orientation() {
    let f = Fonts::embedded();
    let blocks = long_blocks((600, 300));
    let base = lay(&f, &blocks, P, 1, &|_| None);
    assert!(base.page_count() > 6, "{}", base.page_count());
    let buf = vec![0x80u8; 600 * 300];
    let found = |_: &str| {
        Some(Gray {
            w: 600,
            h: 300,
            data: &buf[..],
        })
    };
    let taller = long_blocks((600, 450));
    let variants = [
        lay(&f, &blocks, P, 1, &found),
        lay(&f, &blocks, P, 2, &|_| None),
        lay(&f, &blocks, P, 0, &found),
        lay(&f, &blocks, L, 1, &|_| None),
        lay(&f, &taller, P, 1, &|_| None),
    ];
    for p in 0..base.page_count() {
        let (b, c) = base.anchor_of(p);
        for v in &variants {
            let q = v.page_of(b, c);
            let here = v.anchor_of(q);
            assert!(here <= (b, c), "page {q} starts after ({b},{c}): {here:?}");
            if q + 1 < v.page_count() {
                assert!(
                    (b, c) < v.anchor_of(q + 1),
                    "({b},{c}) belongs on a later page than {q}"
                );
            }
        }
    }
}

#[test]
fn page_of_and_anchor_round_trip_in_one_layout() {
    let f = Fonts::embedded();
    let l = lay(&f, &long_blocks((600, 300)), P, 1, &|_| None);
    for p in 0..l.page_count() {
        let (b, c) = l.anchor_of(p);
        assert_eq!(l.page_of(b, c), p, "page {p} anchor ({b},{c})");
    }
    // past the end is the last page
    assert_eq!(l.page_of(9999, 0), l.page_count() - 1);
}

#[test]
fn progress_runs_from_zero_toward_one() {
    let f = Fonts::embedded();
    let l = lay(&f, &long_blocks((600, 300)), P, 1, &|_| None);
    assert_eq!(l.progress(0), 0.0);
    let mut prev = -1.0f32;
    for p in 0..l.page_count() {
        let v = l.progress(p);
        assert!(v >= prev && v < 1.0, "{p}: {v}");
        prev = v;
    }
    assert!(l.progress(l.page_count() - 1) > 0.9);
    let empty = lay(&f, &[], P, 1, &|_| None);
    assert_eq!((empty.progress(0), empty.total_chars()), (0.0, 0));
}

#[test]
fn italic_spans_change_the_ink() {
    let f = Fonts::embedded();
    let mut plain = book_blocks();
    for b in &mut plain {
        b.italic.clear();
    }
    let draw = |blocks: &[Block]| {
        lay(&f, blocks, P, 1, &|_| None)
            .note_frame(&f, 0)
            .surface
            .data()
            .to_vec()
    };
    assert_ne!(draw(&book_blocks()), draw(&plain));
    assert_eq!(draw(&plain), draw(&plain));
}

#[test]
fn progress_in_the_chrome_changes_only_when_given() {
    let f = Fonts::embedded();
    let item = common::item("T", 4);
    let l = ItemLayout::new(&f, &item, P, 1, &|_| None);
    let a = l.page_frame(&f, 0, &BarNav::default(), None, &|_| None);
    let b = l.page_frame(
        &f,
        0,
        &BarNav {
            progress: Some(5),
            ..BarNav::default()
        },
        None,
        &|_| None,
    );
    assert_ne!(a.surface.data(), b.surface.data());
    assert_eq!(a.targets, b.targets);
}

#[test]
fn book_panel_targets_and_flags() {
    let f = Fonts::embedded();
    let ctl = ui::ReaderControls {
        light: 0,
        title: "Book",
        source: ui::Source::Book { author: None },
    };
    let l = book_layout(&f, P);
    let fr = l.page_frame(&f, 0, &book_nav(), Some(&ctl), &|_| None);
    let has = |fr: &ui::Frame, t: Target| fr.targets.iter().any(|(_, x)| *x == t);
    assert!(has(&fr, Target::Toc) && has(&fr, Target::PrevItem) && has(&fr, Target::Home));
    assert!(!has(&fr, Target::NextItem), "no next section");
    assert!(!has(&fr, Target::PrevPage) && !has(&fr, Target::NextPage));
    assert!(!has(&fr, Target::MarkRead), "books have no read mark");
    let hidden = l.page_frame(&f, 0, &book_nav(), None, &|_| None);
    assert!(has(&hidden, Target::PrevPage) && has(&hidden, Target::NextPage));
    assert!(!has(&hidden, Target::Toc) && !has(&hidden, Target::Back));
}

#[test]
fn toc_rows_target_their_index_and_page() {
    let f = Fonts::embedded();
    let toc = common::toc();
    let p0 = toc_index(&f, &toc, 0, P);
    assert!(p0.pages >= 2);
    let rows: Vec<u32> = p0
        .targets
        .iter()
        .filter_map(|(_, t)| match t {
            Target::TocEntry(n) => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(rows[0], 0);
    assert!(rows.windows(2).all(|w| w[1] == w[0] + 1));
    let p1 = toc_index(&f, &toc, 1, P);
    let first1 = p1
        .targets
        .iter()
        .find_map(|(_, t)| match t {
            Target::TocEntry(n) => Some(*n),
            _ => None,
        })
        .unwrap();
    assert_eq!(first1 as usize, rows.len());
    assert!(p0.targets.iter().any(|(_, t)| *t == Target::Back));
    assert_eq!(hit_test(&p0, 500, 190), Some(Target::TocEntry(0)));
    // landscape margins page-turn rather than open
    let l0 = toc_index(&f, &toc, 0, L);
    assert_eq!(hit_test(&l0, 5, 190), Some(Target::PrevPage));
}

#[test]
fn note_page_has_back_and_pages_when_long() {
    let f = Fonts::embedded();
    let fr = note_page(&f, &common::note(), 0, P, 1);
    assert!(fr.targets.iter().any(|(_, t)| *t == Target::Back));
    assert!(!fr.targets.iter().any(|(_, t)| *t == Target::MarkRead));
    assert_eq!(fr.pages, 1);
    let mut long = common::note();
    long.blocks = (0..40)
        .map(|i| para(&format!("Long note paragraph {i} with enough words to wrap onto a second line when drawn at body size on the page.")))
        .collect();
    assert!(note_page(&f, &long, 0, P, 1).pages > 1);
}

#[test]
fn converted_books_open_in_the_reader_others_hand_off() {
    let f = Fonts::embedded();
    let shelf = converted_shelf();
    let fr = bookshelf_index(&f, &shelf, 0, P, None, 0);
    let rows: Vec<&Target> = fr
        .targets
        .iter()
        .map(|(_, t)| t)
        .filter(|t| matches!(t, Target::OpenBook(_) | Target::Book(_)))
        .collect();
    assert_eq!(rows[0], &Target::OpenBook("b-7f3a".into()));
    assert!(matches!(rows[1], Target::Book(_)));
    assert_eq!(rows[2], &Target::OpenBook("b-91cc".into()));
    let mut input = common::tab_input(QueueId::Bookshelf);
    input.bookshelf = shelf;
    let d = dashboard(&f, &input, P);
    let n = d
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::OpenBook(_)))
        .count();
    assert_eq!(n, 2);
}

#[test]
fn index_progress_only_when_mapped() {
    let f = Fonts::embedded();
    let feed = idx_feed(12);
    let plain = reading_index(&f, &feed, None, 0, P, &IndexMarks::default(), 0);
    let with = reading_index(
        &f,
        &feed,
        None,
        0,
        P,
        &IndexMarks {
            progress: common::progress_map(),
            ..Default::default()
        },
        0,
    );
    assert_ne!(plain.surface.data(), with.surface.data());
    let unmatched: std::collections::HashMap<String, u8> =
        [("nope".to_string(), 9u8)].into_iter().collect();
    let same = reading_index(
        &f,
        &feed,
        None,
        0,
        P,
        &IndexMarks {
            progress: unmatched.clone(),
            ..Default::default()
        },
        0,
    );
    assert_eq!(plain.surface.data(), same.surface.data());
}
