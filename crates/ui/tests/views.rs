mod common;

use common::{center, hash, ids, idx_feed, tab_input, L, P};
use ui::{
    bookshelf_index, dashboard, hit_test, reading_index, reading_index_clamp_page,
    reading_index_page_of, BarNav, Feed, Fonts, Frame, IndexMarks, ItemLayout, QueueId, Setting,
    Target, TOP_STRIP_H,
};

// ---- WP-4: queue index, Bookshelf, reader control bar, Settings ----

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
fn reader_panel_buttons_and_disabled_ends() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    for o in [P, L] {
        let at = |fr: &Frame, t: &Target| {
            fr.targets
                .iter()
                .find(|(_, x)| x == t)
                .map(|(r, _)| common::center(*r))
        };
        let mid = common::bar_frame(&f, &item, o, 1, 1, common::nav(50));
        for t in [Target::PrevItem, Target::MarkRead, Target::NextItem] {
            let (x, y) = at(&mid, &t).unwrap_or_else(|| panic!("{o:?} {t:?}"));
            assert_eq!(hit_test(&mid, x, y), Some(t));
        }
        // the three buttons share one row
        let ys: Vec<i32> = [Target::PrevItem, Target::MarkRead, Target::NextItem]
            .iter()
            .map(|t| at(&mid, t).unwrap().1)
            .collect();
        assert!(ys.iter().all(|y| *y == ys[0]));
        let first = common::bar_frame(&f, &item, o, 1, 1, common::nav(1));
        let last = common::bar_frame(&f, &item, o, 1, 1, common::nav(98));
        // a disabled end has no target of its own
        assert!(!first.targets.iter().any(|(_, t)| *t == Target::PrevItem));
        assert!(first.targets.iter().any(|(_, t)| *t == Target::NextItem));
        assert!(!last.targets.iter().any(|(_, t)| *t == Target::NextItem));
        assert!(last.targets.iter().any(|(_, t)| *t == Target::PrevItem));
        // the default nav has both ends disabled
        let dflt = common::bar_frame(&f, &item, o, 1, 1, BarNav::default());
        assert!(!dflt
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::PrevItem | Target::NextItem)));
        assert!(dflt.targets.iter().any(|(_, t)| *t == Target::Settings));
    }
}

#[test]
fn reader_presets_scale_text_and_report_themselves() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 60);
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

/// The segment targets each Settings tab must carry (the controls' own values; no Back, no tab strip, no Exit).
fn tab_expect(tab: ui::SettingsTab) -> Vec<Target> {
    use ui::SettingsTab::*;
    match tab {
        Reading => ui::ReaderSize::ALL
            .map(|v| Target::Set(Setting::ReaderSize(v)))
            .into_iter()
            .chain((0..3).map(Target::Light))
            .chain([-1, 1].map(|d| Target::Set(Setting::LightStep(d))))
            .chain([P, L].map(|o| Target::Set(Setting::Orientation(o))))
            .chain(ui::AfterNav::ALL.map(|v| Target::Set(Setting::AfterNav(v))))
            .chain(ui::Density::ALL.map(|v| Target::Set(Setting::Density(v))))
            .collect(),
        Away => (0..5)
            .map(Target::AwayMode)
            .chain(ui::QuoteSize::ALL.map(|v| Target::Set(Setting::QuoteSize(v))))
            .chain((0..4).map(|i| Target::Set(Setting::QuoteSet(i))))
            .chain(ui::AUTO_AWAY_CHOICES_MIN.map(|m| Target::Set(Setting::AutoAway(m))))
            .chain([
                Target::Set(Setting::Suspend(false)),
                Target::Set(Setting::Suspend(true)),
            ])
            .collect(),
        System => ui::BurnStyle::ALL
            .map(|v| Target::Set(Setting::BurnStyle(v)))
            .into_iter()
            .chain(ui::REFRESH_CHOICES_MIN.map(|m| Target::Set(Setting::Refresh(m))))
            .chain(ui::UsbMode::ALL.map(|v| Target::Set(Setting::UsbMode(v))))
            .collect(),
    }
}

