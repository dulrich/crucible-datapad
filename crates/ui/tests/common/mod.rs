//! Synthetic fixtures (no real data), shared by the tests and the preview example.
#![allow(dead_code)]

use feeds::cache::Cached;
use feeds::models::*;
use std::collections::HashSet;
use ui::{
    away, away_with, bookshelf_index, dashboard, note_page, reading_index, settings, toc_index,
    AwayContent, BookEntry, BookNav, BurnStyle, DashboardInput, DeviceStatus, Feed, Fonts, Frame,
    Gray, ItemLayout, ItemNav, Orientation, QueueId, QuoteBox, ReadingEntry, ReadingIndex,
    SettingsInput, UsbControl,
};

/// One page of an unmarked item without image buffers (every image draws its placeholder);
/// lays the item out for just this call.
pub fn reading_item(
    fonts: &Fonts,
    item: &ReadingItem,
    page: usize,
    orientation: Orientation,
) -> Frame {
    ItemLayout::new(fonts, item, orientation, 1, &|_| None).page_frame(
        fonts,
        page,
        false,
        &ItemNav::default(),
    )
}

fn cached<T>(value: T, age_secs: u64) -> Cached<T> {
    Cached {
        value,
        fetched_at: 1_000_000,
        age_secs,
    }
}

pub fn forecast() -> Forecast {
    let hours = (0..30)
        .map(|h| Hour {
            time: format!("2026-11-17T{:02}:00", (14 + h) % 24),
            temp: Some(12.0 - (h % 9) as f64),
            icon: None,
        })
        .collect();
    let day = |d: u32, hi, lo, p| Day {
        date: format!("2026-11-{d:02}"),
        hi: Some(hi),
        lo: Some(lo),
        precip_chance: Some(p),
        precip_mm: None,
        sunrise: Some(format!("2026-11-{d:02}T07:08")),
        sunset: Some(format!("2026-11-{d:02}T16:21")),
        label: None,
        icon: None,
    };
    Forecast {
        location: Some(Location {
            name: Some("Testville".into()),
        }),
        stale: false,
        fetched_at: None,
        now: Some(Now {
            temp: Some(11.6),
            label: Some("Partly cloudy".into()),
            icon: None,
        }),
        days: vec![
            day(17, 13.0, 4.0, 40.0),
            day(18, 11.0, 3.0, 10.0),
            day(19, 9.0, 1.0, 65.0),
            day(20, 8.0, 0.0, 20.0),
            day(21, 10.0, 2.0, 0.0),
        ],
        hours,
        moon: Some(Moon {
            phase: Some("waxing-gibbous".into()),
            illumination: Some(73.0),
        }),
    }
}

pub fn rate_limits() -> RateLimits {
    let w = |k: &str, p, r: Option<&str>| RateWindow {
        window_key: k.into(),
        label: None,
        used_percent: Some(p),
        resets_at: r.map(str::to_string),
    };
    let src = |s: &str, windows| RateSource {
        source: s.into(),
        windows,
    };
    RateLimits {
        sources: vec![
            src(
                "claude",
                vec![
                    // an unknown window is skipped
                    w("primary_5h", 41.5, Some("2026-11-17T18:30:00Z")),
                    w("week_all", 63.0, Some("2026-11-21T15:59:00Z")),
                    w("week_fable", 7.0, Some("2026-11-21T15:59:00Z")),
                ],
            ),
            src(
                "codex-b",
                vec![
                    w("primary_5h", 12.0, Some("2026-11-17T18:30:00Z")),
                    w("secondary_week", 88.0, None),
                ],
            ),
            src(
                "codex-a",
                vec![
                    w("primary_5h", 100.0, None),
                    w("secondary_week", 22.0, Some("2026-11-22T05:12:00Z")),
                ],
            ),
        ],
    }
}

pub fn daily() -> Daily {
    Daily {
        total_tokens: Some(12_345_678),
        cost_usd: Some(8.25),
        calls: Some(412),
    }
}

