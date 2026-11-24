//! Dashboard: header, weather, sun & moon, token burn, reading queues (tabs over one list) and a
//! bottom control row. Layout follows the WP-1 pick (queues variant B, sun/moon variant A).

use crate::canvas::Canvas;
use crate::controls::seg_cells;
use crate::gauge::{draw_gauge, ARC_BAND, ARC_R, FILL_5H, FILL_WEEK, RING_BAND, RING_R};
use crate::strip::{refresh_rect, text_end, top_strip, Slot, Strip, StripLeft, TOP_STRIP_H};
use crate::text::{Fonts, Weight};
use crate::BurnStyle;
use crate::{size, BookEntry, CardId, Feed, Frame, Orientation, QueueId, Target};
use feeds::models::{
    clock_minutes, Astro, Astronomy, Daily, Forecast, MoonEvent, RateLimits, ReadingEntry,
    ReadingIndex,
};
use feeds::time::{days_from_civil, weekday as weekday_of};
use screen::Rect;
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;

const M: i32 = 40;
/// Header height: the top strip (date, time and status at its left) and a gap, above the first section.
const HDR_H: i32 = TOP_STRIP_H + 12;
const GAP: i32 = 12;
/// Distance of the content's bottom edge from the frame bottom.
const BOTTOM_MARGIN: i32 = 40;
/// Width of the strip's clock: holds any `HH:MM` at the clock's size (see the unit test).
const CLOCK_W: i32 = 150;
const CLOCK_PX: f32 = 48.0;
const DATE_PX: f32 = 30.0;
const SECTION_TITLE_H: i32 = 38;
const SUN_MOON_H: i32 = 288;
const BURN_ROW_H: i32 = 42;
const TAB_H: i32 = 70;
/// Height reserved under the last row for the footer: the button's top edge is 45 px above the
/// area bottom, then a 12 px gap and the 5 px a row's separator ends below the row.
const QUEUE_FOOT_H: i32 = 62;

const INK: u8 = 0x00;
const MID: u8 = 0x60;
const SOFT: u8 = 0xA8;
const FAINT: u8 = 0xDC;

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceStatus {
    pub battery_pct: Option<u8>,
    pub wifi: String,
    pub last_refresh: Option<String>,
}

/// The dashboard's USB control: nothing, a hint to replug the cable, or the hand-over button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsbControl {
    /// Nothing is drawn; the frame is pixel-identical to a dashboard without the control.
    #[default]
    Hidden,
    /// Drawn text ("replug for USB") with no hit target.
    ReplugHint,
    /// The "USB" button; the only state that emits `Target::Usb`.
    Button,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DashboardInput {
    /// "14:05"
    pub clock: String,
    /// "Thursday 12 November"
    pub date: String,
    pub device: DeviceStatus,
    pub weather: Feed<Forecast>,
    /// The full `/api/forecast` document's astronomy subset (sun & moon section).
    pub astro: Feed<Astro>,
    pub rate_limits: Feed<RateLimits>,
    pub daily: Feed<Daily>,
    /// The reading index; the queue tabs and rows are derived from it by the entry's `queues` membership (else `queue`, else Backlog).
    pub reading: Feed<ReadingIndex>,
    /// Device-local books, in display order (the Bookshelf tab).
    pub bookshelf: Vec<BookEntry>,
    /// Reading progress by item id, percent; a queue row with an entry ends its right-hand value
    /// with `NN%`. Empty draws nothing extra.
    pub progress: HashMap<String, u8>,
    /// Item ids marked read locally: omitted from the queue rows and the tab counts, as in the
    /// queue index ([`crate::IndexMarks::read`]), until the exporter's index drops them.
    pub read: HashSet<String>,
    /// The selected queue tab.
    pub queue_tab: QueueId,
    /// List density: 1 Comfortable (title, sub line), 0 Compact (one title line, more rows);
    /// an index into [`crate::DENSITIES`].
    pub density: u8,
    /// Active light segment (0 Moon, 1 Contrast, 2 Sun).
    pub light: u8,
    /// A refresh is running: the refresh segment is drawn filled and the status line reads
    /// `Wi-Fi on · refreshing…`. Only pixels inside [`busy_rects`] differ from the idle frame.
    pub busy: bool,
    /// USB control in the strip, left of Refresh (hidden, replug hint or button).
    pub usb: UsbControl,
    /// Local time's offset from UTC in seconds (positive east); reset times are shown in it.
    pub utc_offset: i64,
    /// How the token-burn section draws its percentages.
    pub burn_style: BurnStyle,
}

