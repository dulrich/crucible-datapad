mod common;

use common::{center, hash, ids, idx_feed, tab_input, L, P};
use ui::{
    bookshelf_index, dashboard, hit_test, reading_index, reading_index_clamp_page,
    reading_index_page_of, BarNav, Feed, Fonts, Frame, IndexMarks, ItemLayout, QueueId, Setting,
    Target,
};

// ---- WP-4: queue index, Bookshelf, reader control bar, Settings ----

const BODY_TOP: usize = 170;
const BODY_FOOT: usize = 108;

fn rows_of(fr: &Frame) -> Vec<String> {
    fr.targets
        .iter()
        .filter_map(|(_, t)| match t {
            Target::ReadingRow(i) => Some(i.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn queue_index_lists_one_queue_with_a_counted_header() {
    let f = Fonts::embedded();
    let feed = idx_feed(40);
    let all = reading_index(&f, &feed, None, 0, P, &IndexMarks::default(), 0);
    // `None` is today's list: every entry, in index order.
    assert_eq!(rows_of(&all).first().map(String::as_str), Some("item-0"));
    let today = reading_index(
        &f,
        &feed,
        Some(QueueId::Today),
        0,
        P,
        &IndexMarks::default(),
        0,
    );
    // i % 5 in {0, 1} are today's entries
    assert_eq!(&rows_of(&today)[..3], ["item-0", "item-1", "item-5"]);
    let works = reading_index(
        &f,
        &feed,
        Some(QueueId::Works),
        0,
        P,
        &IndexMarks::default(),
        0,
    );
    assert_eq!(&rows_of(&works)[..2], ["item-2", "item-7"]);
    // read items drop out of the list
    let read = reading_index(
        &f,
        &feed,
        Some(QueueId::Today),
        0,
        P,
        &IndexMarks {
            read: ids(&["item-0"]),
            ..Default::default()
        },
        0,
    );
    assert_eq!(rows_of(&read)[0], "item-1");
    // the Bookshelf has no index entries
    let shelf = reading_index(
        &f,
        &feed,
        Some(QueueId::Bookshelf),
        0,
        P,
        &IndexMarks::default(),
        0,
    );
    assert!(rows_of(&shelf).is_empty());
    assert_ne!(hash(&today), hash(&works));
    assert_ne!(hash(&today), hash(&all));
}

#[test]
fn dashboard_bookshelf_rows_open_their_books() {
    // 0.7.0 acceptance: the dashboard's Bookshelf tab drew its rows without targets.
    let f = Fonts::embedded();
    let input = tab_input(QueueId::Bookshelf);
    for o in [P, L] {
        let fr = dashboard(&f, &input, o);
        let opened: Vec<_> = fr
            .targets
            .iter()
            .filter_map(|(r, t)| match t {
                Target::Book(p) => Some((*r, p.clone())),
                _ => None,
            })
            .collect();
        assert!(
            !opened.is_empty(),
            "{o:?}: no Book targets on the dashboard"
        );
        for ((r, p), b) in opened.iter().zip(&input.bookshelf) {
            assert_eq!(p, &b.path);
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(Target::Book(b.path.clone())));
        }
    }
}

#[test]
fn bookshelf_rows_open_their_paths() {
    let f = Fonts::embedded();
    let books = common::bookshelf();
    for o in [P, L] {
        let fr = bookshelf_index(&f, &books, 0, o, None, 0);
        let opened: Vec<_> = fr
            .targets
            .iter()
            .filter_map(|(r, t)| match t {
                Target::Book(p) => Some((*r, p.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(opened.len(), books.len());
        for ((r, p), b) in opened.iter().zip(&books) {
            assert_eq!(p, &b.path);
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(Target::Book(b.path.clone())));
        }
        assert_eq!(hit_test(&fr, 50, 50), Some(Target::Home));
    }
    // empty: no row targets, and the note is drawn
    let empty = bookshelf_index(&f, &[], 0, P, None, 0);
    assert!(!empty
        .targets
        .iter()
        .any(|(_, t)| matches!(t, Target::Book(_))));
    assert_ne!(
        hash(&empty),
        hash(&bookshelf_index(&f, &[], 0, P, Some("sqlite3 failed"), 0))
    );
}

#[test]
fn reader_bar_targets_and_disabled_ends() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    for o in [P, L] {
        let (w, h) = ui::size(o);
        let (w, h) = (w as i32, h as i32);
        let y = h - BODY_FOOT as i32 + 16 + 38;
        let (prev_x, set_x, next_x) = (40 + 100, 40 + 250 + 100, w - 40 - 100);
        let mid = common::bar_frame(&f, &item, o, 1, 1, common::nav(50));
        assert_eq!(hit_test(&mid, prev_x, y), Some(Target::PrevItem));
        assert_eq!(hit_test(&mid, set_x, y), Some(Target::Settings));
        assert_eq!(hit_test(&mid, next_x, y), Some(Target::NextItem));
        // the page zones and Back stay
        assert_eq!(hit_test(&mid, 100, 600), Some(Target::PrevPage));
        assert_eq!(hit_test(&mid, w - 100, 600), Some(Target::NextPage));
        assert_eq!(hit_test(&mid, 100, 80), Some(Target::Back));
        let first = common::bar_frame(&f, &item, o, 1, 1, common::nav(1));
        let last = common::bar_frame(&f, &item, o, 1, 1, common::nav(98));
        // a disabled end has no target of its own
        assert!(!first.targets.iter().any(|(_, t)| *t == Target::PrevItem));
        assert!(first.targets.iter().any(|(_, t)| *t == Target::NextItem));
        assert!(!last.targets.iter().any(|(_, t)| *t == Target::NextItem));
        assert!(last.targets.iter().any(|(_, t)| *t == Target::PrevItem));
        assert_ne!(hit_test(&first, prev_x, y), Some(Target::PrevItem));
        assert_ne!(hit_test(&last, next_x, y), Some(Target::NextItem));
        // the default nav (the device before WP-5) has both ends disabled
        let dflt = ItemLayout::new(&f, &item, o, 1, &|_| None).page_frame(
            &f,
            1,
            false,
            &BarNav::default(),
        );
        assert!(!dflt
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::PrevItem | Target::NextItem)));
        assert!(dflt.targets.iter().any(|(_, t)| *t == Target::Settings));
    }
}

/// The control bar draws only in the chrome bands: with Medium text, frames that differ only in
/// `BarNav` (disabled vs enabled ends, with and without the position) have identical pixels
/// across the body band `BODY_TOP..h - BODY_FOOT`, and the bar does change the bottom band.
#[test]
fn reader_bar_leaves_the_body_untouched() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    for o in [P, L] {
        let off = BarNav::default();
        let on = common::nav(50);
        let layout = ItemLayout::new(&f, &item, o, 1, &|_| None);
        for page in 0..layout.page_count() {
            let a = layout.page_frame(&f, page, false, &off);
            let b = layout.page_frame(&f, page, false, &on);
            let w = a.surface.width() as usize;
            let h = a.surface.height() as usize;
            let rows = |fr: &Frame, r: std::ops::Range<usize>| {
                fr.surface.data()[r.start * w..r.end * w].to_vec()
            };
            assert_eq!(
                rows(&a, BODY_TOP..h - BODY_FOOT),
                rows(&b, BODY_TOP..h - BODY_FOOT),
                "{o:?} page {page}: body band"
            );
            assert_ne!(rows(&a, h - BODY_FOOT..h), rows(&b, h - BODY_FOOT..h));
            assert_eq!(a.pages, b.pages);
            // the body band carries text, so the check is not vacuous
            assert!(rows(&a, BODY_TOP..h - BODY_FOOT).iter().any(|p| *p < 128));
        }
    }
}

#[test]
fn reader_presets_scale_text_and_report_themselves() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    let pages = |p: u8| ItemLayout::new(&f, &item, P, p, &|_| None).page_count();
    let (s, m, l) = (pages(0), pages(1), pages(2));
    assert!(s < m && m < l, "small {s} < medium {m} < large {l}");
    assert_eq!(ItemLayout::new(&f, &item, P, 0, &|_| None).preset(), 0);
    assert_eq!(ItemLayout::new(&f, &item, P, 2, &|_| None).preset(), 2);
    // a preset past the last builds (and reports) the largest, so a cache key stays honest
    let big = ItemLayout::new(&f, &item, P, 9, &|_| None);
    assert_eq!(big.preset(), 2);
    assert_eq!(big.page_count(), l);
}

#[test]
fn settings_segments_emit_their_indices_in_both_orientations() {
    let f = Fonts::embedded();
    let expect: Vec<Target> = (0..5)
        .map(Target::AwayMode)
        .chain((0..3).map(Target::Light))
        .chain((0..2).map(|i| Target::Set(Setting::Orientation(i))))
        .chain((0..3).map(|i| Target::Set(Setting::ReaderSize(i))))
        .chain((0..2).map(|i| Target::Set(Setting::Density(i))))
        .chain((0..3).map(|i| Target::Set(Setting::BurnStyle(i))))
        .chain((0..3).map(|i| Target::Set(Setting::Refresh(i))))
        .chain([
            Target::Set(Setting::Suspend(false)),
            Target::Set(Setting::Suspend(true)),
        ])
        .chain((0..2).map(|i| Target::Set(Setting::UsbMode(i))))
        .chain((0..2).map(|i| Target::Set(Setting::AfterNav(i))))
        .collect();
    for o in [P, L] {
        let fr = ui::settings(&f, &common::settings_input(), o);
        let (w, h) = fr.size();
        for t in &expect {
            let (r, _) = fr
                .targets
                .iter()
                .find(|(_, x)| x == t)
                .unwrap_or_else(|| panic!("{o:?}: no target {t:?}"));
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(t.clone()), "{o:?} {t:?}");
            // laid out inside the frame
            assert!(r.x >= 0 && r.y >= 0);
            assert!(r.x + r.w as i32 <= w as i32 && r.y + r.h as i32 <= h as i32);
        }
        assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
        // one target per segment plus Back and Exit, and no two overlap
        assert_eq!(fr.targets.len(), expect.len() + 2);
        assert!(fr.targets.iter().any(|(_, t)| *t == Target::Exit));
        for (i, (a, _)) in fr.targets.iter().enumerate() {
            for (b, _) in &fr.targets[i + 1..] {
                let apart = a.x + a.w as i32 <= b.x
                    || b.x + b.w as i32 <= a.x
                    || a.y + a.h as i32 <= b.y
                    || b.y + b.h as i32 <= a.y;
                assert!(apart, "{o:?}: {a:?} overlaps {b:?}");
            }
        }
    }
    // the selection moves with the input
    let mut other = common::settings_input();
    other.reader_size = 2;
    other.suspend = false;
    other.usb_mode = 1;
    assert_ne!(
        hash(&ui::settings(&f, &common::settings_input(), P)),
        hash(&ui::settings(&f, &other, P))
    );
}