pub fn entries(n: usize) -> ReadingIndex {
    ReadingIndex {
        items: (0..n)
            .map(|i| ReadingEntry {
                id: format!("item-{i}"),
                title: format!(
                    "Synthetic reading item number {i}: a moderately long title that wraps"
                ),
                publication: if i % 3 == 2 {
                    None
                } else {
                    Some(format!("Publication {i}"))
                },
                minutes: if i % 4 == 3 { None } else { Some(3 + i as u32) },
                fetched_at: "2026-11-12T10:00:00Z".into(),
                rev: None,
                date: if i % 5 == 4 {
                    None
                } else {
                    Some(format!("2026-11-{:02}", 1 + i % 12))
                },
                queue: match i % 5 {
                    0 | 1 => Some("today".into()),
                    2 => Some("works".into()),
                    3 => None,
                    _ => Some("backlog".into()),
                },
                queues: vec![],
            })
            .collect(),
    }
}

/// Mock-pick astronomy: Tuesday 2026-11-17, first quarter, 52.6 % lit, next full moon 2026-11-24 08:54.
pub fn astro() -> Astro {
    let s = |v: &str| Some(v.to_string());
    Astro {
        days: vec![AstroDay {
            date: s("2026-11-17"),
            astronomy: Some(Astronomy {
                sunrise: s("2026-11-17T07:04"),
                sunset: s("2026-11-17T18:12"),
                solar_noon: s("12:38"),
                civil_dawn: s("06:41"),
                civil_dusk: s("18:35"),
                nautical_dawn: s("06:09"),
                nautical_dusk: s("19:07"),
                astronomical_dawn: s("05:38"),
                astronomical_dusk: s("19:38"),
                moonrise: s("13:28"),
                moonset: s("00:25"),
                moon_phase: s("first-quarter"),
                moon_illumination: Some(52.6),
                moon_age_days: Some(7.4),
            }),
        }],
        moon_events: vec![
            MoonEvent {
                phase: s("full"),
                time: s("2026-11-24T08:54"),
            },
            MoonEvent {
                phase: s("last-quarter"),
                time: s("2026-12-01T10:08"),
            },
        ],
        fetched_at: None,
    }
}

/// The same day with a waning crescent moon.
pub fn astro_waning() -> Astro {
    let mut a = astro();
    let m = a.days[0].astronomy.as_mut().unwrap();
    m.moon_phase = Some("waning-crescent".into());
    m.moon_illumination = Some(18.0);
    m.moon_age_days = Some(25.1);
    m.moonrise = Some("03:12".into());
    m.moonset = Some("14:40".into());
    a.moon_events[0].phase = Some("new".into());
    a
}

/// A few books for the Bookshelf tab (one without author or progress).
pub fn bookshelf() -> Vec<BookEntry> {
    let b = |t: &str, a: Option<&str>, p: Option<u8>| BookEntry {
        title: t.into(),
        author: a.map(str::to_string),
        path: format!("/mnt/us/documents/{t}.azw3"),
        last_access: Some(1_794_000_000),
        percent: p,
        book: None,
    };
    vec![
        b("The Dispossessed", Some("Ursula K. Le Guin"), Some(64)),
        b(
            "Godel, Escher, Bach: An Eternal Golden Braid",
            Some("Douglas Hofstadter"),
            Some(12),
        ),
        b(
            "A Pattern Language",
            Some("Christopher Alexander"),
            Some(38),
        ),
        b("Untitled scan", None, None),
    ]
}

/// A multi-page synthetic item: `paras` paragraphs plus a heading, list items and a quote.
pub fn item(title: &str, paras: usize) -> ReadingItem {
    let blk = |kind, text: &str, level| Block {
        kind,
        text: text.to_string(),
        level,
        ..Block::default()
    };
    let mut blocks = vec![blk(BlockKind::Heading, "A synthetic heading", Some(2))];
    for i in 0..paras {
        blocks.push(blk(
            BlockKind::Paragraph,
            &format!("Paragraph {i}. Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat."),
            None,
        ));
        if i == 0 {
            // a bold span that crosses a line break
            blocks.last_mut().unwrap().bold = vec![(13, 90)];
        }
        if i % 4 == 1 {
            blocks.push(blk(BlockKind::ListItem, "A list item that is long enough to need a second line when it is rendered at body size", None));
            blocks.push(blk(
                BlockKind::Quote,
                "A quoted passage, set in medium weight with a bar at its left edge.",
                None,
            ));
            blocks.push(blk(BlockKind::Other, "skipped", None));
        }
    }
    ReadingItem {
        id: "item-0".into(),
        title: title.into(),
        publication: Some("Synthetic Press".into()),
        blocks,
    }
}

