mod common;

use screen::Rect;
use std::collections::BTreeMap;
use ui::{
    dashboard, hit_test, reading_index, reading_item, CardId, Feed, Fonts, Frame, Target, HEIGHT,
    WIDTH,
};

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
    let (_, pages) = reading_item(f, &item, 0);
    assert!(pages >= 3, "fixture must span 3+ pages, got {pages}");
    vec![
        (
            "dashboard-fresh",
            dashboard(f, &common::dashboard_input(Some(30))),
        ),
        (
            "dashboard-stale",
            dashboard(f, &common::dashboard_input(Some(7200))),
        ),
        (
            "dashboard-missing",
            dashboard(f, &common::dashboard_input(None)),
        ),
        ("dashboard-long-title", dashboard(f, &long_input)),
        ("reading-item-long-title", reading_item(f, &long, 0).0),
        ("reading-item-p1", reading_item(f, &item, 0).0),
        ("reading-item-last", reading_item(f, &item, pages - 1).0),
        ("reading-index", reading_index(f, &idx_feed(12), 0).0),
        (
            "reading-index-missing",
            reading_index(f, &Feed::Missing(None), 0).0,
        ),
    ]
}

#[test]
fn goldens() {
    let f = Fonts::embedded();
    let path = format!("{}/tests/goldens.txt", env!("CARGO_MANIFEST_DIR"));
    for (n, fr) in fixtures(&f) {
        // No ink in the outer margins (text overflow guard).
        let sf = &fr.surface;
        for y in 0..HEIGHT {
            for x in (0..32).chain(WIDTH - 32..WIDTH) {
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
    let a = hash(&dashboard(&f, &common::dashboard_input(Some(30))));
    let b = hash(&dashboard(&f, &common::dashboard_input(Some(30))));
    assert_eq!(a, b);
    let item = common::item("x", 20);
    assert_eq!(
        hash(&reading_item(&f, &item, 1).0),
        hash(&reading_item(&f, &item, 1).0)
    );
}

#[test]
fn states_differ_visibly() {
    let f = Fonts::embedded();
    let h: Vec<u64> = [Some(30), Some(7200), None]
        .iter()
        .map(|a| hash(&dashboard(&f, &common::dashboard_input(*a))))
        .collect();
    assert!(h[0] != h[1] && h[1] != h[2] && h[0] != h[2]);
}

fn center(r: Rect) -> (i32, i32) {
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}

#[test]
fn dashboard_hit_testing() {
    let f = Fonts::embedded();
    let fr = dashboard(&f, &common::dashboard_input(Some(30)));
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
    let (fr, pages) = reading_index(&f, &idx_feed(12), 0);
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
    let (fr2, _) = reading_index(&f, &idx_feed(12), 99);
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
    let (_, empty_pages) = reading_index(&f, &Feed::Missing(None), 0);
    assert_eq!(empty_pages, 1);
}

#[test]
fn item_page_zones() {
    let f = Fonts::embedded();
    let item = common::item("Zones", 30);
    let (fr, pages) = reading_item(&f, &item, 1);
    assert!(pages >= 3);
    assert_eq!(hit_test(&fr, 100, 700), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 536, 700), None);
    assert_eq!(hit_test(&fr, 900, 700), Some(Target::NextPage));
    assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
    assert_eq!(hit_test(&fr, 1000, 100), Some(Target::Exit));
    // Pages differ; out-of-range clamps to the last page.
    assert_ne!(hash(&reading_item(&f, &item, 0).0), hash(&fr));
    assert_eq!(
        hash(&reading_item(&f, &item, pages + 5).0),
        hash(&reading_item(&f, &item, pages - 1).0)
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
    assert_card_bottoms_clear("fleet-many", &dashboard(&f, &input));
}
