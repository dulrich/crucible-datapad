mod common;

use common::{busy_input, fixtures, ids, idx_feed, none, reading_item, tab_input, L, P};
use screen::Rect;
use std::collections::BTreeMap;
use ui::{
    away, bookshelf_index, busy_rects, dashboard, hit_test, reading_index, CardId, Feed, Fonts,
    Frame, ItemLayout, ItemNav, QueueId, Target, UsbControl, HEIGHT, WIDTH,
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

#[test]
fn goldens() {
    let f = Fonts::embedded();
    let path = format!("{}/tests/goldens.txt", env!("CARGO_MANIFEST_DIR"));
    let mut got: BTreeMap<&str, u64> = BTreeMap::new();
    for (n, fr) in fixtures(&f) {
        // No ink in the outer margins (text overflow guard).
        let sf = &fr.surface;
        let (w, h) = fr.size();
        // Full-bleed gallery images legitimately ink the margins.
        let h = if n.starts_with("away-gallery") { 0 } else { h };
        for y in 0..h {
            for x in (0..32).chain(w - 32..w) {
                assert_eq!(sf.pixel(x, y), Some(255), "{n}: ink in margin at ({x},{y})");
            }
        }
        got.insert(n, hash(&fr));
    }
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        let body: String = got.iter().map(|(n, h)| format!("{n} {h:016x}\n")).collect();
        std::fs::write(&path, body).unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path)
        .expect("goldens.txt (run UPDATE_GOLDENS=1 cargo test -p ui)");
    let want: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.split_once(' ')).collect();
    let missing: Vec<&str> = got
        .keys()
        .filter(|n| !want.contains_key(*n))
        .copied()
        .collect();
    let stale: Vec<&str> = want
        .keys()
        .filter(|n| !got.contains_key(*n))
        .copied()
        .collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "golden keys differ: fixtures without a golden {missing:?}; goldens without a fixture {stale:?}"
    );
    for (n, h) in &got {
        assert_eq!(want[n], format!("{h:016x}"), "golden mismatch for {n}");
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
        hash(&reading_item(&f, &item, 1, P)),
        hash(&reading_item(&f, &item, 1, P))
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
    for want in [CardId::Clock, CardId::Weather, CardId::TokenBurn] {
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
    let fr = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &none(),
        None,
        &Default::default(),
    );
    let pages = fr.pages;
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
    let fr2 = reading_index(
        &f,
        &idx_feed(12),
        None,
        99,
        P,
        &none(),
        None,
        &Default::default(),
    );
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
    let empty_pages = reading_index(
        &f,
        &Feed::Missing(None),
        None,
        0,
        P,
        &none(),
        None,
        &Default::default(),
    )
    .pages;
    assert_eq!(empty_pages, 1);
}