/// Buttons the dashboard strip carries left of the cluster: Refresh, USB, search.
const STRIP_SLOTS: usize = 3;

/// Right edge of the strip's text area in a `width`-wide frame: it stops before the search
/// button, which sits left of the USB slot whether or not the USB control is drawn, so the status
/// rect (redrawn by the minute tick and the busy update) never touches a button.
fn header_end(width: i32) -> i32 {
    text_end(width, STRIP_SLOTS)
}

/// The strip's status line (second line): the only strip text that changes with `busy`.
fn status_rect(width: i32) -> Rect {
    Rect::new(M - 4, 70, (header_end(width) - M + 4) as u32, 30)
}

/// The strip's clock digits (first line, left): the only first-line text in a `dynamic` rect. The
/// date starts to its right and is drawn only by whole-frame redraws (the minute tick's fast
/// waveform degrades small grey text).
fn time_rect() -> Rect {
    Rect::new(M - 4, 14, (CLOCK_W + 8) as u32, 54)
}

/// The rects of a dashboard frame in `orientation` whose pixels change with `DashboardInput::busy`:
/// `[status line, refresh button]`. A device partial (DU) update of exactly these shows the busy state.
pub fn busy_rects(orientation: Orientation) -> [Rect; 2] {
    let (fw, _) = size(orientation);
    [status_rect(fw as i32), refresh_rect(fw as i32)]
}

/// The date as `weekday day month` fitted to `max_w`: whole when it fits, else with the weekday
/// and month cut to three letters (`Wed 30 Sep`), else without the weekday (`30 Sep`), else
/// ellipsized.
fn fit_date(fonts: &Fonts, date: &str, px: f32, max_w: i32) -> String {
    if fonts.measure(Weight::Medium, date, px) <= max_w {
        return date.to_string();
    }
    let parts: Vec<&str> = date.split_whitespace().collect();
    let cut = |w: &str| w.chars().take(3).collect::<String>();
    let (short, day_month) = if let [wd, day, mon] = parts[..] {
        (
            format!("{} {day} {}", cut(wd), cut(mon)),
            format!("{day} {}", cut(mon)),
        )
    } else {
        (date.to_string(), date.to_string())
    };
    if fonts.measure(Weight::Medium, &short, px) <= max_w {
        return short;
    }
    fonts.ellipsize(Weight::Medium, &day_month, px, max_w)
}

fn n0(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{}°", x.round() as i64),
        None => "–".to_string(),
    }
}

fn pct0(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{}%", x.round() as i64),
        None => "–".to_string(),
    }
}

fn short_time(s: &str) -> &str {
    if s.as_bytes().get(10) == Some(&b'T') {
        s.get(11..16).unwrap_or(s)
    } else {
        s
    }
}

/// `"HH:MM"` of minutes since midnight.
fn hm(m: i32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Three-letter weekday of a `YYYY-MM-DD...` date, `None` when it does not parse.
fn weekday(date: &str) -> Option<&'static str> {
    let b = date.as_bytes();
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let y: i64 = date.get(0..4)?.parse().ok()?;
    let m: i64 = date.get(5..7)?.parse().ok()?;
    let d: i64 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let w = weekday_of(days_from_civil(y, m, d));
    Some(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][w])
}

