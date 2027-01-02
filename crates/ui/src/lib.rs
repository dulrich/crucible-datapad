//! ui: host-previewable rendering for the datapad: text, cards dashboard, reading index and reader.
//! Everything here is a pure function from models to a [`Frame`] (surface + dynamic rects + hit targets).

mod away;
mod canvas;
mod controls;
mod dashboard;
mod gauge;
mod icons;
mod reader;
mod search;
mod settings;
mod strip;
mod text;

use feeds::cache::Cached;
pub use screen::Orientation;
use screen::{Rect, Surface};

pub use away::{
    away, away_with, quote_fits, quote_fits_in, quote_line_cap, AwayContent, QuoteBox, QuoteSize,
    CHIP_BAND, CHIP_FOOTPRINT, QUOTE_BOX_PAD, QUOTE_EDGE_PAD,
};
pub use dashboard::{
    busy_rects, dashboard, queue_count, queue_entries, DashboardInput, DeviceStatus, UsbControl,
};
pub use feeds::models::{
    Astro, AstroDay, Astronomy, Daily, FleetSummary, Forecast, MoonEvent, NameList, RateLimits,
    ReadingEntry, ReadingIndex, ReadingItem,
};
pub use gauge::BurnStyle;
pub use reader::{
    bookshelf_index, bookshelf_index_page_of, browse, browse_rows, collection_label, note_page,
    parse_pgm, reading_index, reading_index_clamp_page, reading_index_page_of, shelf_index,
    toc_index, BarNav, BrowseBody, BrowseInput, BrowseRow, Gray, IndexMarks, ItemLayout,
    ReaderControls, Source,
};
pub use search::{search_match, search_rects, search_row_queue, search_view, SearchHit, SearchRow};
pub use settings::{
    settings, AwayChoice, LightPreset, SettingsInput, SettingsTab, QUOTE_SET_SLOTS,
};
pub use strip::TOP_STRIP_H;
pub use text::{Fonts, UnsupportedGlyphs, Weight};

/// Reader text size presets, in `Setting::ReaderSize` order (default `1`, Medium).
pub const READER_SIZES: [&str; 3] = ["Small", "Medium", "Large"];
/// Dashboard list density presets, in `Setting::Density` order (default `1`, Comfortable).
pub const DENSITIES: [&str; 2] = ["Compact", "Comfortable"];
/// "After prev / next" choices, in `Setting::AfterNav` order (default `0`, stay shown).
pub const AFTER_NAV: [&str; 2] = ["Stay shown", "Hide"];
/// Refresh interval choices in minutes, in `Setting::Refresh` order.
pub const REFRESH_CHOICES_MIN: [u32; 3] = [15, 30, 60];

/// Auto-away timeout choices in minutes (`0` = off), in `Setting::AutoAway` order.
pub const AUTO_AWAY_CHOICES_MIN: [u8; 4] = [0, 5, 10, 15];

pub const WIDTH: u32 = 1072;
pub const HEIGHT: u32 = 1448;
/// Side of the fixed top-left exit zone (the recogniser in the device crate owns the long-press timing).
pub const EXIT_SIZE: u32 = 160;

/// Logical (width, height) for an orientation: portrait 1072x1448, landscape 1448x1072.
pub fn size(o: Orientation) -> (u32, u32) {
    o.logical_size(WIDTH, HEIGHT)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardId {
    Clock,
    Weather,
    TokenBurn,
}

/// The dashboard's reading queues (the exporter's `today` / `works` / `backlog`) and the
/// device-local Bookshelf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueId {
    Today,
    Works,
    Backlog,
    Bookshelf,
}

impl QueueId {
    /// Tab order.
    pub const ALL: [QueueId; 4] = [
        QueueId::Today,
        QueueId::Works,
        QueueId::Backlog,
        QueueId::Bookshelf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            QueueId::Today => "Today",
            QueueId::Works => "Works",
            QueueId::Backlog => "Backlog",
            QueueId::Bookshelf => "Bookshelf",
        }
    }
}

