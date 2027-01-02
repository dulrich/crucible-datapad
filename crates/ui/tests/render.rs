mod common;

use common::{
    band_hashes, busy_input, center, fixtures, golden_fixtures, hash, ids, idx_feed, reading_item,
    tab_input, L, P,
};
use std::collections::BTreeMap;
use ui::{
    away, busy_rects, dashboard, hit_test, reading_index, BarNav, CardId, Feed, Fonts, Frame,
    IndexMarks, ItemLayout, QueueId, Target, UsbControl, HEIGHT, TOP_STRIP_H, WIDTH,
};

/// One golden line: `name strip=<hash> body=<hash>`, or `name body=<hash>` for a frame without a
/// top strip.
fn golden_line(name: &str, strip: bool, fr: &Frame) -> String {
    let (s, b) = band_hashes(fr);
    if strip {
        format!("{name} strip={s:016x} body={b:016x}")
    } else {
        // No strip band: one hash over the whole frame.
        format!("{name} body={:016x}", hash(fr))
    }
}

/// Parse one golden line into `(name, strip hash text, body hash text)`; `None` when malformed.
fn parse_golden(line: &str) -> Option<(&str, Option<&str>, &str)> {
    fn hex16(v: &str) -> Option<&str> {
        (v.len() == 16 && v.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))).then_some(v)
    }
    let mut it = line.split(' ');
    let name = it.next().filter(|n| !n.is_empty())?;
    let first = it.next()?;
    match (first.strip_prefix("strip="), it.next(), it.next()) {
        (Some(s), Some(b), None) => Some((name, Some(hex16(s)?), hex16(b.strip_prefix("body=")?)?)),
        (None, None, None) => Some((name, None, hex16(first.strip_prefix("body=")?)?)),
        _ => None,
    }
}

#[test]
fn goldens() {
    let f = Fonts::embedded();
    let path = format!("{}/tests/goldens.txt", env!("CARGO_MANIFEST_DIR"));
    let mut got: BTreeMap<&str, (bool, String)> = BTreeMap::new();
    for (n, strip, fr) in golden_fixtures(&f) {
        // No ink in the outer margins (text overflow guard).
        let sf = &fr.surface;
        let (w, h) = fr.size();
        // Full-bleed gallery images legitimately ink the margins.
        let h = if n.starts_with("away-gallery") { 0 } else { h };
        // The top strip (TOP_STRIP_H px) sits 16 px from the edges, inside the margin band.
        for y in (TOP_STRIP_H as u32).min(h)..h {
            for x in (0..32).chain(w - 32..w) {
                assert_eq!(sf.pixel(x, y), Some(255), "{n}: ink in margin at ({x},{y})");
            }
        }
        got.insert(n, (strip, golden_line(n, strip, &fr)));
    }
    if std::env::var_os("UPDATE_GOLDENS").is_some() {
        let body: String = got.values().map(|(_, l)| format!("{l}\n")).collect();
        std::fs::write(&path, body).unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path)
        .expect("goldens.txt (run UPDATE_GOLDENS=1 cargo test -p ui)");
    let mut want: BTreeMap<&str, (Option<&str>, &str)> = BTreeMap::new();
    for l in text.lines() {
        let (n, s, b) = parse_golden(l).unwrap_or_else(|| panic!("malformed golden line {l:?}"));
        want.insert(n, (s, b));
    }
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
    for (n, (strip, line)) in &got {
        let (_, gs, gb) = parse_golden(line).unwrap();
        let (ws, wb) = want[n];
        assert_eq!(
            ws.is_some(),
            *strip,
            "golden shape for {n}: the fixture {} a top strip but the golden line {}",
            if *strip { "has" } else { "has no" },
            if ws.is_some() { "has one" } else { "has none" }
        );
        assert_eq!(ws, gs, "golden mismatch for {n}: strip");
        assert_eq!(wb, gb, "golden mismatch for {n}: body");
    }
}