#[test]
fn reading_index_landscape_margins_turn_pages() {
    let f = Fonts::embedded();
    let fr = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        L,
        &none(),
        None,
        &Default::default(),
    );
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
    let fr = reading_item(&f, &item, 1, P);
    let pages = fr.pages;
    assert!(pages >= 3);
    assert_eq!(hit_test(&fr, 100, 700), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 536, 700), None);
    assert_eq!(hit_test(&fr, 900, 700), Some(Target::NextPage));
    assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
    assert_eq!(hit_test(&fr, 1000, 100), Some(Target::Exit));
    // Pages differ; out-of-range clamps to the last page.
    assert_ne!(hash(&reading_item(&f, &item, 0, P)), hash(&fr));
    assert_eq!(
        hash(&reading_item(&f, &item, pages + 5, P)),
        hash(&reading_item(&f, &item, pages - 1, P))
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

/// No ink in the 4 px just below a section's rect (the weather and token-burn sections must not
/// spill into the gap above the next section), nor between the queue column and the bottom row.
fn assert_sections_clear(name: &str, fr: &Frame, o: ui::Orientation) {
    let blank = |x0: i32, x1: i32, y0: i32, y1: i32, what: &str| {
        for y in y0..y1 {
            for x in x0..x1 {
                assert_eq!(
                    fr.surface.pixel(x as u32, y as u32),
                    Some(255),
                    "{name}: ink in {what} at ({x},{y})"
                );
            }
        }
    };
    for (r, t) in &fr.targets {
        if matches!(t, Target::Card(c) if *c != CardId::Clock) {
            let bottom = r.y + r.h as i32;
            blank(
                r.x,
                r.x + r.w as i32,
                bottom,
                bottom + 4,
                &format!("gap under {t:?}"),
            );
        }
    }
    let row_y = busy_rects(o)[1].y;
    blank(
        40,
        fr.size().0 as i32 - 40,
        row_y - 26,
        row_y - 14,
        "band above the bottom row",
    );
}

#[test]
fn sections_clear_of_overflow() {
    let f = Fonts::embedded();
    for (n, fr) in fixtures(&f) {
        if n.starts_with("dashboard") {
            let o = if n.ends_with("landscape") { L } else { P };
            assert_sections_clear(n, &fr, o);
        }
    }
    // An overlong reading title and a long book title wrap and ellipsize inside the column.
    let mut input = tab_input(QueueId::Bookshelf);
    input.bookshelf[0].title =
        "An extraordinarily long book title that goes on and on and on and on and on and on and on"
            .into();
    input.bookshelf[0].author =
        Some("An author whose name is far too long to fit on the line at all".into());
    for o in [P, L] {
        assert_sections_clear("long-book", &dashboard(&f, &input, o), o);
    }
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
            assert!(!r.intersects(&exit), "{o:?} {t:?} in exit corner");
            for (cr, ct) in &fr.targets {
                if matches!(ct, Target::Card(_)) {
                    assert!(!r.intersects(cr), "{o:?} {t:?} overlaps {ct:?}");
                }
            }
            for d in &fr.dynamic {
                assert!(!r.intersects(d), "{o:?} {t:?} overlaps dynamic {d:?}");
            }
            let (x, y) = center(*r);
            assert_eq!(hit_test(&fr, x, y), Some(t));
        }
    }
}

#[test]
fn usb_target_only_in_button_state_both_orientations() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let hidden = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let exit = Rect::new(hidden.size().0 as i32 - 160, 0, 160, 160);
        for state in [UsbControl::Hidden, UsbControl::ReplugHint] {
            let fr = dashboard(&f, &common::usb_input(state), o);
            assert!(
                !fr.targets.iter().any(|(_, t)| *t == Target::Usb),
                "{o:?} {state:?}"
            );
            let tl: Vec<_> = fr.targets.iter().map(|(r, t)| (*r, t.clone())).collect();
            let hl: Vec<_> = hidden
                .targets
                .iter()
                .map(|(r, t)| (*r, t.clone()))
                .collect();
            assert_eq!(tl, hl, "{o:?} {state:?} target list is the hidden one");
        }
        let fr = dashboard(&f, &common::usb_input(UsbControl::Button), o);
        let (r, _) = fr
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Usb)
            .expect("usb target");
        assert!(r.h >= 96, "{o:?} usb too short");
        assert!(!r.intersects(&exit), "{o:?} usb in exit corner");
        for (cr, ct) in &fr.targets {
            if *ct != Target::Usb && *ct != Target::Card(CardId::Clock) {
                assert!(!r.intersects(cr), "{o:?} usb overlaps {ct:?}");
            }
        }
        for d in &fr.dynamic {
            assert!(!r.intersects(d), "{o:?} usb overlaps dynamic {d:?}");
        }
        let (x, y) = center(*r);
        assert_eq!(hit_test(&fr, x, y), Some(Target::Usb), "{o:?}");
        // Every other target still has its hidden rect.
        for (hr, ht) in &hidden.targets {
            assert!(
                fr.targets.iter().any(|(r2, t2)| r2 == hr && t2 == ht),
                "{o:?} {ht:?} moved"
            );
        }
    }
}

#[test]
fn usb_control_only_changes_pixels_in_its_column() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let base = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let fr = dashboard(&f, &common::usb_input(UsbControl::Button), o);
        let hint = dashboard(&f, &common::usb_input(UsbControl::ReplugHint), o);
        let (r, _) = fr.targets.iter().find(|(_, t)| *t == Target::Usb).unwrap();
        let (w, h) = base.size();
        for other in [&fr, &hint] {
            let mut changed = 0;
            for y in 0..h {
                for x in 0..w {
                    if base.surface.pixel(x, y) != other.surface.pixel(x, y) {
                        changed += 1;
                        assert!(
                            r.contains(x as i32, y as i32),
                            "{o:?} pixel ({x},{y}) outside usb rect"
                        );
                    }
                }
            }
            assert!(changed > 0, "{o:?} control draws something");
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
    let it = reading_item(&f, &common::item("x", 20), 0, L);
    assert_eq!(hit_test(&it, 1400, 100), Some(Target::Exit));
}