#[test]
fn settings_segments_emit_their_indices_in_both_orientations() {
    let f = Fonts::embedded();
    for tab in ui::SettingsTab::ALL {
        let expect = tab_expect(tab);
        for o in [P, L] {
            let fr = ui::settings(&f, &common::settings_input_tab(tab), o);
            let (w, h) = fr.size();
            for t in &expect {
                let (r, _) = fr
                    .targets
                    .iter()
                    .find(|(_, x)| x == t)
                    .unwrap_or_else(|| panic!("{tab:?} {o:?}: no target {t:?}"));
                let (x, y) = center(*r);
                assert_eq!(hit_test(&fr, x, y), Some(t.clone()), "{tab:?} {o:?} {t:?}");
                // laid out inside the frame
                assert!(r.x >= 0 && r.y >= 0);
                assert!(r.x + r.w as i32 <= w as i32 && r.y + r.h as i32 <= h as i32);
            }
            assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
            // one target per segment, Back, the three tab buttons (and Exit on System), none overlapping
            let exit = usize::from(tab == ui::SettingsTab::System);
            assert_eq!(
                fr.targets.len(),
                expect.len() + 1 + 3 + exit,
                "{tab:?} {o:?}"
            );
            assert_eq!(
                fr.targets.iter().any(|(_, t)| *t == Target::Exit),
                exit == 1,
                "{tab:?} {o:?}"
            );
            for (i, (a, _)) in fr.targets.iter().enumerate() {
                for (b, _) in &fr.targets[i + 1..] {
                    assert!(!a.intersects(b), "{tab:?} {o:?}: {a:?} overlaps {b:?}");
                }
            }
        }
    }
    // every control appears on exactly one tab
    let all: Vec<Target> = ui::SettingsTab::ALL
        .into_iter()
        .flat_map(tab_expect)
        .collect();
    for (i, t) in all.iter().enumerate() {
        assert!(!all[i + 1..].contains(t), "{t:?} on two tabs");
    }
    assert_eq!(
        all.len(),
        5 + 3 + 2 + 2 + 3 + 2 + 2 + 3 + 3 + 4 + 4 + 2 + 2 + 3
    );
    // the selection moves with the input
    let mut other = common::settings_input();
    other.reader_size = 2;
    other.suspend = false;
    other.usb_mode = 1;
    for tab in ui::SettingsTab::ALL {
        other.tab = tab;
        assert_ne!(
            hash(&ui::settings(&f, &common::settings_input_tab(tab), P)),
            hash(&ui::settings(&f, &other, P))
        );
    }
}

/// The tab strip emits one `SettingsTab` target per tab, in strip order, and only the shown tab differs in look.
#[test]
fn settings_tab_strip_emits_tab_targets() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let mut shots = Vec::new();
        for tab in ui::SettingsTab::ALL {
            let fr = ui::settings(&f, &common::settings_input_tab(tab), o);
            let tabs: Vec<_> = fr
                .targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::SettingsTab(_)))
                .collect();
            assert_eq!(tabs.len(), 3, "{o:?}");
            for (t, (r, got)) in ui::SettingsTab::ALL.iter().zip(&tabs) {
                assert_eq!(*got, Target::SettingsTab(*t));
                assert!(r.w >= 80 && r.h >= 80, "{o:?} {r:?}");
                let (x, y) = center(*r);
                assert_eq!(hit_test(&fr, x, y), Some(Target::SettingsTab(*t)));
            }
            shots.push(hash(&fr));
        }
        assert_ne!(shots[0], shots[1]);
        assert_ne!(shots[1], shots[2]);
    }
}