pub fn device() -> DeviceStatus {
    DeviceStatus {
        battery_pct: Some(87),
        wifi: "off".into(),
        last_refresh: Some("14:02".into()),
    }
}

/// Host goldens show reset times in CST (UTC-6), so a conversion bug changes a hash.
pub const GOLDEN_UTC_OFFSET: i64 = -6 * 3600;

/// `age_secs` of 0 renders every feed fresh; a large age makes every feed stale; `None` makes all missing.
pub fn dashboard_input(age: Option<u64>) -> DashboardInput {
    fn feed<T>(v: T, age: Option<u64>) -> Feed<T> {
        match age {
            None => Feed::Missing(Some("no cache yet".into())),
            Some(a) if a >= 3600 => Feed::Stale(cached(v, a)),
            Some(a) => Feed::Fresh(cached(v, a)),
        }
    }
    DashboardInput {
        clock: "14:05".into(),
        date: "Tuesday 17 November".into(),
        device: device(),
        weather: feed(forecast(), age),
        astro: feed(astro(), age),
        rate_limits: feed(rate_limits(), age),
        daily: feed(daily(), age),
        reading: feed(entries(40), age),
        bookshelf: bookshelf(),
        progress: Default::default(),
        queue_tab: QueueId::Today,
        density: 1,
        light: 0,
        busy: false,
        usb: UsbControl::Hidden,
        utc_offset: GOLDEN_UTC_OFFSET,
        burn_style: BurnStyle::Arc,
    }
}

fn blk(kind: BlockKind, text: &str, level: Option<u8>, quoted: bool) -> Block {
    Block {
        kind,
        text: text.to_string(),
        level,
        quoted,
        ..Block::default()
    }
}

fn wrap_item(title: &str, blocks: Vec<Block>) -> ReadingItem {
    ReadingItem {
        id: "item-0".into(),
        title: title.into(),
        publication: Some("Synthetic Press".into()),
        blocks,
    }
}

/// A callout (title + quoted paragraph, list and nested list) between plain paragraphs.
pub fn callout_item() -> ReadingItem {
    let mut c = blk(BlockKind::Callout, "Heads up: a callout title", None, false);
    c.callout_type = Some("warning".into());
    wrap_item(
        "Callout fixture",
        vec![
            blk(BlockKind::Paragraph, "Before the callout, an ordinary paragraph.", None, false),
            c,
            blk(BlockKind::Paragraph, "The quoted body of the callout, long enough that it has to wrap onto a second line inside the bar.", None, true),
            blk(BlockKind::ListItem, "A quoted list item", None, true),
            blk(BlockKind::ListItem, "A nested quoted list item that is long enough to wrap onto a second line", Some(1), true),
            blk(BlockKind::Quote, "An ordinary quote after the callout.", None, false),
            blk(BlockKind::Paragraph, "After the callout, an ordinary paragraph.", None, false),
        ],
    )
}

/// List items at levels 0..=3 (a `null` level is level 0).
pub fn nested_list_item() -> ReadingItem {
    wrap_item(
        "Nested list fixture",
        vec![
            blk(BlockKind::ListItem, "Level zero (null level)", None, false),
            blk(BlockKind::ListItem, "Level zero explicit", Some(0), false),
            blk(BlockKind::ListItem, "Level one item, long enough to wrap onto a second line so the hanging indent is visible", Some(1), false),
            blk(BlockKind::ListItem, "Level two item", Some(2), false),
            blk(BlockKind::ListItem, "Level three item", Some(3), false),
            blk(BlockKind::ListItem, "Level one again", Some(1), false),
            blk(BlockKind::ListItem, "Level zero again", None, false),
        ],
    )
}