#[test]
fn landscape_dashboard_cards_clear_and_hit() {
    let f = Fonts::embedded();
    for age in [Some(30), Some(7200), None] {
        let fr = dashboard(&f, &common::dashboard_input(age), L);
        assert_sections_clear("landscape", &fr, L);
        let cards: Vec<_> = fr
            .targets
            .iter()
            .filter(|(_, t)| matches!(t, Target::Card(_)))
            .collect();
        assert_eq!(cards.len(), 3);
        for (i, (a, ta)) in cards.iter().enumerate() {
            let (x, y) = center(*a);
            assert_eq!(hit_test(&fr, x, y).as_ref(), Some(ta));
            assert!(a.x + a.w as i32 <= 1448 && a.y + a.h as i32 <= 1072 - 40);
            for (b, _) in &cards[i + 1..] {
                assert!(!a.intersects(b), "{ta:?} overlaps");
            }
        }
    }
}

#[test]
fn landscape_reader_paginates() {
    let f = Fonts::embedded();
    let item = common::item("Long", 30);
    let pp = reading_item(&f, &item, 0, P).pages;
    let fr = reading_item(&f, &item, 0, L);
    let pl = fr.pages;
    assert!(pl > 1 && pl > pp, "landscape {pl} pages vs portrait {pp}");
    assert_eq!(fr.size(), (1448, 1072));
    assert_eq!(hit_test(&fr, 100, 600), Some(Target::PrevPage));
    assert_eq!(hit_test(&fr, 1300, 600), Some(Target::NextPage));
    let ix = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        L,
        &none(),
        None,
        &Default::default(),
    );
    let ipages = ix.pages;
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
                let hit = rects.iter().position(|r| r.contains(xi, yi));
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
        let pages = reading_item(&f, &item, 0, o).pages;
        let mut hashes = Vec::new();
        for marked in [false, true] {
            for page in 0..pages {
                let fr = ItemLayout::new(&f, &item, o, 1, &|_| None).page_frame(
                    &f,
                    page,
                    marked,
                    &ItemNav::default(),
                );
                let (r, _) = fr
                    .targets
                    .iter()
                    .find(|(_, t)| *t == Target::MarkRead)
                    .unwrap_or_else(|| panic!("{o:?} p{page}: mark-read target"));
                let exit = Rect::new(fr.size().0 as i32 - 160, 0, 160, 160);
                assert!(!r.intersects(&exit), "{o:?} mark-read in exit corner");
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
    let full = reading_index(
        &f,
        &idx_feed(8),
        None,
        0,
        P,
        &none(),
        None,
        &Default::default(),
    )
    .pages;
    assert_eq!(full, 2);
    let fr = reading_index(
        &f,
        &idx_feed(8),
        None,
        0,
        P,
        &ids(&["item-3"]),
        None,
        &Default::default(),
    );
    let filtered = fr.pages;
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
    let same = reading_index(
        &f,
        &idx_feed(8),
        None,
        0,
        P,
        &ids(&["nope"]),
        None,
        &Default::default(),
    )
    .pages;
    assert_eq!(same, 2);
}

#[test]
fn pending_row_is_drawn_busy_only_for_that_row() {
    let f = Fonts::embedded();
    let plain = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &none(),
        None,
        &Default::default(),
    );
    let pend = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &none(),
        Some("item-1"),
        &Default::default(),
    );
    let unknown = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &none(),
        Some("nope"),
        &Default::default(),
    );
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
                assert!(row.contains(xi, yi), "diff outside pending row ({x},{y})");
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
    let fr = reading_index(&f, &feed, None, 0, P, &none(), None, &Default::default());
    let pages = fr.pages;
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
    let fr2 = reading_index(&f, &feed, None, 1, P, &none(), None, &Default::default());
    let n = fr2
        .targets
        .iter()
        .filter(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .count();
    assert_eq!(n, 4);
}