/// `YYYY-MM-DDTHH:MM[:SS[.frac]]` plus an optional `Z` / `±HH:MM` suffix: the seconds since the
/// epoch of the wall clock read as UTC, and the suffix's offset in seconds (`None` = no suffix).
fn parse_iso(s: &str) -> Option<(i64, Option<i64>)> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let t = s.get(r)?;
        if t.bytes().all(|c| c.is_ascii_digit()) {
            t.parse().ok()
        } else {
            None
        }
    };
    if b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || b.get(10) != Some(&b'T')
        || b.get(13) != Some(&b':')
    {
        return None;
    }
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi) = (num(11..13)?, num(14..16)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 {
        return None;
    }
    let mut i = 16;
    let mut sec = 0;
    if b.get(i) == Some(&b':') {
        sec = num(i + 1..i + 3)?;
        if sec > 60 {
            return None;
        }
        i += 3;
        if b.get(i) == Some(&b'.') {
            let n = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if n == 0 {
                return None;
            }
            i += 1 + n;
        }
    }
    let zone = match s.get(i..)? {
        "" => None,
        "Z" => Some(0),
        z if z.len() == 6 && matches!(z.as_bytes()[0], b'+' | b'-') && z.as_bytes()[3] == b':' => {
            let zh = z.get(1..3)?.parse::<i64>().ok().filter(|v| *v <= 23)?;
            let zm = z.get(4..6)?.parse::<i64>().ok().filter(|v| *v <= 59)?;
            let secs = zh * 3600 + zm * 60;
            Some(if z.starts_with('-') { -secs } else { secs })
        }
        _ => return None,
    };
    Some((
        days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec,
        zone,
    ))
}

/// A reset time as `"Sat 15:59"` in local time: an ISO string with a `Z` or `±HH:MM` suffix is
/// converted to UTC and shifted by `utc_offset` seconds (the weekday may change); a string with no
/// suffix is taken as already local and shown as sent.
fn fmt_reset(s: &str, utc_offset: i64) -> String {
    if let Some((secs, Some(zone))) = parse_iso(s) {
        let local = secs - zone + utc_offset;
        let (days, rem) = (local.div_euclid(86_400), local.rem_euclid(86_400));
        let wd =
            ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][(days + 4).rem_euclid(7) as usize];
        return format!("{wd} {:02}:{:02}", rem / 3600, rem % 3600 / 60);
    }
    match weekday(s) {
        Some(w) if s.as_bytes().get(10) == Some(&b'T') => format!("{w} {}", short_time(s)),
        _ => short_time(s).to_string(),
    }
}

/// `"first-quarter"` -> `"First quarter"`.
fn cap_words(key: &str) -> String {
    let s = key.replace('-', " ");
    let mut ch = s.chars();
    match ch.next() {
        Some(c) => c.to_uppercase().collect::<String>() + ch.as_str(),
        None => String::new(),
    }
}

/// Phase-event name: the exporter's `full` / `new` read "Full moon" / "New moon".
fn event_name(key: &str) -> String {
    match key {
        "full" => "Full moon".into(),
        "new" => "New moon".into(),
        k => cap_words(k),
    }
}

// ---------- drawing context ----------

impl Canvas<'_> {
    /// Section title with a rule under it and an optional right-aligned note.
    fn section_title(&mut self, x: i32, y: i32, w: i32, title: &str, note: Option<&str>) {
        let t = title.to_uppercase();
        let tw = self.text(Weight::Bold, &t, 22.0, x, y + 22, MID);
        if let Some(n) = note {
            self.fit_right(Weight::Regular, n, 22.0, x + w, y + 22, w - tw - 24, MID);
        }
        self.fill(x, y + 32, w, 2, SOFT);
    }

    /// "<what> unavailable" (and the reason, if any) at the top-left of a section body.
    fn unavailable(&mut self, what: &str, reason: Option<&str>, x: i32, y: i32, w: i32) {
        self.fit(
            Weight::Medium,
            &format!("{what} unavailable"),
            28.0,
            x,
            y + 36,
            w,
            MID,
        );
        if let Some(r) = reason {
            self.fit(Weight::Regular, r, 22.0, x, y + 68, w, MID);
        }
    }
}

fn status_line(d: &DeviceStatus, busy: bool, compact: bool) -> String {
    if busy {
        return "Wi-Fi on · refreshing…".to_string();
    }
    let batt = match (d.battery_pct, compact) {
        (Some(b), false) => format!("Battery {b}%"),
        (Some(b), true) => format!("{b}%"),
        (None, _) => "Battery ?".to_string(),
    };
    let last = match (d.last_refresh.as_deref(), compact) {
        (Some(t), false) => format!("refreshed {t}"),
        (Some(t), true) => t.to_string(),
        (None, _) => "never refreshed".to_string(),
    };
    format!("{batt} · Wi-Fi {} · {last}", d.wifi)
}

