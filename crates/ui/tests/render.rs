mod common;

use screen::Rect;
use std::collections::{BTreeMap, HashSet};
use ui::{
    away, busy_rects, dashboard, hit_test, reading_index, reading_item, reading_item_with, CardId,
    Feed, Fonts, Frame, Orientation, Target, HEIGHT, WIDTH,
};

const P: Orientation = Orientation::Portrait;
const L: Orientation = Orientation::Landscape;

fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn hash(f: &Frame) -> u64 {
    fnv1a(f.surface.data())
}

fn none() -> HashSet<String> {
    HashSet::new()
}

fn ids(v: &[&str]) -> HashSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn idx_feed(n: usize) -> Feed<ui::ReadingIndex> {
    Feed::Fresh(feeds::cache::Cached {
        value: common::entries(n),
        fetched_at: 0,
        age_secs: 5,
    })
}

fn busy_input() -> ui::DashboardInput {
    let mut i = common::dashboard_input(Some(30));
    i.busy = true;
    i
}

fn fixtures(f: &Fonts) -> Vec<(&'static str, Frame)> {
    let long = common::item(
        "An extraordinarily long title that must wrap across several lines without ever overflowing the page width or colliding with anything else Supercalifragilisticexpialidocious",
        30,
    );
    let mut long_input = common::dashboard_input(Some(30));
    long_input.reading = Feed::Fresh(feeds::cache::Cached {
        value: ui::ReadingIndex {
            items: vec![ui::ReadingEntry {
                title: "An extraordinarily long reading title that must wrap and be ellipsized in the small card without overflow at all".into(),
                ..common::entries(1).items.remove(0)
            }],
        },
        fetched_at: 0,
        age_secs: 5,
    });
    long_input.date =
        "Wednesday 30 September with a deliberately overlong date string for the header".into();
    let item = common::item("Three page item", 30);
    let (_, pages) = reading_item(f, &item, 0, P);
    assert!(pages >= 3, "fixture must span 3+ pages, got {pages}");
    vec![
        (
            "dashboard-fresh",
            dashboard(f, &common::dashboard_input(Some(30)), P),
        ),
        (
            "dashboard-stale",
            dashboard(f, &common::dashboard_input(Some(7200)), P),
        ),
        (
            "dashboard-missing",
            dashboard(f, &common::dashboard_input(None), P),
        ),
        ("dashboard-long-title", dashboard(f, &long_input, P)),
        ("reading-item-long-title", reading_item(f, &long, 0, P).0),
        ("reading-item-p1", reading_item(f, &item, 0, P).0),
        ("reading-item-last", reading_item(f, &item, pages - 1, P).0),
        (
            "reading-index",
            reading_index(f, &idx_feed(12), 0, P, &none(), None).0,
        ),
        (
            "reading-index-missing",
            reading_index(f, &Feed::Missing(None), 0, P, &none(), None).0,
        ),
        (
            "dashboard-fresh-landscape",
            dashboard(f, &common::dashboard_input(Some(30)), L),
        ),
        (
            "dashboard-missing-landscape",
            dashboard(f, &common::dashboard_input(None), L),
        ),
        (
            "reading-index-landscape",
            reading_index(f, &idx_feed(12), 0, L, &none(), None).0,
        ),
        ("reading-item-p1-landscape", reading_item(f, &item, 0, L).0),
        ("dashboard-busy", dashboard(f, &busy_input(), P)),
        ("dashboard-busy-landscape", dashboard(f, &busy_input(), L)),
        (
            "reading-item-unmarked",
            reading_item_with(f, &item, 0, P, false, &|_| None).0,
        ),
        (
            "reading-item-marked",
            reading_item_with(f, &item, 0, P, true, &|_| None).0,
        ),
        (
            "reading-item-unmarked-landscape",
            reading_item_with(f, &item, 0, L, false, &|_| None).0,
        ),
        (
            "reading-item-marked-landscape",
            reading_item_with(f, &item, 0, L, true, &|_| None).0,
        ),
        (
            "reading-index-pending",
            reading_index(f, &idx_feed(12), 0, P, &none(), Some("item-1")).0,
        ),
        (
            "reading-index-read-filtered",
            reading_index(
                f,
                &idx_feed(12),
                0,
                P,
                &ids(&["item-0", "item-2", "item-5"]),
                None,
            )
            .0,
        ),
        ("away-portrait", away(f, P, "14:05")),
        ("away-landscape", away(f, L, "14:05")),
        (
            "reading-item-callout",
            reading_item(f, &common::callout_item(), 0, P).0,
        ),
        (
            "reading-item-nested-list",
            reading_item(f, &common::nested_list_item(), 0, P).0,
        ),
        ("reading-item-image", {
            let buf = common::gradient(600, 300);
            let it = common::image_item(Some("item-0/img/0.pgm"), 600, 300, "gradient");
            let look = |_: &str| {
                Some(ui::Gray {
                    w: 600,
                    h: 300,
                    data: &buf[..],
                })
            };
            reading_item_with(f, &it, 0, P, false, &look).0
        }),
        ("reading-item-image-placeholder", {
            let buf = common::gradient(100, 50);
            let mut it = common::image_item(None, 600, 300, "A missing picture");
            it.blocks.insert(
                2,
                feeds::models::Block {
                    kind: feeds::models::BlockKind::Image,
                    src: Some("item-0/img/1.pgm".into()),
                    w: Some(600),
                    h: Some(300),
                    alt: Some("wrong-size buffer".into()),
                    ..Default::default()
                },
            );
            let look = |_: &str| {
                Some(ui::Gray {
                    w: 100,
                    h: 50,
                    data: &buf[..],
                })
            };
            reading_item_with(f, &it, 0, P, false, &look).0
        }),
    ]
}