impl From<feeds::models::Queue> for QueueId {
    fn from(q: feeds::models::Queue) -> QueueId {
        match q {
            feeds::models::Queue::Today => QueueId::Today,
            feeds::models::Queue::Works => QueueId::Works,
            feeds::models::Queue::Backlog => QueueId::Backlog,
        }
    }
}

/// One Bookshelf row (a book the stock reader can open); the device fills these in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookEntry {
    pub title: String,
    pub author: Option<String>,
    /// Absolute path on the device.
    pub path: String,
    /// `p_lastAccess` (epoch seconds), if known.
    pub last_access: Option<i64>,
    /// Percent finished, 0..=100, if known.
    pub percent: Option<u8>,
    /// The exporter's converted-book id when this book is in the books library; a tap then opens
    /// it in the datapad reader (`Target::OpenBook`), else it hands off to the stock reader
    /// (`Target::Book(path)`).
    pub book: Option<String>,
}

impl BookEntry {
    /// The tap target of this row.
    pub(crate) fn target(&self) -> Target {
        match &self.book {
            Some(id) => Target::OpenBook(id.clone()),
            None => Target::Book(self.path.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Card(CardId),
    /// A dashboard queue tab or its "open list" affordance.
    Queue(QueueId),
    /// The top strip's gear: open Settings.
    Settings,
    /// The top strip's `home` icon: back to the dashboard (from a list), or home from a reader page.
    Home,
    /// The top strip's `list` icon on a reader page: open the item's list.
    List,
    /// Reading item id.
    ReadingRow(String),
    PrevPage,
    NextPage,
    Back,
    /// Settings' `Exit Datapad` button: end the session like the exit hold. (A tap anywhere else,
    /// the exit zone included, never exits; [`hit`] never returns it for a point on its own.)
    Exit,
    /// Light segment 0..=2 (Moon, Contrast, Sun).
    Light(u8),
    /// Away-mode segment 0..=4 (none, gallery, quote, gallery+quote, mixed).
    AwayMode(u8),
    /// Toggle portrait / landscape.
    Rotate,
    /// Refresh now (control strip).
    Refresh,
    /// Hand the USB cable over to the PC (the dashboard's USB button; button state only).
    Usb,
    /// Toggle the open reading item's read mark (reader chrome).
    MarkRead,
    /// A Bookshelf row: the book's absolute path.
    Book(String),
    /// A Bookshelf row backed by a converted book: the exporter book id.
    OpenBook(String),
    /// A note-reference span in a reader page: the note id.
    Note(String),
    /// A TOC row: its index in the book's `toc`.
    TocEntry(u32),
    /// Book reader bar: open the table of contents.
    Toc,
    /// Reader bar: the previous item of the open item's queue.
    PrevItem,
    /// Reader bar: the next item of the open item's queue.
    NextItem,
    /// A Settings tab button: show that tab (view state only; nothing is saved).
    SettingsTab(SettingsTab),
    /// A Settings control segment.
    Set(Setting),
    /// Hidden reader page: the top margin band or the info line; show the controls.
    ShowControls,
    /// Shown reader page: everything the controls do not cover; hide the controls (no page turn).
    HideControls,
    /// The top strip's magnifier (dashboard and lists), or a list's `page n / N` label: open search.
    Search,
    /// A search keyboard key: a-z, 0-9 or space (lowercase; the query is case-insensitive).
    Key(char),
    /// The search keyboard's backspace.
    KeyBackspace,
    /// The search keyboard's clear.
    KeyClear,
    /// The search keyboard's `Library` key: send the query to the exporter.
    SearchLibrary,
    /// The Shelf's `On this Kindle` row.
    LocalBooks,
    /// A Shelf row: a collection of the exporter's books (`None` = all).
    Collection(Option<feeds::models::Collection>),
    /// The online list's order segment.
    Sort(feeds::models::BookSort),
    /// The online list's `A–Z` button: show or hide the letter page.
    Letters,
    /// A letter page button.
    Letter(char),
    /// The error notice of an online list: try again.
    Retry,
}

/// One Settings control segment: the setting and the value it picks (each control produces only
/// its own choices, so the session needs no range check).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Orientation(Orientation),
    ReaderSize(ReaderSize),
    Density(Density),
    /// Refresh interval in minutes, one of [`REFRESH_CHOICES_MIN`].
    Refresh(u32),
    /// Auto-away timeout in minutes (`0` = off), one of [`AUTO_AWAY_CHOICES_MIN`].
    AutoAway(u8),
    /// Suspend while away.
    Suspend(bool),
    UsbMode(UsbMode),
    BurnStyle(BurnStyle),
    AfterNav(AfterNav),
    /// The away quote size.
    QuoteSize(QuoteSize),
    /// Toggle the quote set at this display index (0..[`QUOTE_SET_SLOTS`]); the session maps it
    /// back to the set id it showed.
    QuoteSet(u8),
    /// One front-light level step (`-1` / `+1`) of the selected preset; the device accepts it only
    /// when the whole resulting triple stays strictly ordered and in range.
    LightStep(i8),
}

/// Reader text size, in [`READER_SIZES`] order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReaderSize {
    Small,
    Medium,
    Large,
}

impl ReaderSize {
    pub const ALL: [ReaderSize; 3] = [ReaderSize::Small, ReaderSize::Medium, ReaderSize::Large];