/// The Away tab's reserved area is inside the margins and overlaps no target, in both orientations.
#[test]
fn settings_away_reserved_rect_is_free() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let r = ui::away_reserved(o);
        let (w, h) = ui::size(o);
        assert!(r.x >= 32 && r.y >= 32, "{o:?} {r:?}");
        assert!(r.x + r.w as i32 <= w as i32 - 32, "{o:?} {r:?}");
        assert!(r.y + r.h as i32 <= h as i32 - 32, "{o:?} {r:?}");
        // room for six 80 px toggles: two rows of three
        assert!(r.h >= 80 * 2 + 16 && r.w >= 3 * 80 + 2 * 16, "{o:?} {r:?}");
        let mut input = common::settings_input_tab(ui::SettingsTab::Away);
        input.quote_sets = Vec::new();
        let fr = ui::settings(&f, &input, o);
        for (t, tt) in &fr.targets {
            assert!(!r.intersects(t), "{o:?} {tt:?} overlaps the reserved area");
        }
    }
}

/// The quote-set toggles lie inside the reserved area, are at least 80 px, overlap nothing and emit
/// `QuoteSet(i)` in display order; six fit, more than six show six, and the state changes the look.
#[test]
fn settings_quote_set_toggles_fit_the_reserved_area() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let area = ui::away_reserved(o);
        for n in [1usize, 4, 6, 9] {
            let mut input = common::settings_input_tab(ui::SettingsTab::Away);
            input.quote_sets = (0..n)
                .map(|i| (format!("fortune-set-{i}-long-name"), i % 2 == 0))
                .collect();
            let fr = ui::settings(&f, &input, o);
            let sets: Vec<_> = fr
                .targets
                .iter()
                .filter_map(|(r, t)| match t {
                    Target::Set(Setting::QuoteSet(i)) => Some((*r, *i)),
                    _ => None,
                })
                .collect();
            assert_eq!(sets.len(), n.min(ui::QUOTE_SET_SLOTS), "{o:?} n={n}");
            for (k, (r, i)) in sets.iter().enumerate() {
                assert_eq!(usize::from(*i), k);
                assert!(r.w >= 80 && r.h >= 80, "{o:?} {r:?}");
                assert!(
                    r.x >= area.x
                        && r.y >= area.y
                        && r.x + r.w as i32 <= area.x + area.w as i32
                        && r.y + r.h as i32 <= area.y + area.h as i32,
                    "{o:?} {r:?} outside {area:?}"
                );
                let (x, y) = center(*r);
                assert_eq!(
                    hit_test(&fr, x, y),
                    Some(Target::Set(Setting::QuoteSet(*i)))
                );
            }
            for (i, (a, _)) in fr.targets.iter().enumerate() {
                for (b, _) in &fr.targets[i + 1..] {
                    assert!(!a.intersects(b), "{o:?} n={n}: {a:?} overlaps {b:?}");
                }
            }
        }
        let a = common::settings_input_tab(ui::SettingsTab::Away);
        let mut b = a.clone();
        b.quote_sets[1].1 = true;
        assert_ne!(
            hash(&ui::settings(&f, &a, o)),
            hash(&ui::settings(&f, &b, o))
        );
    }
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

// ---- search: strip icon, page label, the search frame ----

use common::search_rows;
use ui::{exit_rect, hit, search_rects, search_row_queue, search_view, Orientation};

fn target_rect(fr: &Frame, t: &Target) -> screen::Rect {
    fr.targets
        .iter()
        .find(|(_, x)| x == t)
        .unwrap_or_else(|| panic!("no {t:?} target"))
        .0
}

fn overlaps(a: screen::Rect, b: screen::Rect) -> bool {
    a.x < b.x + b.w as i32
        && b.x < a.x + a.w as i32
        && a.y < b.y + b.h as i32
        && b.y < a.y + a.h as i32
}