#[test]
fn settings_button_hit_tests_in_both_orientations() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let (r, _) = fr
            .targets
            .iter()
            .find(|(_, t)| *t == Target::Settings)
            .expect("settings target");
        assert!(r.h >= 96, "{o:?} settings too short");
        let (x, y) = center(*r);
        assert_eq!(hit_test(&fr, x, y), Some(Target::Settings));
        for (br, bt) in &fr.targets {
            if *bt != Target::Settings {
                assert!(!r.intersects(br), "{o:?} settings overlaps {bt:?}");
            }
        }
        // The away-mode control left the dashboard.
        assert!(!fr
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::AwayMode(_))));
    }
}

#[test]
fn queue_tabs_select_and_hit_test() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let mut hashes = Vec::new();
        for sel in QueueId::ALL {
            let fr = dashboard(&f, &tab_input(sel), o);
            hashes.push(hash(&fr));
            let queues: Vec<_> = fr
                .targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::Queue(_)))
                .collect();
            // four tabs plus the single "open list" affordance
            assert_eq!(queues.len(), 5, "{o:?} {sel:?}");
            for (i, q) in QueueId::ALL.into_iter().enumerate() {
                let (r, _) = queues[i];
                assert_eq!(queues[i].1, Target::Queue(q), "tab order");
                let (x, y) = center(*r);
                assert_eq!(hit_test(&fr, x, y), Some(Target::Queue(q)));
                // the selected tab is drawn inverted, the others are not
                let ink = fr.surface.pixel(r.x as u32 + 10, r.y as u32 + 10);
                assert_eq!(
                    ink,
                    Some(if q == sel { 0 } else { 255 }),
                    "{o:?} {sel:?} tab {q:?}"
                );
            }
            let (open, t) = queues[4];
            assert_eq!(*t, Target::Queue(sel), "open list opens the selected queue");
            assert!(open.w > queues[0].0.w / 2 && open.h >= 48);
            let (x, y) = center(*open);
            assert_eq!(hit_test(&fr, x, y), Some(Target::Queue(sel)));
        }
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), 4, "{o:?} each selection draws differently");
    }
}

#[test]
fn queue_rows_follow_the_selected_tab() {
    let f = Fonts::embedded();
    let rows = |fr: &Frame| -> Vec<String> {
        fr.targets
            .iter()
            .filter_map(|(_, t)| match t {
                Target::ReadingRow(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    };
    // entries(40): i % 5 in {0,1} today, 2 works, 3 untagged (backlog), 4 backlog.
    let today = rows(&dashboard(&f, &tab_input(QueueId::Today), P));
    assert!(
        !today.is_empty()
            && today[0] == "item-0"
            && today.iter().all(|id| {
                let n: usize = id.trim_start_matches("item-").parse().unwrap();
                n % 5 <= 1
            })
    );
    let works = rows(&dashboard(&f, &tab_input(QueueId::Works), P));
    assert!(
        !works.is_empty()
            && works
                .iter()
                .all(|id| id.trim_start_matches("item-").parse::<usize>().unwrap() % 5 == 2)
    );
    let backlog = rows(&dashboard(&f, &tab_input(QueueId::Backlog), L));
    assert!(backlog
        .iter()
        .all(|id| id.trim_start_matches("item-").parse::<usize>().unwrap() % 5 >= 3));
    // Bookshelf rows carry no target yet.
    let shelf = dashboard(&f, &tab_input(QueueId::Bookshelf), P);
    assert!(rows(&shelf).is_empty());
    // A reading row hit-tests to its own id.
    let fr = dashboard(&f, &tab_input(QueueId::Today), P);
    let (r, t) = fr
        .targets
        .iter()
        .find(|(_, t)| matches!(t, Target::ReadingRow(_)))
        .unwrap();
    let (x, y) = center(*r);
    assert_eq!(hit_test(&fr, x, y).as_ref(), Some(t));
}

#[test]
fn empty_queue_and_missing_astro_render() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = dashboard(&f, &common::empty_queue_input(), o);
        assert!(!fr
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::ReadingRow(_))));
        assert_eq!(
            fr.targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::Queue(_)))
                .count(),
            5,
            "tabs and open list stay"
        );
        let fresh = hash(&dashboard(&f, &common::dashboard_input(Some(30)), o));
        let missing = hash(&dashboard(&f, &common::astro_missing_input(), o));
        let partial = hash(&dashboard(&f, &common::astro_partial_input(), o));
        assert!(fresh != missing && fresh != partial && missing != partial);
        // the clock rect and the rest of the frame outside sun & moon are unchanged by missing astro
        let a = dashboard(&f, &common::dashboard_input(Some(30)), o);
        let b = dashboard(&f, &common::astro_missing_input(), o);
        assert_eq!(a.dynamic, b.dynamic);
    }
}