    /// The preset index (the `state.json` encoding).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The index's size (`None`: no such preset).
    pub fn from_index(i: u8) -> Option<ReaderSize> {
        Self::ALL.get(usize::from(i)).copied()
    }

    pub fn label(self) -> &'static str {
        READER_SIZES[self as usize]
    }
}

/// Dashboard list density, in [`DENSITIES`] order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Compact,
    Comfortable,
}

impl Density {
    pub const ALL: [Density; 2] = [Density::Compact, Density::Comfortable];

    /// The preset index (the `state.json` encoding).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The index's density (`None`: no such preset).
    pub fn from_index(i: u8) -> Option<Density> {
        Self::ALL.get(usize::from(i)).copied()
    }

    pub fn label(self) -> &'static str {
        DENSITIES[self as usize]
    }
}

/// What a prev / next item or section tap does to the reader controls, in [`AFTER_NAV`] order
/// (default [`AfterNav::Show`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AfterNav {
    /// The controls stay shown.
    #[default]
    Show,
    Hide,
}

impl AfterNav {
    pub const ALL: [AfterNav; 2] = [AfterNav::Show, AfterNav::Hide];

    /// The choice's index (the `state.json` encoding).
    pub fn index(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        AFTER_NAV[self as usize]
    }

    /// The index's choice (`None`: no such segment).
    pub fn from_index(i: u8) -> Option<AfterNav> {
        Self::ALL.get(usize::from(i)).copied()
    }

    /// A prev / next step keeps the controls shown.
    pub fn shows_controls(self) -> bool {
        self == AfterNav::Show
    }
}

/// How a USB host connection is handled (`usb.mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbMode {
    /// volumd frozen for the session; an online host shows the dashboard USB button (default).
    Button,
    /// volumd live; an online host hands storage back at once (0.5.x).
    Handback,
}

impl UsbMode {
    /// The Settings segments, in segment order.
    pub const ALL: [UsbMode; 2] = [UsbMode::Button, UsbMode::Handback];

    pub fn parse(s: &str) -> Option<UsbMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "button" => Some(UsbMode::Button),
            "handback" => Some(UsbMode::Handback),
            _ => None,
        }
    }

    /// The canonical (lowercase) name, as `parse` reads it.
    pub fn name(self) -> &'static str {
        match self {
            UsbMode::Button => "button",
            UsbMode::Handback => "handback",
        }
    }

    /// The Settings segment label.
    pub fn label(self) -> &'static str {
        match self {
            UsbMode::Button => "Button",
            UsbMode::Handback => "Handback",
        }
    }
}