#[test]
fn compact_density_fits_more_rows() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let rows = |i: &ui::DashboardInput| {
            dashboard(&f, i, o)
                .targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
                .count()
        };
        let comfy = common::dashboard_input(Some(30));
        let compact = common::compact_input();
        assert_eq!(comfy.density, 1);
        assert!(rows(&compact) > rows(&comfy), "{o:?}");
    }
}

/// Timing note (run by hand): `cargo test -p ui --release --test render -- --ignored --nocapture dashboard_render_time`.
#[test]
#[ignore]
fn dashboard_render_time() {
    let f = Fonts::embedded();
    let input = common::dashboard_input(Some(0));
    for o in [P, L] {
        let _ = dashboard(&f, &input, o);
        let n = 20;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(dashboard(&f, &input, o));
        }
        println!("dashboard {o:?}: {:?} per frame", t.elapsed() / n);
    }
}

#[test]
fn index_page_of_matches_the_rendered_paging_without_drawing() {
    let f = Fonts::embedded();
    // Mixed one- and two-line titles, so pages hold different row counts.
    let mut feed = idx_feed(90);
    if let Feed::Fresh(c) = &mut feed {
        for (i, e) in c.value.items.iter_mut().enumerate() {
            if i % 3 == 0 {
                e.title = format!("Short {i}");
            }
        }
    }
    let read = ids(&["item-4", "item-9", "item-30"]);
    let marks = IndexMarks {
        read: read.clone(),
        ..IndexMarks::default()
    };
    for o in [P, L] {
        for q in [None, Some(QueueId::Today), Some(QueueId::Backlog)] {
            let pages = reading_index(&f, &feed, q, 0, o, &marks, 0).pages;
            assert!(pages > 1, "{q:?} {o:?} spans pages");
            for p in 0..pages {
                for id in rows_of(&reading_index(&f, &feed, q, p, o, &marks, 0)) {
                    assert_eq!(
                        reading_index_page_of(&f, &feed, q, o, &read, &id),
                        Some(p),
                        "{id} {q:?} {o:?}"
                    );
                }
            }
            // A read or unlisted id is not found; the stored page is clamped to the count.
            for id in ["item-9", "nope"] {
                assert_eq!(reading_index_page_of(&f, &feed, q, o, &read, id), None);
            }
            for want in 0..pages + 3 {
                assert_eq!(
                    reading_index_clamp_page(&f, &feed, q, o, &read, want),
                    want.min(pages - 1),
                    "{q:?} {o:?} page {want}"
                );
            }
        }
    }
}

#[test]
fn dashboard_queue_rows_and_tab_counts_hide_locally_read_items() {
    let f = Fonts::embedded();
    let base = tab_input(QueueId::Today);
    let before = dashboard(&f, &base, P);
    let today: Vec<String> = rows_of(&before);
    assert!(today.len() >= 2);
    let mut marked = tab_input(QueueId::Today);
    marked.read = ids(&[today[0].as_str()]);
    let after = dashboard(&f, &marked, P);
    let rows = rows_of(&after);
    assert!(!rows.contains(&today[0]), "read row hidden");
    assert_eq!(rows.first(), today.get(1), "the next row moves up");
    assert_ne!(hash(&before), hash(&after));
    // Marked read draws exactly as if the index no longer listed it: rows and tab counts agree.
    let mut dropped = tab_input(QueueId::Today);
    if let Feed::Fresh(c) = &mut dropped.reading {
        c.value.items.retain(|e| e.id != today[0]);
    } else {
        panic!("fixture feed is fresh");
    }
    assert_eq!(hash(&after), hash(&dashboard(&f, &dropped, P)));
}