/// An item with one image block (`src`, declared `w`x`h`) between two paragraphs.
pub fn image_item(src: Option<&str>, w: u32, h: u32, alt: &str) -> ReadingItem {
    let img = Block {
        kind: BlockKind::Image,
        src: src.map(str::to_string),
        w: Some(w),
        h: Some(h),
        alt: Some(alt.to_string()),
        ..Block::default()
    };
    wrap_item(
        "Image fixture",
        vec![
            blk(
                BlockKind::Paragraph,
                "A paragraph above the image.",
                None,
                false,
            ),
            img,
            blk(
                BlockKind::Paragraph,
                "A paragraph below the image.",
                None,
                false,
            ),
        ],
    )
}

/// A tightly packed horizontal-gradient buffer in 16 gray levels (multiples of 17).
pub fn gradient(w: u32, h: u32) -> Vec<u8> {
    (0..h)
        .flat_map(|y| (0..w).map(move |x| ((((x * 15 / w.max(1)) + y / 40) % 16) * 17) as u8))
        .collect()
}

pub const P: Orientation = Orientation::Portrait;
pub const L: Orientation = Orientation::Landscape;

pub fn none() -> HashSet<String> {
    HashSet::new()
}

pub fn ids(v: &[&str]) -> HashSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

pub fn idx_feed(n: usize) -> Feed<ReadingIndex> {
    Feed::Fresh(Cached {
        value: entries(n),
        fetched_at: 0,
        age_secs: 5,
    })
}

/// The control bar state for the `n`-th of 98 queued items (1 first, 98 last).
pub fn nav(n: usize) -> ItemNav {
    ItemNav {
        prev: n > 1,
        next: n < 98,
        position: Some((n, 98)),
        progress: None,
    }
}

/// One page of `item` at a reader `preset`, with the control bar `nav`.
pub fn bar_frame(
    f: &Fonts,
    item: &ReadingItem,
    o: Orientation,
    preset: u8,
    page: usize,
    nav: ItemNav,
) -> Frame {
    ItemLayout::new(f, item, o, preset, &|_| None).page_frame(f, page, false, &nav)
}

/// Settings with a different value selected in every control.
pub fn settings_input() -> SettingsInput {
    SettingsInput {
        away_mode: 3,
        light: 1,
        orientation: 0,
        reader_size: 1,
        density: 1,
        refresh: 1,
        suspend: true,
        usb_mode: 0,
        burn_style: 1,
    }
}

/// The dashboard at Compact density (Today tab).
pub fn compact_input() -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.density = 0;
    i
}
pub fn busy_input() -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.busy = true;
    i
}

pub fn tab_input(tab: QueueId) -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.queue_tab = tab;
    i
}

/// Reading entries exist, but none is tagged for the selected tab (Works).
pub fn empty_queue_input() -> DashboardInput {
    let mut i = tab_input(QueueId::Works);
    let mut idx = entries(8);
    idx.items.retain(|e| e.queue.as_deref() != Some("works"));
    i.reading = Feed::Fresh(cached(idx, 30));
    i
}

pub fn astro_missing_input() -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.astro = Feed::Missing(Some("no cache yet".into()));
    i
}

/// Only some astronomy fields present: sunrise and moon illumination, nothing else.
pub fn astro_partial_input() -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    let a = Astro {
        days: vec![AstroDay {
            date: None,
            astronomy: Some(Astronomy {
                sunrise: Some("07:04".into()),
                moon_illumination: Some(80.0),
                ..Astronomy::default()
            }),
        }],
        ..Astro::default()
    };
    i.astro = Feed::Fresh(cached(a, 30));
    i
}

/// A fixture astro document at another clock time.
pub fn moon_input(a: Astro, clock: &str) -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.astro = Feed::Fresh(cached(a, 30));
    i.clock = clock.into();
    i
}

/// The fresh dashboard with the token burn drawn in `style`.
pub fn burn_input(style: BurnStyle) -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.burn_style = style;
    i
}

pub fn usb_input(usb: UsbControl) -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.usb = usb;
    i
}

