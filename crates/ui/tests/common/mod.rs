//! Synthetic fixtures (no real data), shared by the tests and the preview example.
#![allow(dead_code)]

use feeds::cache::Cached;
use feeds::models::*;
use std::collections::HashSet;
use ui::{
    away, away_with, dashboard, reading_index, AwayContent, DashboardInput, DeviceStatus, Feed,
    Fonts, Frame, Gray, ItemLayout, Orientation, QuoteBox, ReadingEntry, ReadingIndex, UsbControl,
};

/// One page of an unmarked item without image buffers (every image draws its placeholder);
/// lays the item out for just this call.
pub fn reading_item(
    fonts: &Fonts,
    item: &ReadingItem,
    page: usize,
    orientation: Orientation,
) -> Frame {
    ItemLayout::new(fonts, item, orientation, &|_| None).page_frame(fonts, page, false)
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
            time: format!("2026-11-12T{:02}:00", (14 + h) % 24),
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
            day(12, 13.0, 4.0, 40.0),
            day(13, 11.0, 3.0, 10.0),
            day(14, 9.0, 1.0, 65.0),
            day(15, 8.0, 0.0, 20.0),
            day(16, 10.0, 2.0, 0.0),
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
    RateLimits {
        sources: vec![
            RateSource {
                source: "claude".into(),
                windows: vec![
                    w("primary_5h", 41.5, Some("2026-11-12T18:30:00Z")),
                    w("week_all", 63.0, Some("2026-11-15T09:00:00Z")),
                ],
            },
            RateSource {
                source: "codex".into(),
                windows: vec![w("primary_5h", 12.0, None), w("secondary_week", 88.0, None)],
            },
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

pub fn status() -> Status {
    let host = |id: &str, ok, n| Host {
        host_id: id.into(),
        ok,
        services: vec![serde_json::Value::Null; n],
    };
    Status {
        hosts: vec![host("alpha", true, 12), host("beta", false, 3)],
    }
}

/// One unhealthy container, more behind than the list carries, one tool behind.
pub fn fleet() -> FleetSummary {
    let l = |count, names: &[&str]| NameList {
        count,
        names: names.iter().map(|s| s.to_string()).collect(),
    };
    FleetSummary {
        checked_at: Some("2026-11-12T14:00:00Z".into()),
        running: 14,
        total: 15,
        unhealthy: l(1, &["conditioning"]),
        behind: l(
            7,
            &[
                "alpha-svc",
                "beta-svc",
                "gamma-svc",
                "delta-svc",
                "epsilon-svc",
            ],
        ),
        tools_behind: l(1, &["trivy"]),
        vuln_surfaces: 2,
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
                queue: None,
            })
            .collect(),
    }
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
        date: "Thursday 12 November".into(),
        device: device(),
        weather: feed(forecast(), age),
        rate_limits: feed(rate_limits(), age),
        daily: feed(daily(), age),
        status: feed(status(), age),
        fleet: feed(fleet(), age),
        reading: feed(entries(5), age),
        light: 0,
        away_mode: 0,
        busy: false,
        usb: UsbControl::Hidden,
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

pub fn busy_input() -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.busy = true;
    i
}

pub fn usb_input(usb: UsbControl) -> DashboardInput {
    let mut i = dashboard_input(Some(30));
    i.usb = usb;
    i
}

/// Every golden frame, by name: the single fixture list for the golden test and the preview.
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
            reading_index(f, &idx_feed(12), 0, P, &none(), None),
        ),
        (
            "reading-index-missing",
            reading_index(f, &Feed::Missing(None), 0, P, &none(), None),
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
            reading_index(f, &idx_feed(12), 0, L, &none(), None),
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
            ItemLayout::new(f, &item, P, &|_| None).page_frame(f, 0, true),
        ),
        (
            "reading-item-marked-landscape",
            ItemLayout::new(f, &item, L, &|_| None).page_frame(f, 0, true),
        ),
        (
            "reading-index-pending",
            reading_index(f, &idx_feed(12), 0, P, &none(), Some("item-1")),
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
            ),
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
            ItemLayout::new(f, &it, P, &look).page_frame(f, 0, false)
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
            ItemLayout::new(f, &it, P, &look).page_frame(f, 0, false)
        }),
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