#[test]
fn goldens() {
    let f = Fonts::embedded();
    let path = format!("{}/tests/goldens.txt", env!("CARGO_MANIFEST_DIR"));
    for (n, fr) in fixtures(&f) {
        // No ink in the outer margins (text overflow guard).
        let sf = &fr.surface;
        let (w, h) = fr.size();
        for y in 0..h {
            for x in (0..32).chain(w - 32..w) {
                assert_eq!(sf.pixel(x, y), Some(255), "{n}: ink in margin at ({x},{y})");
            }
        }
    }
    let got: BTreeMap<&str, u64> = fixtures(&f).iter().map(|(n, fr)| (*n, hash(fr))).collect();
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        let body: String = got.iter().map(|(n, h)| format!("{n} {h:016x}\n")).collect();
        std::fs::write(&path, body).unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path)
        .expect("goldens.txt (run UPDATE_GOLDENS=1 cargo test -p ui)");
    let want: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.split_once(' ')).collect();
    for (n, h) in &got {
        assert_eq!(
            want.get(n).copied(),
            Some(format!("{h:016x}").as_str()),
            "golden mismatch for {n}"
        );
    }
}

#[test]
fn rendering_is_deterministic() {
    let f = Fonts::embedded();
    let a = hash(&dashboard(&f, &common::dashboard_input(Some(30)), P));
    let b = hash(&dashboard(&f, &common::dashboard_input(Some(30)), P));
    assert_eq!(a, b);
    let item = common::item("x", 20);
    assert_eq!(
        hash(&reading_item(&f, &item, 1, P).0),
        hash(&reading_item(&f, &item, 1, P).0)
    );
}

#[test]
fn states_differ_visibly() {
    let f = Fonts::embedded();
    let h: Vec<u64> = [Some(30), Some(7200), None]
        .iter()
        .map(|a| hash(&dashboard(&f, &common::dashboard_input(*a), P)))
        .collect();
    assert!(h[0] != h[1] && h[1] != h[2] && h[0] != h[2]);
}

fn center(r: Rect) -> (i32, i32) {
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}