pub struct Frame {
    /// Logical orientation; the surface is `size(orientation)`.
    pub orientation: Orientation,
    pub surface: Surface,
    /// Rects redrawn without a full refresh: the dashboard's clock digits and status line, or the
    /// search view's two rects; empty for every other frame.
    pub dynamic: Vec<Rect>,
    pub targets: Vec<(Rect, Target)>,
    /// Page count of a paged view (note or book page, queue list, Bookshelf, search results, TOC);
    /// 1 for every other frame.
    pub pages: usize,
}

/// State of one feed as the UI sees it.
#[derive(Clone, Debug, PartialEq)]
pub enum Feed<T> {
    Fresh(Cached<T>),
    Stale(Cached<T>),
    /// Never fetched or unreadable, with an optional reason.
    Missing(Option<String>),
}

impl<T> Feed<T> {
    pub fn value(&self) -> Option<&T> {
        match self {
            Feed::Fresh(c) | Feed::Stale(c) => Some(&c.value),
            Feed::Missing(_) => None,
        }
    }

    /// The reason a missing feed gave, if any.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Feed::Missing(Some(m)) => Some(m.as_str()),
            _ => None,
        }
    }

    /// Short status note: `None` when fresh, "stale · 2 h" when stale, "unavailable" when missing.
    pub fn note(&self) -> Option<String> {
        match self {
            Feed::Fresh(_) => None,
            Feed::Stale(c) => Some(format!("stale · {}", fmt_age(c.age_secs))),
            Feed::Missing(_) => Some("unavailable".to_string()),
        }
    }
}

/// Coarse age: "now", "N min", "N h", "N d".
fn fmt_age(secs: u64) -> String {
    match secs {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{} min", secs / 60),
        3600..=86399 => format!("{} h", secs / 3600),
        _ => format!("{} d", secs / 86400),
    }
}

impl Frame {
    /// Logical (width, height) of this frame.
    pub fn size(&self) -> (u32, u32) {
        (self.surface.width(), self.surface.height())
    }
}

/// The exit hold zone: the logical top-left `EXIT_SIZE` square of any frame (it does not move
/// with the orientation).
pub fn exit_rect() -> Rect {
    Rect::new(0, 0, EXIT_SIZE, EXIT_SIZE)
}

/// The one hit lookup: the target and rect under a logical point; the first matching target wins.
/// The exit zone is not special here: a tap in it resolves to whatever the frame drew there (only
/// the recogniser's hold exits).
pub fn hit(frame: &Frame, x: i32, y: i32) -> Option<(Target, Rect)> {
    frame
        .targets
        .iter()
        .find(|(r, _)| r.contains(x, y))
        .map(|(r, t)| (t.clone(), *r))
}

/// First matching target (see [`hit`]).
pub fn hit_test(frame: &Frame, x: i32, y: i32) -> Option<Target> {
    hit(frame, x, y).map(|(t, _)| t)
}

// ---- shared drawing helpers ----

pub(crate) fn frame_rect(s: &mut Surface, r: Rect, t: u32, gray: u8) {
    let (x, y, w, h) = (r.x, r.y, r.w, r.h);
    s.fill_rect(Rect::new(x, y, w, t), gray);
    s.fill_rect(Rect::new(x, y + h as i32 - t as i32, w, t), gray);
    s.fill_rect(Rect::new(x, y, t, h), gray);
    s.fill_rect(Rect::new(x + w as i32 - t as i32, y, t, h), gray);
}

/// English month names, January first (the short form is the first three letters).
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_reason_is_only_a_missing_feeds_message() {
        let missing: Feed<u8> = Feed::Missing(Some("timeout".into()));
        assert_eq!(missing.reason(), Some("timeout"));
        assert_eq!(Feed::<u8>::Missing(None).reason(), None);
        let fresh = Feed::Fresh(Cached {
            value: 1u8,
            fetched_at: 0,
            age_secs: 0,
        });
        assert_eq!(fresh.reason(), None);
    }
}