#[test]
fn magnifier_opens_search_on_the_dashboard_and_every_list() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let dash = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let list = reading_index(&f, &idx_feed(12), None, 0, o, &IndexMarks::default(), 0);
        let shelf = bookshelf_index(&f, &common::bookshelf(), 0, o, None, 0);
        for fr in [&dash, &list, &shelf] {
            let r = target_rect(fr, &Target::Search);
            assert_eq!(hit_test(fr, center(r).0, center(r).1), Some(Target::Search));
            assert!(!overlaps(r, exit_rect()), "magnifier over the exit square");
            // nothing else shares its pixels
            for (rr, t) in &fr.targets {
                if *t != Target::Search && !matches!(t, Target::Card(_)) {
                    assert!(!overlaps(r, *rr), "{t:?} overlaps the magnifier");
                }
            }
        }
        // a list's page label opens search too
        // The Bookshelf list's strip also has the `list` button, so its label starts further in.
        for (fr, x) in [(&list, 170), (&shelf, 230)] {
            let hits = fr
                .targets
                .iter()
                .filter(|(_, t)| *t == Target::Search)
                .count();
            assert_eq!(hits, 2, "magnifier plus page label");
            assert_eq!(hit_test(fr, x, 76), Some(Target::Search));
        }
    }
}

#[test]
fn the_cluster_and_reader_strip_do_not_move() {
    let f = Fonts::embedded();
    let dash = dashboard(&f, &common::dashboard_input(Some(30)), P);
    let list = reading_index(&f, &idx_feed(12), None, 0, P, &IndexMarks::default(), 0);
    for t in [
        Target::Rotate,
        Target::Settings,
        Target::Light(0),
        Target::Light(2),
    ] {
        assert_eq!(target_rect(&dash, &t), target_rect(&list, &t), "{t:?}");
    }
    let item = common::item("x", 20);
    let ctl = common::controls();
    let fr =
        ItemLayout::new(&f, &item, P, 1, &|_| None).page_frame(&f, 0, &common::nav(3), Some(&ctl));
    assert!(fr.targets.iter().all(|(_, t)| *t != Target::Search));
    // Settings and the contents carry no magnifier either.
    let st = ui::settings(&f, &common::settings_input(), P);
    assert!(st.targets.iter().all(|(_, t)| *t != Target::Search));
    let toc = ui::toc_index(&f, &common::toc(), 0, P);
    assert!(toc.targets.iter().all(|(_, t)| *t != Target::Search));
}

#[test]
fn search_view_hits_every_key_and_clears_the_exit_square() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = search_view(&f, "ab", &search_rows(), 0, o, 0);
        let (w, h) = fr.size();
        for ch in ('a'..='z').chain('0'..='9').chain([' ']) {
            let r = target_rect(&fr, &Target::Key(ch));
            assert!(r.w >= 80 && r.h >= 80, "{ch:?} {r:?}");
            let (cx, cy) = center(r);
            assert_eq!(hit_test(&fr, cx, cy), Some(Target::Key(ch)));
            assert!(!overlaps(r, exit_rect()));
            assert!(r.x + r.w as i32 <= w as i32 && r.y + r.h as i32 <= h as i32);
        }
        for t in [Target::KeyBackspace, Target::KeyClear, Target::Home] {
            let (cx, cy) = center(target_rect(&fr, &t));
            assert_eq!(hit_test(&fr, cx, cy), Some(t));
        }
        // no magnifier on the search view itself
        assert!(fr.targets.iter().all(|(_, t)| *t != Target::Search));
        // rects of a keystroke: the query row and the results area, clear of the keyboard
        let rects = search_rects(o);
        assert_eq!(fr.dynamic, rects.to_vec());
        let kb = target_rect(&fr, &Target::Key('1'));
        assert!(rects.iter().all(|r| !overlaps(*r, kb)));
        assert!(!overlaps(rects[0], rects[1]));
        assert!(rects[0].y >= TOP_STRIP_H, "below the strip");
    }
}