#[test]
fn dashboard_hit_testing() {
    let f = Fonts::embedded();
    let fr = dashboard(&f, &common::dashboard_input(Some(30)), P);
    assert_eq!((fr.surface.width(), fr.surface.height()), (WIDTH, HEIGHT));
    // The exit corner wins even over the clock card it overlaps.
    assert_eq!(hit_test(&fr, 1071, 0), Some(Target::Exit));
    assert_eq!(hit_test(&fr, 912, 159), Some(Target::Exit));
    assert_ne!(hit_test(&fr, 911, 159), Some(Target::Exit));
    assert_ne!(hit_test(&fr, 912, 160), Some(Target::Exit));
    for want in [
        CardId::Clock,
        CardId::Weather,
        CardId::TokenBurn,
        CardId::Fleet,
        CardId::Reading,
    ] {
        let (r, _) = fr
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Card(want.clone()))
            .unwrap_or_else(|| panic!("no target for {want:?}"));
        let (x, y) = center(*r);
        assert_eq!(hit_test(&fr, x, y), Some(Target::Card(want)));
    }
    assert_eq!(hit_test(&fr, 500, 1420), None);
    // Dynamic rects stay out of the exit corner.
    assert!(!fr.dynamic.is_empty());
    for d in &fr.dynamic {
        assert!(d.x + d.w as i32 <= 912 || d.y + d.h as i32 <= 0);
    }
}