/// The dashboard in `orientation`. Portrait stacks weather, sun & moon, token burn and the queues;
/// landscape puts the first three in a left column and the queues in a right one. The top strip
/// carries Refresh and the USB control beside the light, rotate and Settings cluster.
pub fn dashboard(fonts: &Fonts, input: &DashboardInput, orientation: Orientation) -> Frame {
    let (fw, fh) = size(orientation);
    let (wi, hi) = (fw as i32, fh as i32);
    let mut c = Canvas::new(fonts, orientation);
    let mut dynamic = Vec::new();
    let content_bottom = hi - BOTTOM_MARGIN;

    // The strip first: its targets win over everything below.
    let slots: [Slot; STRIP_SLOTS] = [
        Slot::Refresh { busy: input.busy },
        Slot::Usb(input.usb),
        Slot::Search,
    ];
    let left = StripLeft::Text;
    let strip = top_strip(
        &mut c.s,
        fonts,
        orientation,
        input.light,
        Strip {
            left,
            slots: &slots,
        },
    );
    c.targets.extend(strip.targets);

    // Strip text: the clock (dynamic) and date (static) on the first line, the device status
    // (dynamic) on the second. The strip's whole left is the clock card.
    let end = header_end(wi);
    c.text(Weight::Bold, &input.clock, CLOCK_PX, M, 58, INK);
    let dx = M + CLOCK_W + 24;
    let date_w = header_end(wi) - dx;
    let date = fit_date(fonts, &input.date, DATE_PX, date_w);
    c.text(Weight::Medium, &date, DATE_PX, dx, 56, 0x20);
    // The status line drops its two labels (`87% · Wi-Fi off · 14:02`) when the full form is too wide.
    let mut status = status_line(&input.device, input.busy, false);
    if fonts.measure(Weight::Regular, &status, 22.0) > end - M {
        status = status_line(&input.device, input.busy, true);
    }
    c.fit(Weight::Regular, &status, 22.0, M, 92, end - M, 0x50);
    dynamic.push(time_rect());
    dynamic.push(status_rect(wi));
    c.targets.push((
        Rect::new(0, 0, end as u32, (TOP_STRIP_H - 3) as u32),
        Target::Card(CardId::Clock),
    ));

    let now_min = clock_minutes(&input.clock).map(|m| m as i32);
    let burn_len = match input.rate_limits.value() {
        Some(rl) => burn_rows(rl, input.utc_offset).len().max(1),
        None => 2,
    } as i32;
    match orientation {
        Orientation::Portrait => {
            let (x, w) = (M, wi - 2 * M);
            let mut y = HDR_H;
            weather(&mut c, input, Rect::new(x, y, w as u32, 140), false);
            y += 140 + GAP;
            sun_moon(
                &mut c,
                input,
                Rect::new(x, y, w as u32, SUN_MOON_H as u32),
                now_min,
            );
            y += SUN_MOON_H + GAP;
            let bh = SECTION_TITLE_H + burn_len.min(6) * BURN_ROW_H;
            burn(&mut c, input, Rect::new(x, y, w as u32, bh as u32));
            y += bh + GAP;
            queues(
                &mut c,
                input,
                Rect::new(x, y, w as u32, (content_bottom - y).max(0) as u32),
            );
        }
        Orientation::Landscape => {
            let (x, lw) = (M, 660);
            let mut y = HDR_H;
            weather(&mut c, input, Rect::new(x, y, lw as u32, 220), true);
            y += 220 + GAP;
            sun_moon(
                &mut c,
                input,
                Rect::new(x, y, lw as u32, SUN_MOON_H as u32),
                now_min,
            );
            y += SUN_MOON_H + GAP;
            let fits = ((content_bottom - y - SECTION_TITLE_H) / BURN_ROW_H).max(1);
            let bh = SECTION_TITLE_H + burn_len.min(fits) * BURN_ROW_H;
            burn(&mut c, input, Rect::new(x, y, lw as u32, bh as u32));
            c.fill(M + lw + 20, HDR_H + 4, 2, content_bottom - HDR_H - 4, SOFT);
            let qx = M + lw + 44;
            queues(
                &mut c,
                input,
                Rect::new(
                    qx,
                    HDR_H,
                    (wi - M - qx) as u32,
                    (content_bottom - HDR_H) as u32,
                ),
            );
        }
    }

    c.finish(dynamic, 1)
}