#[test]
fn strip_marked_fixtures_draw_the_strip_rule() {
    let f = Fonts::embedded();
    for (n, strip, fr) in golden_fixtures(&f) {
        let (w, _) = fr.size();
        let rule = TOP_STRIP_H as u32 - 3..TOP_STRIP_H as u32;
        let ruled = rule
            .clone()
            .all(|y| (32..w - 32).all(|x| fr.surface.pixel(x, y) == Some(0)));
        assert_eq!(ruled, strip, "{n}: strip flag vs the 3 px rule");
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

#[test]
fn dashboard_hit_testing() {
    let f = Fonts::embedded();
    let fr = dashboard(&f, &common::dashboard_input(Some(30)), P);
    assert_eq!((fr.surface.width(), fr.surface.height()), (WIDTH, HEIGHT));
    // A tap in the top-left exit zone reaches the clock card; only the hold exits.
    assert_eq!(hit_test(&fr, 0, 0), Some(Target::Card(CardId::Clock)));
    assert_eq!(hit_test(&fr, 159, 105), Some(Target::Card(CardId::Clock)));
    assert_eq!(hit_test(&fr, 1071, 0), None);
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
    // The dynamic rects (clock and date line, status line) sit in the top strip, left of the cluster.
    assert!(!fr.dynamic.is_empty());
    for d in &fr.dynamic {
        assert!(
            d.x + d.w as i32 <= 616 && d.y + d.h as i32 <= TOP_STRIP_H,
            "{d:?}"
        );
    }
}

#[test]
fn reading_index_hit_testing() {
    let f = Fonts::embedded();
    let fr = reading_index(&f, &idx_feed(12), None, 0, P, &IndexMarks::default(), 0);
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
    assert_eq!(hit_test(&fr, 50, 50), Some(Target::Home));
    assert_eq!(hit_test(&fr, 1000, 50), Some(Target::Settings));
    // Page 2 lists the rest; out-of-range pages clamp.
    let fr2 = reading_index(&f, &idx_feed(12), None, 99, P, &IndexMarks::default(), 0);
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
        &IndexMarks::default(),
        0,
    )
    .pages;
    assert_eq!(empty_pages, 1);
}

#[test]
fn reading_index_landscape_margins_turn_pages() {
    let f = Fonts::embedded();
    let fr = reading_index(&f, &idx_feed(12), None, 0, L, &IndexMarks::default(), 0);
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
    assert_eq!(hit_test(&fr, 100, 80), Some(Target::ShowControls));
    assert_ne!(hit_test(&fr, 1000, 100), Some(Target::Exit));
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
/// spill into the gap above the next section).
fn assert_sections_clear(name: &str, fr: &Frame) {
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
}

#[test]
fn sections_clear_of_overflow() {
    let f = Fonts::embedded();
    for (n, fr) in fixtures(&f) {
        if n.starts_with("dashboard") {
            assert_sections_clear(n, &fr);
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
        assert_sections_clear("long-book", &dashboard(&f, &input, o));
    }
}

#[test]
fn control_strip_hit_testing_both_orientations() {
    let f = Fonts::embedded();
    for o in [P, L] {
        let fr = dashboard(&f, &common::dashboard_input(Some(30)), o);
        assert_eq!(fr.size(), ui::size(o));
        let mut want: Vec<Target> = (0..=2).map(Target::Light).collect();
        want.push(Target::Refresh);
        want.push(Target::Rotate);
        want.push(Target::Settings);
        for t in want {
            let (r, _) = fr.targets.iter().find(|(_, x)| *x == t).unwrap();
            assert!(r.h >= 80 && r.w >= 80, "{o:?} {t:?} too small");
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
        let exit = ui::exit_rect();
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
        assert!(r.h >= 80 && r.w >= 80, "{o:?} usb too small");
        assert!(!r.intersects(&exit), "{o:?} usb in the exit zone");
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
                        // The control's rect, or the strip's date text that re-fits beside it.
                        assert!(
                            r.contains(x as i32, y as i32) || (y < 60 && (x as i32) < r.x),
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
fn landscape_exit_is_logical_top_left() {
    let f = Fonts::embedded();
    let fr = dashboard(&f, &common::dashboard_input(Some(30)), L);
    assert_eq!(hit_test(&fr, 0, 0), Some(Target::Card(CardId::Clock)));
    assert_eq!(hit_test(&fr, 159, 105), Some(Target::Card(CardId::Clock)));
    assert_ne!(hit_test(&fr, 1447, 0), Some(Target::Exit));
    let it = reading_item(&f, &common::item("x", 20), 0, L);
    assert_eq!(hit_test(&it, 100, 80), Some(Target::ShowControls));
}

#[test]
fn landscape_dashboard_cards_clear_and_hit() {
    let f = Fonts::embedded();
    for age in [Some(30), Some(7200), None] {
        let fr = dashboard(&f, &common::dashboard_input(age), L);
        assert_sections_clear("landscape", &fr);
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
    let ix = reading_index(&f, &idx_feed(12), None, 0, L, &IndexMarks::default(), 0);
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
                let ctl = ui::ReaderControls {
                    light: 0,
                    title: "Three page item",
                    source: ui::Source::Note {
                        queue: None,
                        publication: None,
                        date: None,
                        marked,
                    },
                };
                let fr = ItemLayout::new(&f, &item, o, 1, &|_| None).page_frame(
                    &f,
                    page,
                    &BarNav::default(),
                    Some(&ctl),
                    &|_| None,
                );
                let (r, _) = fr
                    .targets
                    .iter()
                    .find(|(_, t)| *t == Target::MarkRead)
                    .unwrap_or_else(|| panic!("{o:?} p{page}: mark-read target"));
                assert!(r.w >= 80 && r.h >= 80, "{o:?} mark-read touch size");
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
    let full = reading_index(&f, &idx_feed(8), None, 0, P, &IndexMarks::default(), 0).pages;
    assert_eq!(full, 2);
    let fr = reading_index(
        &f,
        &idx_feed(8),
        None,
        0,
        P,
        &IndexMarks {
            read: ids(&["item-3"]),
            ..Default::default()
        },
        0,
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
        &IndexMarks {
            read: ids(&["nope"]),
            ..Default::default()
        },
        0,
    )
    .pages;
    assert_eq!(same, 2);
}

#[test]
fn pending_row_is_drawn_busy_only_for_that_row() {
    let f = Fonts::embedded();
    let plain = reading_index(&f, &idx_feed(12), None, 0, P, &IndexMarks::default(), 0);
    let pend = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &IndexMarks {
            pending: Some("item-1".to_string()),
            ..Default::default()
        },
        0,
    );
    let unknown = reading_index(
        &f,
        &idx_feed(12),
        None,
        0,
        P,
        &IndexMarks {
            pending: Some("nope".to_string()),
            ..Default::default()
        },
        0,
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
    let fr = reading_index(&f, &feed, None, 0, P, &IndexMarks::default(), 0);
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
    let fr2 = reading_index(&f, &feed, None, 1, P, &IndexMarks::default(), 0);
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
        assert!(r.h >= 80 && r.w >= 80, "{o:?} settings too small");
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

/// The date is drawn only by whole-frame redraws: none of its pixels lies in a `dynamic` rect
/// (the minute tick redraws those with the fast clock waveform, which garbles small grey text).
#[test]
fn date_pixels_lie_outside_every_dynamic_rect() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for usb in [UsbControl::Hidden, UsbControl::Button] {
            for date in ["Tuesday 17 November", "Wednesday 30 September"] {
                let mut with = common::usb_input(usb);
                with.date = date.into();
                let mut without = with.clone();
                without.date = String::new();
                let (a, b) = (dashboard(&f, &with, o), dashboard(&f, &without, o));
                let (w, h) = a.size();
                let mut date_px = 0;
                for y in 0..h {
                    for x in 0..w {
                        if a.surface.pixel(x, y) != b.surface.pixel(x, y) {
                            date_px += 1;
                            let (xi, yi) = (x as i32, y as i32);
                            assert!(
                                !a.dynamic.iter().any(|d| d.contains(xi, yi)),
                                "{o:?} {usb:?} {date}: date pixel ({x},{y}) in a dynamic rect"
                            );
                        }
                    }
                }
                assert!(date_px > 0, "{o:?} {usb:?} {date}: the date draws");
            }
        }
    }
}

/// No row or separator pixel lies within 6 px of the footer's "open list" button, on every tab in
/// both orientations (the ring around the button, outside it, stays white).
#[test]
fn queue_rows_clear_of_the_footer_button() {
    let f = Fonts::embedded();
    for o in [P, L] {
        for sel in QueueId::ALL {
            let fr = dashboard(&f, &tab_input(sel), o);
            let open = fr
                .targets
                .iter()
                .filter(|(_, t)| *t == Target::Queue(sel))
                .map(|(r, _)| *r)
                .find(|r| r.h == 52)
                .unwrap();
            let (x0, y0) = (open.x - 6, open.y - 6);
            let (x1, y1) = (open.x + open.w as i32 + 6, open.y + open.h as i32 + 6);
            for y in y0..y1 {
                for x in x0..x1 {
                    let inside = x >= open.x
                        && x < open.x + open.w as i32
                        && y >= open.y
                        && y < open.y + open.h as i32;
                    if !inside {
                        assert_eq!(
                            fr.surface.pixel(x as u32, y as u32),
                            Some(255),
                            "{o:?} {sel:?}: ink near the footer button at ({x},{y})"
                        );
                    }
                }
            }
        }
    }
}

/// The touch targets of the Shelf, the online lists and the search keyboard below the strip. Page
/// zones and full-width rows are not buttons.
#[test]
fn bookshelf_and_search_buttons_are_large_enough_and_apart() {
    let f = Fonts::embedded();
    let names = ["shelf", "browse-", "search-"];
    let (mut frames, mut letters) = (0, 0);
    for (n, _, fr) in golden_fixtures(&f) {
        if !names.iter().any(|p| n.starts_with(p)) {
            continue;
        }
        frames += 1;
        let width = fr.size().0 as i32;
        let buttons: Vec<_> = fr
            .targets
            .iter()
            .filter(|(r, t)| {
                r.y >= TOP_STRIP_H
                    && !matches!(
                        t,
                        Target::PrevPage
                            | Target::NextPage
                            | Target::LocalBooks
                            | Target::Collection(_)
                            | Target::OpenBook(_)
                            | Target::Book(_)
                            | Target::ReadingRow(_)
                    )
            })
            .collect();
        for (i, (r, t)) in buttons.iter().enumerate() {
            assert!(r.h >= 72, "{n}: {t:?} is {} high", r.h);
            if matches!(t, Target::Letter(_)) {
                letters += 1;
                assert!(r.w >= 80 && r.h >= 80, "{n}: {t:?} is {}x{}", r.w, r.h);
            }
            assert!(
                r.x >= 32 && r.x + r.w as i32 <= width - 32,
                "{n}: {t:?} in the side margin: x={} w={}",
                r.x,
                r.w
            );
            for (o, u) in &buttons[i + 1..] {
                let apart = r.x + r.w as i32 <= o.x
                    || o.x + o.w as i32 <= r.x
                    || r.y + r.h as i32 <= o.y
                    || o.y + o.h as i32 <= r.y;
                assert!(apart, "{n}: {t:?} overlaps {u:?}");
            }
        }
    }
    assert!(frames >= 17, "{frames}");
    assert_eq!(letters, 2 * 27);
}