#[test]
fn reading_index_hit_testing() {
    let f = Fonts::embedded();
    let (fr, pages) = reading_index(&f, &idx_feed(12), 0, P, &none(), None);
    assert_eq!(pages, 2);
    let rows: Vec<_> = fr
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .collect();
    assert_eq!(rows.len(), 7);
    for (i, (r, _)) in rows.iter().enumerate() {
        let (x, y) = center(*r);
        assert_eq!(
            hit_test(&fr, x, y),
            Some(Target::ReadingRow(format!("item-{i}")))
        );
    }
    assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
    assert_eq!(hit_test(&fr, 1000, 80), Some(Target::Exit));
    // Page 2 lists the rest; out-of-range pages clamp.
    let (fr2, _) = reading_index(&f, &idx_feed(12), 99, P, &none(), None);
    let ids: Vec<_> = fr2
        .targets
        .iter()
        .filter_map(|(_, t)| {
            if let Target::ReadingRow(i) = t {
                Some(i.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(ids, ["item-7", "item-8", "item-9", "item-10", "item-11"]);
    let (_, empty_pages) = reading_index(&f, &Feed::Missing(None), 0, P, &none(), None);
    assert_eq!(empty_pages, 1);
}

#[test]
fn reading_index_landscape_margins_turn_pages() {
    let f = Fonts::embedded();
    let (fr, _) = reading_index(&f, &idx_feed(12), 0, L, &none(), None);
    let row = fr
        .targets
        .iter()
        .find(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .map(|(r, _)| *r)
        .unwrap();
    let (cx, y) = center(row);
    assert_eq!(hit_test(&fr, 100, y), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 1350, y), Some(Target::NextPage));
    assert!(matches!(hit_test(&fr, cx, y), Some(Target::ReadingRow(_))));
}

#[test]
fn item_page_zones() {
    let f = Fonts::embedded();
    let item = common::item("Zones", 30);
    let (fr, pages) = reading_item(&f, &item, 1, P);
    assert!(pages >= 3);
    assert_eq!(hit_test(&fr, 100, 700), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 536, 700), None);
    assert_eq!(hit_test(&fr, 900, 700), Some(Target::NextPage));
    assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
    assert_eq!(hit_test(&fr, 1000, 100), Some(Target::Exit));
    // Pages differ; out-of-range clamps to the last page.
    assert_ne!(hash(&reading_item(&f, &item, 0, P).0), hash(&fr));
    assert_eq!(
        hash(&reading_item(&f, &item, pages + 5, P).0),
        hash(&reading_item(&f, &item, pages - 1, P).0)
    );
}

#[test]
fn feed_notes() {
    let f = common::dashboard_input(Some(7200));
    assert_eq!(f.weather.note().as_deref(), Some("stale · 2 h"));
    assert_eq!(
        common::dashboard_input(None).weather.note().as_deref(),
        Some("unavailable")
    );
    assert_eq!(common::dashboard_input(Some(1)).weather.note(), None);
}

/// No ink in the 6 px band just inside each card's bottom border (text must not touch the frame).
fn assert_card_bottoms_clear(name: &str, fr: &Frame) {
    for (r, t) in &fr.targets {
        if !matches!(t, Target::Card(c) if *c != CardId::Clock) {
            continue;
        }
        let bottom = r.y + r.h as i32 - 3; // inner edge of the 3 px border
        for y in bottom - 6..bottom {
            for x in r.x + 3..r.x + r.w as i32 - 3 {
                assert_eq!(
                    fr.surface.pixel(x as u32, y as u32),
                    Some(255),
                    "{name}: ink near the bottom border of {t:?} at ({x},{y})"
                );
            }
        }
    }
}

#[test]
fn card_bottoms_clear_of_text() {
    let f = Fonts::embedded();
    for (n, fr) in fixtures(&f) {
        if n.starts_with("dashboard") {
            assert_card_bottoms_clear(n, &fr);
        }
    }
    // Fleet with more than 3 hosts ("+N more") and an overlong reading title.
    let mut input = common::dashboard_input(Some(30));
    let host = input.status.value().unwrap().hosts[0].clone();
    let many = ui::Status {
        hosts: (0..6)
            .map(|i| ui::Host {
                host_id: format!("host-{i}"),
                ..host.clone()
            })
            .collect(),
    };
    input.status = Feed::Fresh(feeds::cache::Cached {
        value: many,
        fetched_at: 0,
        age_secs: 1,
    });
    assert_card_bottoms_clear("fleet-many", &dashboard(&f, &input, P));
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w as i32
        && b.x < a.x + a.w as i32
        && a.y < b.y + b.h as i32
        && b.y < a.y + a.h as i32
}

#[test]
fn control_strip_hit_testing_both_orientations() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = dashboard(&f, &common::dashboard_input(Some(30)), o);
        assert_eq!(fr.size(), ui::size(o));
        let exit = Rect::new(fr.size().0 as i32 - 160, 0, 160, 160);
        let mut want: Vec<Target> = (0..=2).map(Target::Light).collect();
        want.push(Target::Refresh);
        want.push(Target::Rotate);
        for t in want {
            let (r, _) = fr.targets.iter().find(|(_, x)| *x == t).unwrap();
            assert!(r.h >= 96, "{o:?} {t:?} too short");
            assert!(!overlaps(*r, exit), "{o:?} {t:?} in exit corner");
            for (cr, ct) in &fr.targets {
                if matches!(ct, Target::Card(_)) {
                    assert!(!overlaps(*r, *cr), "{o:?} {t:?} overlaps {ct:?}");
                }
            }
            for d in &fr.dynamic {
                assert!(!overlaps(*r, *d), "{o:?} {t:?} overlaps dynamic {d:?}");
            }
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(t));
        }
    }
}

#[test]
fn landscape_exit_is_logical_top_right() {
    let f = Fonts::embedded();
    let fr = dashboard(&f, &common::dashboard_input(Some(30)), L);
    assert_eq!(hit_test(&fr, 1447, 0), Some(Target::Exit));
    assert_eq!(hit_test(&fr, 1288, 159), Some(Target::Exit));
    assert_ne!(hit_test(&fr, 1287, 159), Some(Target::Exit));
    assert_ne!(hit_test(&fr, 1071, 0), Some(Target::Exit));
    let (it, _) = reading_item(&f, &common::item("x", 20), 0, L);
    assert_eq!(hit_test(&it, 1400, 100), Some(Target::Exit));
}