mod burn;
mod queues;
mod sky;
mod weather;

use burn::*;
use queues::*;
pub use queues::{queue_count, queue_entries};
use sky::*;
use weather::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekday_known_dates() {
        assert_eq!(weekday("2026-11-17"), Some("Tue"));
        assert_eq!(weekday("2026-11-24T08:54"), Some("Tue"));
        assert_eq!(weekday("2024-02-29"), Some("Thu"));
        assert_eq!(weekday("2026-13-01"), None);
        assert_eq!(weekday("nope"), None);
        assert_eq!(fmt_reset("2026-11-21T15:59:00Z", 0), "Sat 15:59");
        assert_eq!(fmt_reset("15:59", 0), "15:59");
    }

    #[test]
    fn clock_digits_fit_the_clock_rect_and_dates_fit_abbreviated() {
        let f = Fonts::embedded();
        for h in 0..24 {
            for m in 0..60 {
                let t = format!("{h:02}:{m:02}");
                assert!(f.measure(Weight::Bold, &t, CLOCK_PX) <= CLOCK_W, "{t}");
            }
        }
        let full = "Wednesday 30 September";
        let fw = f.measure(Weight::Medium, full, DATE_PX);
        assert_eq!(fit_date(&f, full, DATE_PX, fw), full);
        let short = fit_date(&f, full, DATE_PX, fw - 1);
        assert_eq!(short, "Wed 30 Sep");
        let sw = f.measure(Weight::Medium, "Wed 30 Sep", DATE_PX);
        assert_eq!(fit_date(&f, full, DATE_PX, sw), "Wed 30 Sep");
        // Too narrow for the weekday: the day and month alone, then an ellipsis.
        let dm = f.measure(Weight::Medium, "30 Sep", DATE_PX);
        assert_eq!(fit_date(&f, full, DATE_PX, sw - 1), "30 Sep");
        assert_eq!(fit_date(&f, full, DATE_PX, dm), "30 Sep");
        let tiny = fit_date(&f, full, DATE_PX, dm - 20);
        assert!(tiny.ends_with('…') && f.measure(Weight::Medium, &tiny, DATE_PX) <= dm - 20);
    }

    const CST: i64 = -6 * 3600;

    #[test]
    fn reset_times_convert_to_local_time() {
        // CST: the weekday rolls back across midnight (Sat 03:30Z -> Fri 21:30).
        assert_eq!(fmt_reset("2026-11-21T03:30:00Z", CST), "Fri 21:30");
        assert_eq!(fmt_reset("2026-11-21T15:59:00Z", CST), "Sat 09:59");
        assert_eq!(fmt_reset("2026-11-21T15:59:00.123Z", CST), "Sat 09:59");
        assert_eq!(fmt_reset("2026-11-21T15:59Z", CST), "Sat 09:59");
        // and forward: UTC+13 pushes Sat 23:00Z into Sun 12:00
        assert_eq!(fmt_reset("2026-11-21T23:00:00Z", 13 * 3600), "Sun 12:00");
        // a zone suffix is converted to UTC first
        assert_eq!(fmt_reset("2026-11-21T15:59:00+05:30", 0), "Sat 10:29");
        assert_eq!(fmt_reset("2026-11-21T15:59:00+05:30", CST), "Sat 04:29");
        assert_eq!(fmt_reset("2026-11-21T02:00:00-05:00", 0), "Sat 07:00");
        // month, year and leap-day boundaries
        assert_eq!(fmt_reset("2027-01-01T02:00:00Z", CST), "Thu 20:00");
        assert_eq!(fmt_reset("2024-03-01T01:00:00Z", CST), "Thu 19:00");
        // no suffix: already local, shown as sent whatever the offset
        assert_eq!(fmt_reset("2026-11-21T15:59:00", CST), "Sat 15:59");
        assert_eq!(fmt_reset("2026-11-21T15:59", 3600), "Sat 15:59");
        // unparseable input is shown as before, never panics
        assert_eq!(fmt_reset("2026-11-21T15:59:00+0530", CST), "Sat 15:59");
        assert_eq!(fmt_reset("garbage", CST), "garbage");
        assert_eq!(fmt_reset("", CST), "");
    }

    /// Every token-burn label, percentage and reset note, and every tab label with a 4-digit
    /// count, fits its column at the widest values, in both orientations.
    #[test]
    fn labels_fit_their_columns_in_both_orientations() {
        let f = Fonts::embedded();
        let widths = [
            crate::size(Orientation::Portrait).0 as i32 - 2 * M,
            660,
            crate::size(Orientation::Landscape).0 as i32 - M - (M + 660 + 44),
        ];
        let weekdays = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let widest_reset = weekdays
            .iter()
            .flat_map(|d| ["00:00", "08:08", "20:20", "23:59"].map(move |t| format!("{d} {t}")))
            .map(|s| f.measure(Weight::Regular, &s, BURN_RESET_PX))
            .max()
            .unwrap();
        for lbl in ["Claude", "Fable", "codex-b", "codex-a"] {
            let tw = f.measure(Weight::Bold, lbl, BURN_LABEL_PX);
            assert!(tw <= BURN_LABEL_W - 8, "label {lbl}: {tw}");
        }
        for tag in ["5h", "wk"] {
            let tw = f.measure(Weight::Medium, tag, BURN_TAG_PX);
            // a visible gap between the tag and its gauge
            assert!(tw + 6 <= BURN_TAG_W, "tag {tag}: {tw}");
        }
        let pw = f.measure(Weight::Bold, "100%", BURN_PCT_PX);
        assert!(pw <= BURN_PCT_W, "pct 100%: {pw}");
        let reset_w = f.measure(Weight::Regular, "Wed 23:59", BURN_RESET_PX);
        assert!(widest_reset <= BURN_RESET_W, "reset note: {widest_reset}");
        assert!(reset_w <= widest_reset);
        // Every style, both section widths: cell, 5h cell, gap and reset column fit the row
        // without overlap, and a bar keeps room to read.
        for style in BurnStyle::ALL {
            for w in [widths[0], widths[1]] {
                let cell = burn_cell_w(style, w);
                let used =
                    BURN_LABEL_W + cell + BURN_CELL_GAP + cell + BURN_RESET_GAP + BURN_RESET_W;
                assert!(used <= w, "{style:?} w {w}: cells need {used}");
                // the percentage box ends inside the cell
                let gauge = match style {
                    BurnStyle::Arc => 2 * ARC_R,
                    BurnStyle::Ring => 2 * RING_R,
                    BurnStyle::Bars => burn_bar_w(cell),
                };
                assert!(
                    BURN_TAG_W + gauge + BURN_PCT_GAP + BURN_PCT_W <= cell,
                    "{style:?} w {w}"
                );
                if style == BurnStyle::Bars {
                    assert!(gauge >= 56, "{style:?} w {w}: bar {gauge}");
                }
            }
        }
        // Moon block: the widest phase names and next-phase lines fit the narrow (landscape) column.
        let (_, wm) = sun_moon_cols(660);
        for name in [
            "Waxing crescent",
            "Waning crescent",
            "Waxing gibbous",
            "Waning gibbous",
            "First quarter",
            "Last quarter",
        ] {
            let tw = f.measure(Weight::Bold, name, MOON_NAME_PX);
            assert!(tw <= wm - MOON_TEXT_X, "phase {name}: {tw}");
        }
        for ev in [
            "Last quarter Wed 30",
            "First quarter Wed 30",
            "Full moon Wed 30",
        ] {
            let tw = f.measure(Weight::Bold, ev, MOON_EVENT_PX);
            assert!(tw <= wm, "event {ev}: {tw}");
        }
        // Tabs: the dashboard's queue column in landscape is the narrowest.
        let qw = widths[2];
        let tab_w = qw / 4;
        for q in QueueId::ALL {
            let tw = f.measure(Weight::Bold, q.label(), 24.0);
            assert!(
                tw <= tab_w - 8,
                "tab {} width {tw} > {}",
                q.label(),
                tab_w - 8
            );
            let cw = f.measure(Weight::Regular, "9999", 24.0);
            assert!(cw <= tab_w - 8, "count 9999 width {cw}");
        }
    }
}
