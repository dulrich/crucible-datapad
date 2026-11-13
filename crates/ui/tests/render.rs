mod common;

use screen::Rect;
use std::collections::BTreeMap;
use ui::{
    away, dashboard, hit_test, reading_index, reading_item, reading_item_with, CardId, Feed, Fonts,
    Frame, Orientation, Target, HEIGHT, WIDTH,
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

fn idx_feed(n: usize) -> Feed<ui::ReadingIndex> {
    Feed::Fresh(feeds::cache::Cached {
        value: common::entries(n),
        fetched_at: 0,
        age_secs: 5,
    })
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
        ("reading-index", reading_index(f, &idx_feed(12), 0, P).0),
        (
            "reading-index-missing",
            reading_index(f, &Feed::Missing(None), 0, P).0,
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
            reading_index(f, &idx_feed(12), 0, L).0,
        ),
        ("reading-item-p1-landscape", reading_item(f, &item, 0, L).0),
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
            reading_item_with(f, &it, 0, P, &look).0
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
            reading_item_with(f, &it, 0, P, &look).0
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
    let (fr, pages) = reading_index(&f, &idx_feed(12), 0, P);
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
    let (fr2, _) = reading_index(&f, &idx_feed(12), 99, P);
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
    let (_, empty_pages) = reading_index(&f, &Feed::Missing(None), 0, P);
    assert_eq!(empty_pages, 1);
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
    let (ix, ipages) = reading_index(&f, &idx_feed(12), 0, L);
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