/// Every golden frame, by name: the single fixture list for the golden test and the preview.
/// Blocks for the book fixtures: a heading, an italic span that crosses a line break, a note
/// reference, a multi-byte line and a second block.
pub fn book_blocks() -> Vec<Block> {
    let para = |text: &str| Block {
        kind: BlockKind::Paragraph,
        text: text.to_string(),
        ..Block::default()
    };
    let mut a = para("It was a bright cold day in April, and the clocks were striking thirteen, as Winston Smith slipped quickly through the glass doors of Victory Mansions.");
    a.italic = vec![(40, 110)];
    let mut b = para("The hallway smelt of boiled cabbage and old rag mats.1 At one end of it a coloured poster, too large for indoor display, had been tacked to the wall.");
    b.notes = vec![(53, 54, "n1".to_string())];
    b.italic = vec![(0, 11)];
    let c = para("Zoë wandered café after café, naïve and tired — the end.");
    vec![
        Block {
            kind: BlockKind::Heading,
            text: "Chapter One".into(),
            level: Some(1),
            ..Block::default()
        },
        a,
        b,
        c,
    ]
}

pub fn book_layout(f: &Fonts, o: Orientation) -> ItemLayout {
    ItemLayout::from_blocks(
        f,
        "Nineteen Eighty-Four",
        None,
        &book_blocks(),
        o,
        1,
        &|_| None,
    )
}

pub fn book_nav() -> BookNav {
    BookNav {
        prev_section: true,
        next_section: false,
        label: "3/12".into(),
        progress: Some(27),
    }
}

pub fn toc() -> Vec<TocEntry> {
    (0..24u32)
        .map(|i| TocEntry {
            title: if i == 5 {
                "A rather long chapter title that has to be ellipsized so that it does not overflow the measure at all".into()
            } else {
                format!("Chapter {i}")
            },
            level: (i % 3) as u8,
            anchor: Anchor {
                section: i,
                block: 0,
                char: 0,
            },
        })
        .collect()
}

pub fn note() -> Note {
    let p = |t: &str| Block {
        kind: BlockKind::Paragraph,
        text: t.to_string(),
        ..Block::default()
    };
    Note {
        id: "n1".into(),
        blocks: vec![
            p("1. Winston's flat was on the seventh floor; the lift seldom worked, and the electric current was cut off during daylight hours."),
            p("See also the discussion of Newspeak in the appendix."),
        ],
    }
}

pub fn converted_shelf() -> Vec<BookEntry> {
    let mut v = bookshelf();
    v[0].book = Some("b-7f3a".into());
    v[2].book = Some("b-91cc".into());
    v
}