#[test]
fn search_rows_page_and_open_through_their_targets() {
    let f = Fonts::embedded();
    let rows = search_rows();
    let p0 = search_view(&f, "the", &rows, 0, P, 0);
    assert_eq!(p0.pages, 2);
    assert_eq!(rows_of(&p0), ["item-1", "item-2", "item-3"]);
    assert!(p0
        .targets
        .iter()
        .any(|(_, t)| *t == Target::OpenBook("b-7f3a".into())));
    assert!(p0.targets.iter().any(|(_, t)| matches!(t, Target::Book(_))));
    assert!(p0.targets.iter().all(|(_, t)| *t != Target::PrevPage));
    let next = target_rect(&p0, &Target::NextPage);
    assert_eq!(
        hit_test(&p0, center(next).0, center(next).1),
        Some(Target::NextPage)
    );
    // the second page has the rest and a previous button; a page past the end clamps
    let p1 = search_view(&f, "the", &rows, 1, P, 0);
    assert_eq!(rows_of(&p1), ["item-4", "item-5"]);
    assert!(p1.targets.iter().any(|(_, t)| *t == Target::PrevPage));
    assert!(p1.targets.iter().all(|(_, t)| *t != Target::NextPage));
    assert_eq!(hash(&search_view(&f, "the", &rows, 9, P, 0)), hash(&p1));
    // each row's target hits at its rect's centre, and its queue reads back
    let (r, t) = p0
        .targets
        .iter()
        .find(|(_, t)| *t == Target::ReadingRow("item-2".into()))
        .unwrap();
    assert_eq!(
        hit(&p0, center(*r).0, center(*r).1).map(|h| h.0),
        Some(t.clone())
    );
    assert_eq!(search_row_queue(&rows, t), Some(QueueId::Works));
    // no row overlaps the keyboard or the strip
    let kb = target_rect(&p0, &Target::Key('1'));
    for (rr, t) in &p0.targets {
        if matches!(
            t,
            Target::ReadingRow(_) | Target::OpenBook(_) | Target::Book(_)
        ) {
            assert!(rr.y + rr.h as i32 <= kb.y && rr.y >= TOP_STRIP_H);
        }
    }
}

#[test]
fn landscape_search_shows_three_rows_even_when_every_title_is_long() {
    let f = Fonts::embedded();
    let mut rows = search_rows();
    for r in &mut rows {
        r.title = format!(
            "{} and a tail long enough that the title could never fit on one line of the list",
            r.title
        );
    }
    let p0 = search_view(&f, "the", &rows, 0, L, 0);
    assert_eq!(p0.pages, 3);
    let kb = target_rect(&p0, &Target::Key('1'));
    let shown: Vec<_> = p0
        .targets
        .iter()
        .filter(|(_, t)| {
            matches!(
                t,
                Target::ReadingRow(_) | Target::OpenBook(_) | Target::Book(_)
            )
        })
        .collect();
    assert_eq!(shown.len(), 3);
    assert!(shown.iter().all(|(r, _)| r.y + r.h as i32 <= kb.y));
}

#[test]
fn empty_query_draws_no_rows_and_no_match_says_so() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for q in ["", "   "] {
            let fr = search_view(&f, q, &search_rows(), 0, o, 0);
            assert!(rows_of(&fr).is_empty() && fr.pages == 1);
            // rows passed with an empty query never show
            assert_eq!(hash(&fr), hash(&search_view(&f, q, &[], 0, o, 0)));
        }
        let none = search_view(&f, "zzqx", &[], 0, o, 0);
        assert!(rows_of(&none).is_empty());
        let empty = search_view(&f, "", &[], 0, o, 0);
        assert_ne!(hash(&none), hash(&empty));
    }
}

#[test]
fn a_long_query_keeps_its_tail_inside_the_field() {
    let f = Fonts::embedded();
    let q = "a very long query that keeps going well past the end of the field ".repeat(2);
    let fr = search_view(&f, &q, &[], 0, Orientation::Portrait, 0);
    let (w, _) = fr.size();
    // no ink in the right margin of the query row
    for y in 124..204 {
        for x in (w - 32)..w {
            assert_eq!(fr.surface.pixel(x, y), Some(255));
        }
    }
}