#[test]
fn sun_marker_follows_the_clock() {
    let f = Fonts::embedded();
    let at = |clock: &str| {
        hash(&dashboard(
            &f,
            &common::moon_input(common::astro(), clock),
            P,
        ))
    };
    // before sunrise, in daylight and after sunset all draw differently; the two night frames share
    // the (marker-free) arc but not the clock text.
    let (night, day, late) = (at("05:30"), at("14:05"), at("23:10"));
    assert!(night != day && day != late && night != late);
}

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
    let all = reading_index(&f, &feed, None, 0, P, &none(), None, &Default::default());
    // `None` is today's list: every entry, in index order.
    assert_eq!(rows_of(&all).first().map(String::as_str), Some("item-0"));
    let today = reading_index(
        &f,
        &feed,
        Some(QueueId::Today),
        0,
        P,
        &none(),
        None,
        &Default::default(),
    );
    // i % 5 in {0, 1} are today's entries
    assert_eq!(&rows_of(&today)[..3], ["item-0", "item-1", "item-5"]);
    let works = reading_index(
        &f,
        &feed,
        Some(QueueId::Works),
        0,
        P,
        &none(),
        None,
        &Default::default(),
    );
    assert_eq!(&rows_of(&works)[..2], ["item-2", "item-7"]);
    // read items drop out of the list
    let read = reading_index(
        &f,
        &feed,
        Some(QueueId::Today),
        0,
        P,
        &ids(&["item-0"]),
        None,
        &Default::default(),
    );
    assert_eq!(rows_of(&read)[0], "item-1");
    // the Bookshelf has no index entries
    let shelf = reading_index(
        &f,
        &feed,
        Some(QueueId::Bookshelf),
        0,
        P,
        &none(),
        None,
        &Default::default(),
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
        let fr = bookshelf_index(&f, &books, 0, o, None);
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
        assert_eq!(hit_test(&fr, 100, 80), Some(Target::Back));
    }
    // empty: no row targets, and the note is drawn
    let empty = bookshelf_index(&f, &[], 0, P, None);
    assert!(!empty
        .targets
        .iter()
        .any(|(_, t)| matches!(t, Target::Book(_))));
    assert_ne!(
        hash(&empty),
        hash(&bookshelf_index(&f, &[], 0, P, Some("sqlite3 failed")))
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
            &ItemNav::default(),
        );
        assert!(!dflt
            .targets
            .iter()
            .any(|(_, t)| matches!(t, Target::PrevItem | Target::NextItem)));
        assert!(dflt.targets.iter().any(|(_, t)| *t == Target::Settings));
    }
}

/// The control bar draws only in the chrome bands: with Medium text, frames that differ only in
/// `ItemNav` (disabled vs enabled ends, with and without the position) have identical pixels
/// across the body band `BODY_TOP..h - BODY_FOOT`, and the bar does change the bottom band.
#[test]
fn reader_bar_leaves_the_body_untouched() {
    let f = Fonts::embedded();
    let item = common::item("Three page item", 30);
    for o in [P, L] {
        let off = ItemNav::default();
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
        .chain((0..2).map(Target::SetOrientation))
        .chain((0..3).map(Target::SetReaderSize))
        .chain((0..2).map(Target::SetDensity))
        .chain((0..3).map(Target::SetBurnStyle))
        .chain((0..3).map(Target::SetRefresh))
        .chain([Target::SetSuspend(false), Target::SetSuspend(true)])
        .chain((0..2).map(Target::SetUsbMode))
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
        // one target per segment plus Back, and no two overlap
        assert_eq!(fr.targets.len(), expect.len() + 1);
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