pub fn progress_map() -> std::collections::HashMap<String, u8> {
    [("item-0", 12u8), ("item-1", 100), ("item-5", 3)]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

pub fn fixtures(f: &Fonts) -> Vec<(&'static str, Frame)> {
    let long = item(
        "An extraordinarily long title that must wrap across several lines without ever overflowing the page width or colliding with anything else Supercalifragilisticexpialidocious",
        30,
    );
    let mut long_input = dashboard_input(Some(30));
    long_input.reading = Feed::Fresh(Cached {
        value: ReadingIndex {
            items: vec![ReadingEntry {
                title: "An extraordinarily long reading title that must wrap and be ellipsized in the small card without overflow at all".into(),
                ..entries(1).items.remove(0)
            }],
        },
        fetched_at: 0,
        age_secs: 5,
    });
    long_input.date =
        "Wednesday 30 September with a deliberately overlong date string for the header".into();
    let item = item("Three page item", 30);
    let pages = reading_item(f, &item, 0, P).pages;
    assert!(pages >= 3, "fixture must span 3+ pages, got {pages}");
    vec![
        (
            "dashboard-fresh",
            dashboard(f, &dashboard_input(Some(30)), P),
        ),
        (
            "dashboard-stale",
            dashboard(f, &dashboard_input(Some(7200)), P),
        ),
        ("dashboard-missing", dashboard(f, &dashboard_input(None), P)),
        ("dashboard-long-title", dashboard(f, &long_input, P)),
        ("reading-item-long-title", reading_item(f, &long, 0, P)),
        ("reading-item-p1", reading_item(f, &item, 0, P)),
        ("reading-item-last", reading_item(f, &item, pages - 1, P)),
        (
            "reading-index",
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        (
            "reading-index-missing",
            reading_index(
                f,
                &Feed::Missing(None),
                None,
                0,
                P,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        (
            "dashboard-fresh-landscape",
            dashboard(f, &dashboard_input(Some(30)), L),
        ),
        (
            "dashboard-missing-landscape",
            dashboard(f, &dashboard_input(None), L),
        ),
        (
            "reading-index-landscape",
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                L,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        ("reading-item-p1-landscape", reading_item(f, &item, 0, L)),
        ("dashboard-busy", dashboard(f, &busy_input(), P)),
        ("dashboard-busy-landscape", dashboard(f, &busy_input(), L)),
        (
            "dashboard-usb-hint",
            dashboard(f, &usb_input(UsbControl::ReplugHint), P),
        ),
        (
            "dashboard-usb-hint-landscape",
            dashboard(f, &usb_input(UsbControl::ReplugHint), L),
        ),
        (
            "dashboard-usb-button",
            dashboard(f, &usb_input(UsbControl::Button), P),
        ),
        (
            "dashboard-usb-button-landscape",
            dashboard(f, &usb_input(UsbControl::Button), L),
        ),
        (
            "reading-item-marked",
            ItemLayout::new(f, &item, P, 1, &|_| None).page_frame(f, 0, true, &ItemNav::default()),
        ),
        (
            "reading-item-marked-landscape",
            ItemLayout::new(f, &item, L, 1, &|_| None).page_frame(f, 0, true, &ItemNav::default()),
        ),
        (
            "reading-index-pending",
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &none(),
                Some("item-1"),
                &Default::default(),
            ),
        ),
        (
            "reading-index-read-filtered",
            reading_index(
                f,
                &idx_feed(12),
                None,
                0,
                P,
                &ids(&["item-0", "item-2", "item-5"]),
                None,
                &Default::default(),
            ),
        ),
        (
            "dashboard-tab-works",
            dashboard(f, &tab_input(QueueId::Works), P),
        ),
        (
            "dashboard-tab-backlog-landscape",
            dashboard(f, &tab_input(QueueId::Backlog), L),
        ),
        (
            "dashboard-bookshelf",
            dashboard(f, &tab_input(QueueId::Bookshelf), P),
        ),
        (
            "dashboard-bookshelf-landscape",
            dashboard(f, &tab_input(QueueId::Bookshelf), L),
        ),
        (
            "dashboard-queue-empty",
            dashboard(f, &empty_queue_input(), P),
        ),
        (
            "dashboard-queue-empty-landscape",
            dashboard(f, &empty_queue_input(), L),
        ),
        (
            "dashboard-astro-missing",
            dashboard(f, &astro_missing_input(), P),
        ),
        (
            "dashboard-astro-missing-landscape",
            dashboard(f, &astro_missing_input(), L),
        ),
        (
            "dashboard-moon-waning",
            dashboard(f, &moon_input(astro_waning(), "20:40"), P),
        ),
        (
            "dashboard-moon-waning-landscape",
            dashboard(f, &moon_input(astro_waning(), "20:40"), L),
        ),
        (
            "dashboard-before-sunrise",
            dashboard(f, &moon_input(astro(), "05:30"), P),
        ),
        (
            "dashboard-astro-partial",
            dashboard(f, &astro_partial_input(), P),
        ),
        ("away-portrait", away(f, P, "14:05")),
        ("away-landscape", away(f, L, "14:05")),
        (
            "away-gallery",
            away_with(f, P, "14:05", &away_content(P, false)),
        ),
        (
            "away-quote",
            away_with(f, P, "14:05", &away_content(P, true).no_image()),
        ),
        (
            "away-gallery-quote",
            away_with(f, P, "14:05", &away_content(P, true)),
        ),
        (
            "away-gallery-quote-landscape",
            away_with(f, L, "14:05", &away_content(L, true)),
        ),
        (
            "away-gallery-quote-top",
            away_with(f, P, "14:05", &in_region(P, TOP_BAND)),
        ),
        (
            "away-gallery-quote-bottom",
            away_with(f, P, "14:05", &in_region(P, BOTTOM_BAND)),
        ),
        (
            "away-gallery-quote-top-landscape",
            away_with(f, L, "14:05", &in_region(L, TOP_BAND)),
        ),
        (
            "away-gallery-quote-bottom-landscape",
            away_with(f, L, "14:05", &in_region(L, BOTTOM_BAND)),
        ),
        (
            "away-gallery-quote-column",
            away_with(f, P, "14:05", &in_region(P, COLUMN)),
        ),
        (
            "away-gallery-quote-column-landscape",
            away_with(f, L, "14:05", &in_region(L, COLUMN)),
        ),
        (
            "reading-item-callout",
            reading_item(f, &callout_item(), 0, P),
        ),
        (
            "reading-item-nested-list",
            reading_item(f, &nested_list_item(), 0, P),
        ),
        ("reading-item-image", {
            let buf = gradient(600, 300);
            let it = image_item(Some("item-0/img/0.pgm"), 600, 300, "gradient");
            let look = |_: &str| {
                Some(Gray {
                    w: 600,
                    h: 300,
                    data: &buf[..],
                })
            };
            ItemLayout::new(f, &it, P, 1, &look).page_frame(f, 0, false, &ItemNav::default())
        }),
        ("reading-item-image-placeholder", {
            let buf = gradient(100, 50);
            let mut it = image_item(None, 600, 300, "A missing picture");
            it.blocks.insert(
                2,
                Block {
                    kind: BlockKind::Image,
                    src: Some("item-0/img/1.pgm".into()),
                    w: Some(600),
                    h: Some(300),
                    alt: Some("wrong-size buffer".into()),
                    ..Default::default()
                },
            );
            let look = |_: &str| {
                Some(Gray {
                    w: 100,
                    h: 50,
                    data: &buf[..],
                })
            };
            ItemLayout::new(f, &it, P, 1, &look).page_frame(f, 0, false, &ItemNav::default())
        }),
        (
            "reading-index-today",
            reading_index(
                f,
                &idx_feed(40),
                Some(QueueId::Today),
                0,
                P,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        (
            "reading-index-works",
            reading_index(
                f,
                &idx_feed(40),
                Some(QueueId::Works),
                0,
                P,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        (
            "reading-index-today-landscape",
            reading_index(
                f,
                &idx_feed(40),
                Some(QueueId::Today),
                0,
                L,
                &none(),
                None,
                &Default::default(),
            ),
        ),
        (
            "bookshelf-index",
            bookshelf_index(f, &bookshelf(), 0, P, None),
        ),
        (
            "bookshelf-index-landscape",
            bookshelf_index(f, &bookshelf(), 0, L, None),
        ),
        ("bookshelf-index-empty", bookshelf_index(f, &[], 0, P, None)),
        (
            "reading-item-italic",
            ItemLayout::from_blocks(f, "Italics", None, &book_blocks(), P, 1, &|_| None)
                .page_frame(f, 0, false, &ItemNav::default()),
        ),
        (
            "reading-item-progress",
            ItemLayout::new(f, &item, P, 1, &|_| None).page_frame(
                f,
                0,
                false,
                &ItemNav {
                    progress: Some(42),
                    ..nav(7)
                },
            ),
        ),
        (
            "book-page-noteref",
            book_layout(f, P).book_frame(f, 0, &book_nav()),
        ),
        (
            "book-page-landscape",
            book_layout(f, L).book_frame(f, 0, &BookNav::default()),
        ),
        ("toc-index", toc_index(f, &toc(), 0, P)),
        ("toc-index-page2", toc_index(f, &toc(), 1, P)),
        ("toc-index-empty", toc_index(f, &[], 0, P)),
        ("note-page", note_page(f, &note(), 0, P, 1, &|_| None)),
        (
            "bookshelf-index-converted",
            bookshelf_index(f, &converted_shelf(), 0, P, None),
        ),
        (
            "reading-index-progress",
            reading_index(f, &idx_feed(12), None, 0, P, &none(), None, &progress_map()),
        ),
        ("dashboard-bookshelf-converted", {
            let mut i = tab_input(QueueId::Bookshelf);
            i.bookshelf = converted_shelf();
            dashboard(f, &i, P)
        }),
        ("dashboard-queue-progress", {
            let mut i = dashboard_input(Some(30));
            i.progress = progress_map();
            dashboard(f, &i, P)
        }),
        (
            "reading-item-bar-first",
            bar_frame(f, &item, P, 1, 0, nav(1)),
        ),
        (
            "reading-item-bar-middle",
            bar_frame(f, &item, P, 1, 1, nav(50)),
        ),
        (
            "reading-item-bar-last",
            bar_frame(f, &item, P, 1, 1, nav(98)),
        ),
        (
            "reading-item-bar-landscape",
            bar_frame(f, &item, L, 1, 1, nav(50)),
        ),
        ("reading-item-small", bar_frame(f, &item, P, 0, 1, nav(50))),
        ("reading-item-large", bar_frame(f, &item, P, 2, 1, nav(50))),
        (
            "reading-item-small-landscape",
            bar_frame(f, &item, L, 0, 1, nav(50)),
        ),
        (
            "reading-item-large-landscape",
            bar_frame(f, &item, L, 2, 1, nav(50)),
        ),
        (
            "dashboard-burn-arc",
            dashboard(f, &burn_input(BurnStyle::Arc), P),
        ),
        (
            "dashboard-burn-arc-landscape",
            dashboard(f, &burn_input(BurnStyle::Arc), L),
        ),
        (
            "dashboard-burn-ring",
            dashboard(f, &burn_input(BurnStyle::Ring), P),
        ),
        (
            "dashboard-burn-ring-landscape",
            dashboard(f, &burn_input(BurnStyle::Ring), L),
        ),
        (
            "dashboard-burn-bars",
            dashboard(f, &burn_input(BurnStyle::Bars), P),
        ),
        (
            "dashboard-burn-bars-landscape",
            dashboard(f, &burn_input(BurnStyle::Bars), L),
        ),
        ("settings", settings(f, &settings_input(), P)),
        ("settings-landscape", settings(f, &settings_input(), L)),
        ("dashboard-compact", dashboard(f, &compact_input(), P)),
        (
            "dashboard-compact-landscape",
            dashboard(f, &compact_input(), L),
        ),
    ]
}

/// A synthetic gradient P5 of the panel size for `o`, as the exporter would serve it.
pub fn away_image(o: Orientation) -> Vec<u8> {
    let (w, h) = ui::size(o);
    let mut b = format!("P5\n{w} {h}\n255\n").into_bytes();
    b.extend(gradient(w, h));
    b
}

/// Away fixture: the gradient image plus (optionally) a fixed quote with a long source line.
pub fn away_content(o: Orientation, quote: bool) -> AwayContent {
    AwayContent {
        image: Some(away_image(o)),
        quote: quote.then(|| Quote {
            text: "The impediment to action advances action. What stands in the way becomes the way."
                .into(),
            who: "Marcus Aurelius".into(),
            source: Some(
                "Meditations, book five, as retold in an editorial note that runs on far past one line of the panel"
                    .into(),
            ),
        }),
        ..AwayContent::default()
    }
}

/// The v1 migration bands (`TOP_BAND` / `BOTTOM_BAND` in `crates/feed/src/manifest.rs`) and a
/// right-hand column, as quote regions.
pub const TOP_BAND: Region = Region {
    x0: 0,
    y0: 0,
    x1: 1000,
    y1: 250,
    weight: 1,
};
pub const BOTTOM_BAND: Region = Region {
    x0: 0,
    y0: 750,
    x1: 1000,
    y1: 1000,
    weight: 1,
};
pub const COLUMN: Region = Region {
    x0: 500,
    y0: 200,
    x1: 1000,
    y1: 800,
    weight: 1,
};

pub fn in_region(o: Orientation, r: Region) -> AwayContent {
    AwayContent {
        quote_box: QuoteBox::Region(r),
        ..away_content(o, true)
    }
}

pub trait NoImage {
    fn no_image(self) -> Self;
}

impl NoImage for AwayContent {
    fn no_image(mut self) -> Self {
        self.image = None;
        self
    }
}
