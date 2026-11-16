//! ui: host-previewable rendering for the datapad: text, cards dashboard, reading index and reader.
//! Everything here is a pure function from models to a [`Frame`] (surface + dynamic rects + hit targets).

mod away;
mod controls;
mod dashboard;
mod reader;
mod text;

use feeds::cache::Cached;
pub use screen::Orientation;
use screen::{Rect, Surface};

pub use away::{
    away, away_with, quote_fits, quote_fits_in, AwayContent, QuoteBox, CHIP_BAND, CHIP_FOOTPRINT,
    QUOTE_BOX_PAD, QUOTE_EDGE_PAD,
};
pub use dashboard::{busy_rects, dashboard, DashboardInput, DeviceStatus, UsbControl};
pub use feeds::models::{
    Daily, FleetSummary, Forecast, Host, NameList, RateLimits, ReadingEntry, ReadingIndex,
    ReadingItem, Status,
};
pub use reader::{parse_pgm, reading_index, Gray, ItemLayout};
pub use text::{Fonts, UnsupportedGlyphs, Weight};

pub const WIDTH: u32 = 1072;
pub const HEIGHT: u32 = 1448;
/// Side of the fixed top-right exit corner (WP-3 owns the long-press timing).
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
    Fleet,
    Reading,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Card(CardId),
    /// Reading item id.
    ReadingRow(String),
    PrevPage,
    NextPage,
    Back,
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
}

pub struct Frame {
    /// Logical orientation; the surface is `size(orientation)`.
    pub orientation: Orientation,
    pub surface: Surface,
    /// Rects that change per minute (clock, status line).
    pub dynamic: Vec<Rect>,
    pub targets: Vec<(Rect, Target)>,
    /// Page count of a paged view (reader, index); 1 for every other frame.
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

/// The exit corner at the logical top-right of a `width`-wide frame.
pub fn exit_rect(width: u32) -> Rect {
    Rect::new(width as i32 - EXIT_SIZE as i32, 0, EXIT_SIZE, EXIT_SIZE)
}

/// The one hit lookup: the target and rect under a logical point. `Exit` (the fixed top-right
/// corner) is checked before the frame's own targets; the first matching target wins.
pub fn hit(frame: &Frame, x: i32, y: i32) -> Option<(Target, Rect)> {
    let exit = exit_rect(frame.surface.width());
    if exit.contains(x, y) {
        return Some((Target::Exit, exit));
    }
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