#[test]
fn landscape_dashboard_cards_clear_and_hit() {
    let f = Fonts::embedded();
    for age in [Some(30), Some(7200), None] {
        let fr = dashboard(&f, &common::dashboard_input(age), L);
        assert_card_bottoms_clear("landscape", &fr);
        let cards: Vec<_> = fr
            .targets
            .iter()
            .filter(|(_, t)| matches!(t, Target::Card(_)))
            .collect();
        assert_eq!(cards.len(), 5);
        for (i, (a, ta)) in cards.iter().enumerate() {
            let (x, y) = center(*a);
            assert_eq!(hit_test(&fr, x, y).as_ref(), Some(ta));
            assert!(a.x + a.w as i32 <= 1448 && a.y + a.h as i32 <= 1072 - 40);
            for (b, _) in &cards[i + 1..] {
                assert!(!overlaps(*a, *b), "{ta:?} overlaps");
            }
        }
    }
}

#[test]
fn landscape_reader_paginates() {
    let f = Fonts::embedded();
    let item = common::item("Long", 30);
    let (_, pp) = reading_item(&f, &item, 0, P);
    let (fr, pl) = reading_item(&f, &item, 0, L);
    assert!(pl > 1 && pl > pp, "landscape {pl} pages vs portrait {pp}");
    assert_eq!(fr.size(), (1448, 1072));
    assert_eq!(hit_test(&fr, 100, 600), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 1300, 600), Some(Target::NextPage));
    let (ix, ipages) = reading_index(&f, &idx_feed(12), 0, L, &none(), None);
    assert_eq!(ipages, 3);
    let rows = ix
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .count();
    assert_eq!(rows, 5);
}

#[test]
fn away_is_static() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = away(&f, o, "14:05");
        assert_eq!(fr.size(), ui::size(o));
        assert!(fr.targets.is_empty() && fr.dynamic.is_empty());
        assert!(fr.surface.data().iter().any(|&b| b < 128));
        assert_eq!(hit_test(&fr, 500, 900), None);
    }
}

#[test]
fn refresh_target_hit_tests_in_both_orientations() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for busy in [false, true] {
            let mut input = common::dashboard_input(Some(30));
            input.busy = busy;
            let fr = dashboard(&f, &input, o);
            let (r, _) = fr
                .targets
                .iter()
                .find(|(_, t)| *t == Target::Refresh)
                .expect("refresh target");
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(Target::Refresh), "{o:?}");
            assert_eq!(busy_rects(o)[1], *r, "{o:?} busy rect is the refresh rect");
        }
    }
}

fn ui_contains(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w as i32 && y < r.y + r.h as i32
}

#[test]
fn busy_diff_is_confined_to_busy_rects() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let idle = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let busy = dashboard(&f, &busy_input(), o);
        assert_ne!(hash(&idle), hash(&busy), "{o:?} busy must differ");
        let rects = busy_rects(o);
        let (w, h) = idle.size();
        let (mut in_refresh, mut in_status) = (0, 0);
        for y in 0..h {
            for x in 0..w {
                if idle.surface.pixel(x, y) == busy.surface.pixel(x, y) {
                    continue;
                }
                let (xi, yi) = (x as i32, y as i32);
                let hit = rects.iter().position(|r| ui_contains(*r, xi, yi));
                assert!(hit.is_some(), "{o:?}: diff outside busy rects at ({x},{y})");
                if hit == Some(0) {
                    in_status += 1;
                } else {
                    in_refresh += 1;
                }
            }
        }
        assert!(in_status > 0 && in_refresh > 0, "{o:?}: both rects change");
    }
}

#[test]
fn mark_read_target_and_states() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    for o in [P, L] {
        let (_, pages) = reading_item(&f, &item, 0, o);
        let mut hashes = Vec::new();
        for marked in [false, true] {
            for page in 0..pages {
                let (fr, _) = reading_item_with(&f, &item, page, o, marked, &|_| None);
                let (r, _) = fr
                    .targets
                    .iter()
                    .find(|(_, t)| *t == Target::MarkRead)
                    .unwrap_or_else(|| panic!("{o:?} p{page}: mark-read target"));
                let exit = Rect::new(fr.size().0 as i32 - 160, 0, 160, 160);
                assert!(!overlaps(*r, exit), "{o:?} mark-read in exit corner");
                let (x, y) = center(*r);
                assert_eq!(hit_test(&fr, x, y), Some(Target::MarkRead));
                if page == 0 {
                    hashes.push(hash(&fr));
                }
            }
        }
        assert_ne!(hashes[0], hashes[1], "{o:?} marked differs from unmarked");
    }
}

#[test]
fn read_set_filters_index_and_page_count() {
    let f = Fonts::embedded();
    // Portrait fits 7 rows per page: 8 items = 2 pages, minus one read = 1 page.
    let (_, full) = reading_index(&f, &idx_feed(8), 0, P, &none(), None);
    assert_eq!(full, 2);
    let (fr, filtered) = reading_index(&f, &idx_feed(8), 0, P, &ids(&["item-3"]), None);
    assert_eq!(filtered, 1);
    let rows: Vec<&Target> = fr
        .targets
        .iter()
        .map(|(_, t)| t)
        .filter(|t| matches!(t, Target::ReadingRow(_)))
        .collect();
    assert_eq!(rows.len(), 7);
    assert!(!rows.contains(&&Target::ReadingRow("item-3".into())));
    // Unknown ids in the read set are harmless.
    let (_, same) = reading_index(&f, &idx_feed(8), 0, P, &ids(&["nope"]), None);
    assert_eq!(same, 2);
}

#[test]
fn pending_row_is_drawn_busy_only_for_that_row() {
    let f = Fonts::embedded();
    let plain = reading_index(&f, &idx_feed(12), 0, P, &none(), None).0;
    let pend = reading_index(&f, &idx_feed(12), 0, P, &none(), Some("item-1")).0;
    let unknown = reading_index(&f, &idx_feed(12), 0, P, &none(), Some("nope")).0;
    assert_ne!(hash(&plain), hash(&pend));
    assert_eq!(hash(&plain), hash(&unknown));
    let (row, _) = pend
        .targets
        .iter()
        .find(|(_, t)| *t == Target::ReadingRow("item-1".into()))
        .unwrap();
    for y in 0..plain.size().1 {
        for x in 0..plain.size().0 {
            if plain.surface.pixel(x, y) != pend.surface.pixel(x, y) {
                let (xi, yi) = (x as i32, y as i32);
                assert!(
                    ui_contains(*row, xi, yi),
                    "diff outside pending row ({x},{y})"
                );
            }
        }
    }
}

#[test]
fn index_short_titles_pack_tighter_rows() {
    let f = Fonts::embedded();
    // Every other title fits one line: those rows drop the empty second title line (124 vs 166 px).
    let mut idx = common::entries(12);
    for e in idx.items.iter_mut().step_by(2) {
        e.title = "Short".into();
    }
    let feed = Feed::Fresh(feeds::cache::Cached {
        value: idx,
        fetched_at: 0,
        age_secs: 5,
    });
    let (fr, pages) = reading_index(&f, &feed, 0, P, &none(), None);
    let rows: Vec<_> = fr
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .map(|(r, _)| *r)
        .collect();
    // 1170 px body: four 124 + four 166 rows = 1160 fit, versus 7 fixed rows before.
    assert_eq!(rows.len(), 8);
    assert_eq!(pages, 2);
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.h, if i % 2 == 0 { 124 } else { 166 }, "row {i}");
        if i > 0 {
            assert_eq!(
                r.y,
                rows[i - 1].y + rows[i - 1].h as i32,
                "rows are contiguous"
            );
        }
    }
    // Page 2 holds the remaining four.
    let (fr2, _) = reading_index(&f, &feed, 1, P, &none(), None);
    let n = fr2
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .count();
    assert_eq!(n, 4);
}
