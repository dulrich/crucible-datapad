//! Dashboard: header, weather, sun & moon, token burn, reading queues (tabs over one list) and a
//! bottom control row. Layout follows the WP-1 pick (queues variant B, sun/moon variant A).

use crate::controls::{
    refresh_rect, settings_button, strip, usb_control, SETTINGS_W, STRIP_H, STRIP_W, USB_W,
};
use crate::gauge::{draw_gauge, ARC_BAND, ARC_R, FILL_5H, FILL_WEEK, RING_BAND, RING_R};
use crate::text::{Fonts, Weight};
use crate::BurnStyle;
use crate::EXIT_SIZE;
use crate::{frame_rect, size, BookEntry, CardId, Feed, Frame, Orientation, QueueId, Target};
use feeds::models::{
    clock_minutes, Astro, Astronomy, Daily, Forecast, MoonEvent, RateLimits, ReadingEntry,
    ReadingIndex,
};
use screen::{Rect, Surface};
use std::collections::HashMap;
use std::f64::consts::PI;

const M: i32 = 40;
/// Header height: status line, clock and date, above the first section.
const HDR_H: i32 = 168;
const GAP: i32 = 12;
/// Distance of the bottom row's bottom edge from the frame bottom (the attribution line lives there).
const ROW_BOTTOM: i32 = 34;
const SECTION_TITLE_H: i32 = 38;
const SUN_MOON_H: i32 = 288;
const BURN_ROW_H: i32 = 42;
const TAB_H: i32 = 70;
const QUEUE_FOOT_H: i32 = 56;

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
    /// USB control at the bottom row's right end (hidden, replug hint or button).
    pub usb: UsbControl,
    /// Local time's offset from UTC in seconds (positive east); reset times are shown in it.
    pub utc_offset: i64,
    /// How the token-burn section draws its percentages.
    pub burn_style: BurnStyle,
}

fn status_rect() -> Rect {
    Rect::new(M, 14, 850, 40)
}

fn bottom_row_y(height: i32) -> i32 {
    height - ROW_BOTTOM - STRIP_H
}

/// The rects of a dashboard frame in `orientation` whose pixels change with `DashboardInput::busy`:
/// `[status line, refresh segment]`. A device partial (DU) update of exactly these shows the busy state.
pub fn busy_rects(orientation: Orientation) -> [Rect; 2] {
    let (_, fh) = size(orientation);
    [status_rect(), refresh_rect(M, bottom_row_y(fh as i32))]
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

/// Three-letter weekday of a `YYYY-MM-DD...` date (Sakamoto), `None` when it does not parse.
fn weekday(date: &str) -> Option<&'static str> {
    let b = date.as_bytes();
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let y: i32 = date.get(0..4)?.parse().ok()?;
    let m: i32 = date.get(5..7)?.parse().ok()?;
    let d: i32 = date.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let yy = if m < 3 { y - 1 } else { y };
    let w = (yy + yy / 4 - yy / 100 + yy / 400 + T[(m - 1) as usize] + d).rem_euclid(7);
    Some(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][w as usize])
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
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

/// Waxing (`Some(true)`) or waning from the phase key, else from the moon's age; `None` if unknown.
fn moon_waxing(a: &Astronomy) -> Option<bool> {
    if let Some(k) = a.moon_phase.as_deref() {
        if k.contains("waxing") || k.starts_with("first") {
            return Some(true);
        }
        if k.contains("waning") || k.starts_with("last") || k.starts_with("third") {
            return Some(false);
        }
    }
    a.moon_age_days.map(|d| d < 14.765)
}

/// The first phase event at or after `now_key` (`YYYY-MM-DDTHH:MM`); with no `now_key` the earliest
/// event. Events without a parseable ISO time are skipped.
fn next_moon_event<'a>(a: &'a Astro, now_key: Option<&str>) -> Option<&'a MoonEvent> {
    a.moon_events
        .iter()
        .filter_map(|e| {
            let t = e.time.as_deref()?;
            let valid = t.as_bytes().get(10) == Some(&b'T') && clock_minutes(t).is_some();
            valid.then(|| t.get(..16)).flatten().map(|k| (k, e))
        })
        .filter(|(k, _)| now_key.is_none_or(|n| *k >= n))
        .min_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, e)| e)
}

/// `"Full moon Tue 24 · 08:54"`.
fn event_line(e: &MoonEvent) -> (String, String) {
    let name = e.phase.as_deref().map_or("Next phase".into(), event_name);
    let t = e.time.as_deref().unwrap_or("");
    let day = t
        .get(8..10)
        .and_then(|d| d.parse::<u32>().ok())
        .zip(weekday(t))
        .map(|(d, w)| format!(" {w} {d}"))
        .unwrap_or_default();
    let clock = clock_minutes(t).map_or(String::new(), |m| hm(m as i32));
    (format!("{name}{day}"), clock)
}

// ---------- queues ----------

/// Whether an entry is a member of queue `q`: its `queues` set when non-empty, else its single
/// `queue`, else Backlog (an unknown value also counts as Backlog).
fn in_queue(e: &ReadingEntry, q: QueueId) -> bool {
    fn id(s: &str) -> QueueId {
        match s {
            "today" => QueueId::Today,
            "works" => QueueId::Works,
            // any unknown value
            _ => QueueId::Backlog,
        }
    }
    if !e.queues.is_empty() {
        e.queues.iter().any(|s| id(s) == q)
    } else {
        e.queue.as_deref().map_or(QueueId::Backlog, id) == q
    }
}

/// The index entries of one reading queue, in index order. Membership is the entry's `queues` set
/// (an item in Today and Works is in both); an entry without `queues` falls back to `queue`, and
/// without either is Backlog. The Bookshelf is device-local, so it has no index entries.
pub fn queue_entries(idx: &ReadingIndex, q: QueueId) -> Vec<&ReadingEntry> {
    idx.items.iter().filter(|e| in_queue(e, q)).collect()
}

/// How many index entries [`queue_entries`] returns.
pub fn queue_count(idx: &ReadingIndex, q: QueueId) -> usize {
    idx.items.iter().filter(|e| in_queue(e, q)).count()
}

struct QRow {
    title: String,
    sub: Option<String>,
    right: String,
    target: Option<Target>,
}

/// The selected queue's rows and total, or `None` when its feed is unavailable.
fn queue_rows(input: &DashboardInput, q: QueueId) -> Option<Vec<QRow>> {
    if q == QueueId::Bookshelf {
        return Some(
            input
                .bookshelf
                .iter()
                .map(|b| QRow {
                    title: b.title.clone(),
                    sub: b.author.clone(),
                    right: b.percent.map_or(String::new(), |p| format!("{p}%")),
                    target: Some(b.target()),
                })
                .collect(),
        );
    }
    let idx = input.reading.value()?;
    Some(
        queue_entries(idx, q)
            .into_iter()
            .map(|e| QRow {
                title: e.title.clone(),
                sub: e.publication.clone(),
                right: {
                    let mut r = e.minutes.map_or(String::new(), |m| format!("{m} min"));
                    if let Some(p) = input.progress.get(&e.id) {
                        if !r.is_empty() {
                            r.push_str(" · ");
                        }
                        r.push_str(&format!("{p}%"));
                    }
                    r
                },
                target: Some(Target::ReadingRow(e.id.clone())),
            })
            .collect(),
    )
}

/// Tab counts in `QueueId::ALL` order; `None` while the reading index is unavailable.
fn tab_counts(input: &DashboardInput) -> [Option<usize>; 4] {
    QueueId::ALL.map(|q| match q {
        QueueId::Bookshelf => Some(input.bookshelf.len()),
        q => input.reading.value().map(|i| queue_count(i, q)),
    })
}

// ---------- token burn ----------

#[derive(Debug, PartialEq)]
struct BurnRow {
    label: String,
    /// Weekly used percent (the first gauge).
    week: Option<f64>,
    /// 5h used percent (the second, lighter gauge; Codex rows only).
    five: Option<f64>,
    /// The row's reset time, local.
    reset: Option<String>,
}

/// Display order of a source: Claude, Fable, codex-a, codex-b, then the rest by name.
fn burn_rank(label: &str) -> u8 {
    match label {
        "Claude" => 0,
        "Fable" => 1,
        "codex-a" => 2,
        "codex-b" => 3,
        _ => 4,
    }
}

/// Rows per source: `claude` `week_all` -> "Claude" and `week_fable` -> "Fable"; any other source
/// is a Codex profile named by its source, with a weekly and a 5h percentage. Rows are ordered by
/// [`burn_rank`]. Each row shows its own weekly reset (local, shifted by `utc_offset` seconds); a
/// Codex row without one falls back to its 5h reset and Fable to Claude's weekly reset. Unknown
/// windows are skipped; a source with no known window yields no row.
fn burn_rows(rl: &RateLimits, utc_offset: i64) -> Vec<BurnRow> {
    type Win = feeds::models::RateWindow;
    let reset = |w: &Win| w.resets_at.as_deref().map(|r| fmt_reset(r, utc_offset));
    let find = |src: &feeds::models::RateSource, key: &str| -> Option<Win> {
        src.windows.iter().find(|w| w.window_key == key).cloned()
    };
    let claude_week = rl
        .sources
        .iter()
        .filter(|s| s.source == "claude")
        .find_map(|s| find(s, "week_all"));
    let mut rows = Vec::new();
    for src in &rl.sources {
        if src.source == "claude" {
            for (key, label) in [("week_all", "Claude"), ("week_fable", "Fable")] {
                if let Some(w) = find(src, key) {
                    let reset = reset(&w).or_else(|| claude_week.as_ref().and_then(reset));
                    rows.push(BurnRow {
                        label: label.into(),
                        week: Some(w.used_percent.unwrap_or(0.0)),
                        five: None,
                        reset,
                    });
                }
            }
        } else {
            let week = find(src, "secondary_week");
            let five = find(src, "primary_5h");
            if week.is_none() && five.is_none() {
                continue;
            }
            let reset = week
                .as_ref()
                .and_then(reset)
                .or_else(|| five.as_ref().and_then(reset));
            rows.push(BurnRow {
                label: src.source.clone(),
                week: week.map(|w| w.used_percent.unwrap_or(0.0)),
                five: five.map(|w| w.used_percent.unwrap_or(0.0)),
                reset,
            });
        }
    }
    rows.sort_by(|a, b| (burn_rank(&a.label), &a.label).cmp(&(burn_rank(&b.label), &b.label)));
    rows
}

/// Moon block: phase text starts this far right of the block's left edge (beside the disc).
const MOON_TEXT_X: i32 = 76;
const MOON_NAME_PX: f32 = 24.0;
const MOON_EVENT_PX: f32 = 26.0;

/// Width of the sun arc and of the moon block in a `w`-wide sun & moon section.
fn sun_moon_cols(w: i32) -> (i32, i32) {
    let wa = if w < 800 { w * 54 / 100 } else { w * 58 / 100 };
    (wa, w - wa - 24)
}

const BURN_LABEL_W: i32 = 172;
/// The "wk" / "5h" tag column; the gauge starts this far from the cell's left edge.
const BURN_TAG_W: i32 = 38;
/// The percentage's right-aligned box, after a 6 px gap from the gauge.
const BURN_PCT_W: i32 = 70;
const BURN_PCT_GAP: i32 = 6;
const BURN_RESET_W: i32 = 118;
const BURN_LABEL_PX: f32 = 26.0;
const BURN_TAG_PX: f32 = 22.0;
const BURN_PCT_PX: f32 = 24.0;
const BURN_RESET_PX: f32 = 22.0;
/// Between the two gauge cells.
const BURN_CELL_GAP: i32 = 8;
/// Between the cells and the reset column.
const BURN_RESET_GAP: i32 = 12;

/// Width of one gauge cell (tag, gauge, percentage) in a `w`-wide section: the natural width for
/// an arc or ring, and for bars what two cells and the reset column leave.
fn burn_cell_w(style: BurnStyle, w: i32) -> i32 {
    match style {
        BurnStyle::Arc => BURN_TAG_W + 2 * ARC_R + BURN_PCT_GAP + BURN_PCT_W,
        BurnStyle::Ring => BURN_TAG_W + 2 * RING_R + BURN_PCT_GAP + BURN_PCT_W,
        BurnStyle::Bars => {
            ((w - BURN_LABEL_W - BURN_RESET_W - BURN_RESET_GAP - BURN_CELL_GAP) / 2).min(260)
        }
    }
}

/// Width of a bar gauge in a cell of `cell` px.
fn burn_bar_w(cell: i32) -> i32 {
    cell - BURN_TAG_W - BURN_PCT_GAP - BURN_PCT_W
}

// ---------- drawing context ----------

struct Cx<'a> {
    s: Surface,
    f: &'a Fonts,
    targets: Vec<(Rect, Target)>,
}

impl Cx<'_> {
    fn text(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, g: u8) -> i32 {
        self.f.draw(&mut self.s, w, t, px, x, y, g)
    }
    fn right(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, g: u8) {
        self.f.draw_right(&mut self.s, w, t, px, x, y, g)
    }
    fn center(&mut self, w: Weight, t: &str, px: f32, cx: i32, y: i32, g: u8) {
        let tw = self.f.measure(w, t, px);
        self.text(w, t, px, cx - tw / 2, y, g);
    }
    /// Draw `t` ellipsized to `max_w`.
    #[allow(clippy::too_many_arguments)]
    fn fit(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, max_w: i32, g: u8) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.text(w, &t, px, x, y, g);
    }
    #[allow(clippy::too_many_arguments)]
    fn fit_right(&mut self, w: Weight, t: &str, px: f32, x: i32, y: i32, max_w: i32, g: u8) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.right(w, &t, px, x, y, g);
    }
    #[allow(clippy::too_many_arguments)]
    fn fit_center(&mut self, w: Weight, t: &str, px: f32, cx: i32, y: i32, max_w: i32, g: u8) {
        let t = self.f.ellipsize(w, t, px, max_w);
        self.center(w, &t, px, cx, y, g);
    }
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, g: u8) {
        if w > 0 && h > 0 {
            self.s.fill_rect(Rect::new(x, y, w as u32, h as u32), g);
        }
    }
    fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, t: u32, g: u8) {
        if w > 0 && h > 0 {
            frame_rect(&mut self.s, Rect::new(x, y, w as u32, h as u32), t, g);
        }
    }
    fn disk(&mut self, cx: i32, cy: i32, r: i32, g: u8) {
        for dy in -r..=r {
            let hw = ((r * r - dy * dy) as f64).sqrt().round() as i32;
            self.fill(cx - hw, cy + dy, 2 * hw + 1, 1, g);
        }
    }
    fn ring(&mut self, cx: i32, cy: i32, r: i32, t: i32, g: u8) {
        self.disk(cx, cy, r, g);
        self.disk(cx, cy, r - t, 255);
    }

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

    /// Outlined button with a centred label; `target` makes it a hit target.
    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, r: Rect, label: &str, px: f32, target: Option<Target>) {
        self.frame(r.x, r.y, r.w as i32, r.h as i32, 3, INK);
        let tw = self.f.measure(Weight::Bold, label, px);
        self.text(
            Weight::Bold,
            label,
            px,
            r.x + (r.w as i32 - tw) / 2,
            r.y + r.h as i32 / 2 + (px * 0.36) as i32,
            INK,
        );
        if let Some(t) = target {
            self.targets.push((r, t));
        }
    }
}

fn status_line(d: &DeviceStatus, busy: bool) -> String {
    if busy {
        return "Wi-Fi on · refreshing…".to_string();
    }
    let batt = d
        .battery_pct
        .map_or("Battery ?".to_string(), |b| format!("Battery {b}%"));
    let last = d
        .last_refresh
        .as_deref()
        .map_or("never refreshed".to_string(), |t| format!("refreshed {t}"));
    format!("{batt} · Wi-Fi {} · {last}", d.wifi)
}

/// The dashboard in `orientation`. Portrait stacks weather, sun & moon, token burn and the queues;
/// landscape puts the first three in a left column and the queues in a right one. The control row
/// (light, refresh, rotate, Settings, USB) sits along the bottom in both.
pub fn dashboard(fonts: &Fonts, input: &DashboardInput, orientation: Orientation) -> Frame {
    let (fw, fh) = size(orientation);
    let (wi, hi) = (fw as i32, fh as i32);
    let mut c = Cx {
        s: Surface::new(fw, fh, 255),
        f: fonts,
        targets: Vec::new(),
    };
    let mut dynamic = Vec::new();
    let row_y = bottom_row_y(hi);
    let content_bottom = row_y - 26;

    // Bottom row first: its targets win over everything above.
    c.fill(M, row_y - 14, wi - 2 * M, 2, SOFT);
    c.targets
        .extend(strip(&mut c.s, M, row_y, input.light, input.busy));
    c.targets
        .extend(settings_button(&mut c.s, fonts, M + STRIP_W + 14, row_y));
    c.targets.extend(usb_control(
        &mut c.s,
        fonts,
        wi - M - USB_W,
        row_y,
        input.usb,
    ));
    debug_assert!(M + STRIP_W + 14 + SETTINGS_W < wi - M - USB_W);

    // Header: device status line (dynamic), clock (dynamic), date. Stays clear of the exit corner.
    c.fit(
        Weight::Regular,
        &status_line(&input.device, input.busy),
        24.0,
        M,
        44,
        850,
        0x50,
    );
    dynamic.push(status_rect());
    c.text(Weight::Bold, &input.clock, 104.0, M, 150, INK);
    dynamic.push(Rect::new(M - 4, 66, 330, 100));
    let dx = M + 336;
    c.fit(
        Weight::Medium,
        &input.date,
        34.0,
        dx,
        118,
        wi - EXIT_SIZE as i32 - 16 - dx,
        0x20,
    );
    c.targets.push((
        Rect::new(0, 0, (wi - EXIT_SIZE as i32) as u32, HDR_H as u32),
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

    c.text(
        Weight::Regular,
        "Weather data by Open-Meteo.com",
        20.0,
        M,
        hi - 10,
        0x50,
    );
    Frame {
        orientation,
        surface: c.s,
        dynamic,
        targets: c.targets,
        pages: 1,
    }
}

// ---------- weather ----------

fn weather(c: &mut Cx, input: &DashboardInput, r: Rect, wide: bool) {
    c.targets.push((r, Target::Card(CardId::Weather)));
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let Some(fc) = input.weather.value() else {
        let reason = match &input.weather {
            Feed::Missing(Some(m)) => Some(m.as_str()),
            _ => None,
        };
        c.unavailable("weather", reason, x, y + 10, w);
        return;
    };
    let now = fc.now.as_ref();
    let temp = n0(now.and_then(|n| n.temp));
    let tw = c.text(Weight::Bold, &temp, 88.0, x, y + 80, INK);
    let lx = x + tw.max(150) + 16;
    // The days column (portrait) starts at x + 400; the condition text stays left of it.
    let lmax = if wide {
        w - (lx - x)
    } else {
        400 - (lx - x) - 12
    };
    if let Some(l) = now.and_then(|n| n.label.as_deref()) {
        c.fit(Weight::Medium, l, 32.0, lx, y + 52, lmax, INK);
    }
    let mut note = input.weather.note();
    if let (None, Some(f)) = (&note, input.weather.value()) {
        if f.stale {
            note = Some("stale".to_string());
        }
    }
    let loc = fc.location.as_ref().and_then(|l| l.name.clone());
    let sub = match (loc, note) {
        (Some(l), Some(n)) => Some(format!("{l} · {n}")),
        (Some(l), None) => Some(l),
        (None, n) => n,
    };
    if let Some(s) = sub {
        c.fit(Weight::Regular, &s, 22.0, lx, y + 84, lmax, MID);
    }
    // Multi-day row: today and the next four days.
    let (dx, dy, dw) = if wide {
        (x, y + 112, w)
    } else {
        (x + 400, y + 4, w - 400)
    };
    let cw = dw / 5;
    for (i, d) in fc.days.iter().take(5).enumerate() {
        let cx = dx + cw * i as i32 + cw / 2;
        if i > 0 {
            c.fill(dx + cw * i as i32, dy + 4, 2, 100, FAINT);
        }
        let name = weekday(&d.date).unwrap_or_else(|| d.date.get(5..).unwrap_or(&d.date));
        c.center(Weight::Bold, name, 24.0, cx, dy + 28, MID);
        c.fit_center(
            Weight::Medium,
            &format!("{} / {}", n0(d.hi), n0(d.lo)),
            28.0,
            cx,
            dy + 64,
            cw - 8,
            INK,
        );
        c.fit_center(
            Weight::Regular,
            &format!("{} rain", pct0(d.precip_chance)),
            22.0,
            cx,
            dy + 92,
            cw - 8,
            MID,
        );
    }
}

// ---------- sun and moon ----------

/// Moon disc: lit part bright, the rest dark; `waxing` lights the right side.
fn moon_disc(c: &mut Cx, cx: i32, cy: i32, r: i32, illum: f64, waxing: bool) {
    c.disk(cx, cy, r + 3, INK);
    let f = (illum / 100.0).clamp(0.0, 1.0);
    for dy in -r..=r {
        let hw = ((r * r - dy * dy) as f64).sqrt();
        let term = hw * (1.0 - 2.0 * f);
        for dx in -(hw as i32)..=(hw as i32) {
            let x = dx as f64;
            let lit = if waxing { x >= term } else { x <= -term };
            c.fill(cx + dx, cy + dy, 1, 1, if lit { 0xF6 } else { 0x58 });
        }
    }
}

fn sun_moon(c: &mut Cx, input: &DashboardInput, r: Rect, now_min: Option<i32>) {
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let note = match &input.astro {
        Feed::Stale(_) => input.astro.note(),
        _ => None,
    };
    c.section_title(x, y, w, "Sun & moon", note.as_deref());
    let body = Rect::new(x, y + SECTION_TITLE_H, r.w, r.h - SECTION_TITLE_H as u32);
    let (bx, by, bh) = (body.x, body.y, body.h as i32);
    let Some((astro, a)) = input.astro.value().and_then(|a| Some((a, a.today()?))) else {
        let reason = match &input.astro {
            Feed::Missing(Some(m)) => Some(m.as_str()),
            _ => None,
        };
        c.unavailable("sun & moon", reason, bx, by, w);
        return;
    };
    let (wa, wm) = sun_moon_cols(w);
    sun_arc(c, bx, by, wa, bh, a, now_min);
    // `now` for the next-phase lookup: the astro document's day 0 date plus the clock.
    let date = astro.today_date().or_else(|| {
        input
            .weather
            .value()
            .and_then(|f| f.days.first())
            .map(|d| d.date.as_str())
    });
    let now_key = date
        .zip(now_min)
        .and_then(|(d, m)| Some(format!("{}T{}", d.get(..10)?, hm(m))));
    moon_block(c, bx + wa + 24, by, wm, astro, a, now_key.as_deref());
}

fn sun_arc(c: &mut Cx, x: i32, y: i32, w: i32, h: i32, a: &Astronomy, now_min: Option<i32>) {
    let mins = |s: &Option<String>| s.as_deref().and_then(clock_minutes).map(|m| m as i32);
    let (rise, set) = (mins(&a.sunrise), mins(&a.sunset));
    let (Some(rise), Some(set)) = (rise, set) else {
        // Partial data: per-field lines instead of the arc.
        let lines = [
            ("Sunrise", rise),
            ("Sunset", set),
            ("Dawn", mins(&a.civil_dawn)),
            ("Dusk", mins(&a.civil_dusk)),
        ];
        for (i, (l, v)) in lines.iter().enumerate() {
            let t = format!("{l} {}", v.map_or("–".to_string(), hm));
            c.fit(Weight::Medium, &t, 26.0, x, y + 34 + 38 * i as i32, w, INK);
        }
        return;
    };
    let rx = (w / 2 - 34) as f64;
    let cx = x + w / 2;
    let base = y + h - 98;
    let ry = (base - y - 48) as f64;
    c.fill(cx - rx as i32 - 26, base, 2 * rx as i32 + 52, 3, MID);
    let span = (set - rise).max(1) as f64;
    // Progress along the arc: nothing before sunrise, all of it after sunset.
    let prog = now_min.map(|n| ((n - rise) as f64 / span).clamp(0.0, 1.0));
    let in_daylight = now_min.is_some_and(|n| n >= rise && n <= set);
    // Solid (elapsed) part of the arc: none before sunrise, all of it after sunset.
    let solid_to = match (now_min, prog) {
        (Some(n), Some(p)) if n >= rise => p,
        _ => -1.0,
    };
    let pt = |f: f64| -> (i32, i32) {
        (
            cx + (-(PI * f).cos() * rx).round() as i32,
            base - ((PI * f).sin() * ry).round() as i32,
        )
    };
    for i in 0..=240 {
        let f = i as f64 / 240.0;
        let (px, py) = pt(f);
        if f <= solid_to {
            c.fill(px - 3, py - 3, 7, 7, INK);
        } else if i % 5 < 3 {
            c.fill(px - 2, py - 2, 4, 4, MID);
        }
    }
    for ex in [cx - rx as i32, cx + rx as i32] {
        c.ring(ex, base + 1, 11, 5, INK);
    }
    // Solar noon: a tick at the apex.
    let (nx, ny) = pt(0.5);
    c.fill(nx - 1, ny - 24, 3, 18, INK);
    if let Some(n) = mins(&a.solar_noon) {
        c.center(
            Weight::Medium,
            &format!("Noon {}", hm(n)),
            22.0,
            nx,
            ny - 30,
            MID,
        );
    }
    c.center(
        Weight::Regular,
        &format!(
            "{} h {:02} m of daylight",
            (set - rise) / 60,
            (set - rise) % 60
        ),
        22.0,
        cx,
        base - 14,
        MID,
    );
    // "Now" marker only while the sun is up.
    if let (true, Some(n), Some(p)) = (in_daylight, now_min, prog) {
        let (mx, my) = pt(p);
        c.disk(mx, my, 19, 255);
        c.disk(mx, my, 15, INK);
        c.disk(mx, my, 6, 255);
        let t = format!("Now {}", hm(n));
        let tw = c.f.measure(Weight::Bold, &t, 24.0);
        if my <= base - 86 {
            // High on the arc: the label sits under the marker, inside the arc.
            let lx = (mx - tw * 3 / 5).clamp(x, x + w - tw);
            c.text(Weight::Bold, &t, 24.0, lx, my + 46, INK);
        } else if my <= base - 40 {
            // Mid height: beside the marker, on the inner side.
            if mx - 26 - tw >= x && mx > cx {
                c.right(Weight::Bold, &t, 24.0, mx - 26, my + 9, INK);
            } else {
                c.text(Weight::Bold, &t, 24.0, mx + 26, my + 9, INK);
            }
        }
        // Near the horizon the marker stands alone (a label would cross the daylight line).
    }
    let lx = cx - rx as i32 - 11;
    let rr = cx + rx as i32 + 11;
    c.text(Weight::Regular, "Sunrise", 20.0, lx, base + 32, MID);
    c.text(Weight::Bold, &hm(rise), 30.0, lx, base + 64, INK);
    c.right(Weight::Regular, "Sunset", 20.0, rr, base + 32, MID);
    c.right(Weight::Bold, &hm(set), 30.0, rr, base + 64, INK);
    if let Some(d) = mins(&a.civil_dawn) {
        c.text(
            Weight::Regular,
            &format!("Dawn {}", hm(d)),
            22.0,
            lx,
            base + 90,
            MID,
        );
    }
    if let Some(d) = mins(&a.civil_dusk) {
        c.right(
            Weight::Regular,
            &format!("Dusk {}", hm(d)),
            22.0,
            rr,
            base + 90,
            MID,
        );
    }
}

fn moon_block(
    c: &mut Cx,
    x: i32,
    y: i32,
    w: i32,
    astro: &Astro,
    a: &Astronomy,
    now_key: Option<&str>,
) {
    let waxing = moon_waxing(a);
    if let Some(il) = a.moon_illumination {
        moon_disc(c, x + 34, y + 52, 30, il, waxing.unwrap_or(true));
    }
    let name = a.moon_phase.as_deref().map_or("Moon".into(), cap_words);
    c.fit(
        Weight::Bold,
        &name,
        MOON_NAME_PX,
        x + MOON_TEXT_X,
        y + 46,
        w - MOON_TEXT_X,
        INK,
    );
    let lit = a
        .moon_illumination
        .map(|i| format!("{} lit", pct0(Some(i))));
    let dir = waxing.map(|w| if w { "waxing" } else { "waning" });
    let sub = match (lit, dir) {
        (Some(l), Some(d)) => Some(format!("{l} · {d}")),
        (Some(l), None) => Some(l),
        (None, Some(d)) => Some(d.to_string()),
        (None, None) => None,
    };
    if let Some(s) = sub {
        c.fit(
            Weight::Regular,
            &s,
            22.0,
            x + MOON_TEXT_X,
            y + 76,
            w - MOON_TEXT_X,
            MID,
        );
    }
    let t = |s: &Option<String>| {
        s.as_deref()
            .and_then(clock_minutes)
            .map_or("–".to_string(), |m| hm(m as i32))
    };
    c.fit(
        Weight::Medium,
        &format!("Moonrise {}", t(&a.moonrise)),
        24.0,
        x,
        y + 140,
        w,
        INK,
    );
    c.fit(
        Weight::Medium,
        &format!("Moonset {}", t(&a.moonset)),
        24.0,
        x,
        y + 170,
        w,
        INK,
    );
    if let Some(e) = next_moon_event(astro, now_key) {
        let (name, clock) = event_line(e);
        c.fit(Weight::Bold, &name, MOON_EVENT_PX, x, y + 214, w, INK);
        if !clock.is_empty() {
            c.text(Weight::Regular, &clock, 22.0, x, y + 242, MID);
        }
    }
}

// ---------- token burn ----------

/// One gauge cell at `x` (width `cell`): the tag, the gauge in `style`, and the percentage on the
/// row's text baseline `base`. `yy` is the row's top. `light` is the 5h look.
#[allow(clippy::too_many_arguments)]
fn burn_cell(
    c: &mut Cx,
    style: BurnStyle,
    x: i32,
    yy: i32,
    base: i32,
    cell: i32,
    tag: &str,
    pct: f64,
    light: bool,
) {
    let fill = if light { FILL_5H } else { FILL_WEEK };
    let tag_grey = if light { SOFT } else { MID };
    c.text(Weight::Medium, tag, BURN_TAG_PX, x, base, tag_grey);
    let gx = x + BURN_TAG_W;
    let frac = pct / 100.0;
    let gauge_w = match style {
        BurnStyle::Arc => {
            draw_gauge(
                &mut c.s,
                gx + ARC_R,
                base - 1,
                ARC_R,
                ARC_BAND,
                true,
                frac,
                fill,
            );
            2 * ARC_R
        }
        BurnStyle::Ring => {
            draw_gauge(
                &mut c.s,
                gx + RING_R,
                yy + 21,
                RING_R,
                RING_BAND,
                false,
                frac,
                fill,
            );
            2 * RING_R
        }
        BurnStyle::Bars => {
            let bw = burn_bar_w(cell);
            c.frame(gx, base - 18, bw, 20, 2, if light { FILL_5H } else { INK });
            let f = ((bw - 4) as f64 * frac.clamp(0.0, 1.0)) as i32;
            c.fill(gx + 2, base - 16, f, 16, fill);
            bw
        }
    };
    c.right(
        Weight::Bold,
        &format!("{pct:.0}%"),
        BURN_PCT_PX,
        gx + gauge_w + BURN_PCT_GAP + BURN_PCT_W,
        base,
        if light { MID } else { INK },
    );
}

fn burn(c: &mut Cx, input: &DashboardInput, r: Rect) {
    c.targets.push((r, Target::Card(CardId::TokenBurn)));
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let note = match &input.rate_limits {
        Feed::Missing(_) => None,
        rl => rl.note().or_else(|| input.daily.note()),
    };
    let title = match &note {
        Some(n) => format!("Token burn · {n}"),
        None => "Token burn".to_string(),
    };
    let daily = match input.daily.value() {
        Some(d) => {
            let tok = d.total_tokens.map_or("–".to_string(), |t| {
                format!("{:.1}M", t as f64 / 1_000_000.0)
            });
            let cost = d.cost_usd.map_or("–".to_string(), |v| format!("${v:.2}"));
            let calls = d.calls.map_or("–".to_string(), |v| v.to_string());
            format!("Today {tok} tokens · {cost} · {calls} calls")
        }
        None => "Today unavailable".to_string(),
    };
    c.section_title(x, y, w, &title, Some(&daily));
    let Some(rl) = input.rate_limits.value() else {
        let reason = match &input.rate_limits {
            Feed::Missing(Some(m)) => Some(m.as_str()),
            _ => None,
        };
        c.unavailable("token burn", reason, x, y + SECTION_TITLE_H - 6, w);
        return;
    };
    let cell = burn_cell_w(input.burn_style, w);
    let max_rows = ((r.h as i32 - SECTION_TITLE_H) / BURN_ROW_H).max(0) as usize;
    let rows = burn_rows(rl, input.utc_offset);
    let rows = &rows[..rows.len().min(max_rows)];
    // Separators first: a ring may reach across them.
    for i in 1..rows.len() as i32 {
        c.fill(x, y + SECTION_TITLE_H + i * BURN_ROW_H - 6, w, 1, FAINT);
    }
    let mut yy = y + SECTION_TITLE_H;
    for row in rows {
        let base = yy + 34;
        c.fit(
            Weight::Bold,
            &row.label,
            BURN_LABEL_PX,
            x,
            base,
            BURN_LABEL_W - 8,
            INK,
        );
        let sx = x + BURN_LABEL_W;
        if let Some(p) = row.week {
            burn_cell(c, input.burn_style, sx, yy, base, cell, "wk", p, false);
        }
        if let Some(p) = row.five {
            let x5 = sx + cell + BURN_CELL_GAP;
            burn_cell(c, input.burn_style, x5, yy, base, cell, "5h", p, true);
        }
        if let Some(rs) = &row.reset {
            c.fit_right(
                Weight::Regular,
                rs,
                BURN_RESET_PX,
                x + w,
                base,
                BURN_RESET_W,
                MID,
            );
        }
        yy += BURN_ROW_H;
    }
}

// ---------- queues ----------

/// Wrapped title lines (at most `n`, the last ellipsized).
fn wrap_n(f: &Fonts, text: &str, px: f32, w: i32, n: usize) -> Vec<String> {
    let mut l = f.wrap(Weight::Medium, text, px, w);
    if l.len() > n {
        let tail = l[n - 1..].join(" ");
        l.truncate(n - 1);
        l.push(f.ellipsize(Weight::Medium, &tail, px, w));
    }
    l
}

/// One list row at `y`; returns its height (without the separator gap). Draws only when `draw`.
/// `compact` (density 0) is a single title line plus the right-hand value, with no sub line.
fn queue_row(c: &mut Cx, row: &QRow, x: i32, y: i32, w: i32, draw: bool, compact: bool) -> i32 {
    const PX: f32 = 28.0;
    const RP: f32 = 24.0;
    let right = c.f.ellipsize(Weight::Regular, &row.right, RP, 300);
    let rw = c.f.measure(Weight::Regular, &right, RP);
    let lines = wrap_n(
        c.f,
        &row.title,
        PX,
        w - rw - 20,
        if compact { 1 } else { 2 },
    );
    let sub = row.sub.as_ref().filter(|_| !compact);
    let pitch = (PX * 1.24) as i32;
    let asc = (PX * 0.9) as i32;
    let mut h = pitch * lines.len().max(1) as i32;
    if draw {
        for (i, l) in lines.iter().enumerate() {
            c.text(Weight::Medium, l, PX, x, y + pitch * i as i32 + asc, INK);
        }
        c.right(Weight::Regular, &right, RP, x + w, y + asc, MID);
        if let Some(s) = sub {
            c.fit(Weight::Regular, s, 22.0, x, y + h + 20, w, MID);
        }
    }
    if sub.is_some() {
        h += 28;
    }
    h + 8
}

fn queues(c: &mut Cx, input: &DashboardInput, r: Rect) {
    let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
    let sel = input.queue_tab;
    let compact = input.density == 0;
    let counts = tab_counts(input);
    let tw = w / 4;
    for (i, q) in QueueId::ALL.into_iter().enumerate() {
        let tx = x + tw * i as i32;
        let tabw = if i == 3 { x + w - tx } else { tw };
        let on = q == sel;
        if on {
            c.fill(tx, y, tabw, TAB_H, INK);
        }
        let (g, gc) = if on { (255, 255) } else { (INK, MID) };
        c.fit_center(
            Weight::Bold,
            q.label(),
            24.0,
            tx + tabw / 2,
            y + 30,
            tabw - 8,
            g,
        );
        let n = counts[i].map_or("–".to_string(), |n| n.to_string());
        c.center(Weight::Regular, &n, 24.0, tx + tabw / 2, y + 58, gc);
        c.targets.push((
            Rect::new(tx, y, tabw as u32, TAB_H as u32),
            Target::Queue(q),
        ));
    }
    c.frame(x, y, w, TAB_H, 3, INK);

    let rows = queue_rows(input, sel);
    let total = rows.as_ref().map_or(0, Vec::len);
    let top = y + TAB_H + 14;
    let bottom = y + h - QUEUE_FOOT_H;
    let mut yy = top;
    let mut shown = 0;
    if let Some(rows) = &rows {
        for row in rows {
            let used = queue_row(c, row, x + 4, yy, w - 8, false, compact);
            if yy + used > bottom {
                break;
            }
            queue_row(c, row, x + 4, yy, w - 8, true, compact);
            if let Some(t) = &row.target {
                c.targets.push((
                    Rect::new(x, yy - 6, w as u32, (used + 10) as u32),
                    t.clone(),
                ));
            }
            yy += used;
            c.fill(x, yy + 4, w, 1, FAINT);
            yy += 14;
            shown += 1;
        }
    }
    match &rows {
        None => {
            let reason = match &input.reading {
                Feed::Missing(Some(m)) => Some(m.as_str()),
                _ => None,
            };
            c.unavailable("reading queue", reason, x + 4, top, w - 8);
        }
        Some(rows) if rows.is_empty() => {
            c.text(Weight::Regular, "queue empty", 26.0, x + 4, top + 30, MID);
        }
        _ => {}
    }
    // Footer: range, feed note, and the single "open list" affordance.
    let fy = y + h - 20;
    let btn_w = 210;
    let range = if shown == 0 {
        format!("0 of {total}")
    } else {
        format!("1–{shown} of {total}")
    };
    let note = if sel == QueueId::Bookshelf {
        None
    } else {
        input.reading.note()
    };
    let foot = match note {
        Some(n) => format!("{range} · {n}"),
        None => range,
    };
    c.fit(Weight::Medium, &foot, 24.0, x, fy, w - btn_w - 20, MID);
    c.button(
        Rect::new(x + w - btn_w, fy - 40, btn_w as u32, 52),
        "open list ›",
        24.0,
        Some(Target::Queue(sel)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::{RateSource, RateWindow};

    fn win(k: &str, p: f64, r: Option<&str>) -> RateWindow {
        RateWindow {
            window_key: k.into(),
            label: None,
            used_percent: Some(p),
            resets_at: r.map(str::to_string),
        }
    }

    fn entry(id: &str, queue: Option<&str>) -> ReadingEntry {
        ReadingEntry {
            id: id.into(),
            title: id.into(),
            publication: None,
            minutes: None,
            fetched_at: "x".into(),
            rev: None,
            date: None,
            queue: queue.map(str::to_string),
            queues: vec![],
        }
    }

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

    #[test]
    fn queue_entries_group_by_tag_in_index_order() {
        let idx = ReadingIndex {
            items: vec![
                entry("a", Some("today")),
                entry("b", None),
                entry("c", Some("works")),
                entry("d", Some("weird")),
                entry("e", Some("today")),
                entry("f", Some("backlog")),
            ],
        };
        let ids = |q| {
            queue_entries(&idx, q)
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(QueueId::Today), ["a", "e"]);
        assert_eq!(ids(QueueId::Works), ["c"]);
        assert_eq!(ids(QueueId::Backlog), ["b", "d", "f"]);
        assert!(ids(QueueId::Bookshelf).is_empty());
        assert_eq!(queue_count(&idx, QueueId::Backlog), 3);
    }

    #[test]
    fn queue_membership_is_the_set_when_present() {
        let both = |id: &str, q: &[&str]| {
            let mut e = entry(id, q.first().copied());
            e.queues = q.iter().map(|s| s.to_string()).collect();
            e
        };
        let idx = ReadingIndex {
            items: vec![
                both("a", &["today", "works"]),
                both("b", &["works", "backlog"]),
                entry("c", Some("works")),
                // `queues` wins over a stale `queue`; an unknown member counts as Backlog.
                {
                    let mut e = both("d", &["weird"]);
                    e.queue = Some("today".into());
                    e
                },
                both("e", &["today"]),
            ],
        };
        let ids = |q| {
            queue_entries(&idx, q)
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(QueueId::Today), ["a", "e"]);
        assert_eq!(ids(QueueId::Works), ["a", "b", "c"]);
        assert_eq!(ids(QueueId::Backlog), ["b", "d"]);
        for q in [QueueId::Today, QueueId::Works, QueueId::Backlog] {
            assert_eq!(queue_count(&idx, q), ids(q).len(), "{q:?} count = rows");
        }
    }

    #[test]
    fn burn_rows_order_slots_and_resets() {
        let rl = RateLimits {
            sources: vec![
                RateSource {
                    source: "codex-zed".into(),
                    windows: vec![win("secondary_week", 5.0, None)],
                },
                RateSource {
                    source: "codex-b".into(),
                    windows: vec![
                        win("secondary_week", 22.0, None),
                        win("primary_5h", 10.0, Some("2026-11-17T18:30:00Z")),
                    ],
                },
                RateSource {
                    source: "claude".into(),
                    windows: vec![
                        win("primary_5h", 1.0, None),
                        win("week_all", 10.0, Some("2026-11-21T15:59:00Z")),
                        win("week_fable", 0.0, None),
                        win("mystery", 9.0, None),
                    ],
                },
                RateSource {
                    source: "codex-only-unknown".into(),
                    windows: vec![win("mystery", 1.0, None)],
                },
                RateSource {
                    source: "codex-a".into(),
                    windows: vec![
                        win("primary_5h", 72.0, Some("2026-11-17T18:30:00Z")),
                        win("secondary_week", 64.0, Some("2026-11-22T09:12:00Z")),
                    ],
                },
                RateSource {
                    source: "codex-adam".into(),
                    windows: vec![win("primary_5h", 3.0, None)],
                },
            ],
        };
        let rows = burn_rows(&rl, CST);
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Claude",
                "Fable",
                "codex-a",
                "codex-b",
                "codex-adam",
                "codex-zed"
            ]
        );
        // Claude: its weekly reset, local
        assert_eq!((rows[0].week, rows[0].five), (Some(10.0), None));
        assert_eq!(rows[0].reset.as_deref(), Some("Sat 09:59"));
        // Fable has no reset of its own: Claude's weekly one
        assert_eq!(rows[1].reset.as_deref(), Some("Sat 09:59"));
        // Codex: weekly first, 5h second; own weekly reset wins over the 5h reset
        assert_eq!((rows[2].week, rows[2].five), (Some(64.0), Some(72.0)));
        assert_eq!(rows[2].reset.as_deref(), Some("Sun 03:12"));
        // no weekly reset: the 5h reset, local
        assert_eq!((rows[3].week, rows[3].five), (Some(22.0), Some(10.0)));
        assert_eq!(rows[3].reset.as_deref(), Some("Tue 12:30"));
        // no reset anywhere: none; a lone 5h window still makes a row
        assert_eq!(rows[4].reset, None);
        assert_eq!((rows[4].week, rows[4].five), (None, Some(3.0)));
        assert_eq!(rows[5].reset, None);
        // without a Claude weekly window Fable has nothing to fall back on
        let only_fable = RateLimits {
            sources: vec![RateSource {
                source: "claude".into(),
                windows: vec![win("week_fable", 2.0, None)],
            }],
        };
        assert_eq!(burn_rows(&only_fable, 0)[0].reset, None);
    }

    #[test]
    fn moon_helpers() {
        let mut a = Astronomy {
            moon_phase: Some("first-quarter".into()),
            ..Astronomy::default()
        };
        assert_eq!(moon_waxing(&a), Some(true));
        a.moon_phase = Some("waning-crescent".into());
        assert_eq!(moon_waxing(&a), Some(false));
        a.moon_phase = None;
        assert_eq!(moon_waxing(&a), None);
        a.moon_age_days = Some(20.0);
        assert_eq!(moon_waxing(&a), Some(false));
        assert_eq!(cap_words("first-quarter"), "First quarter");

        let astro = Astro {
            moon_events: vec![
                MoonEvent {
                    phase: Some("last-quarter".into()),
                    time: Some("2026-12-01T10:00".into()),
                },
                MoonEvent {
                    phase: Some("new".into()),
                    time: Some("garbage".into()),
                },
                MoonEvent {
                    phase: Some("full".into()),
                    time: Some("2026-11-24T08:54".into()),
                },
            ],
            ..Astro::default()
        };
        let e = next_moon_event(&astro, Some("2026-11-17T15:20")).unwrap();
        assert_eq!(
            event_line(e),
            ("Full moon Tue 24".to_string(), "08:54".to_string())
        );
        let e = next_moon_event(&astro, Some("2026-11-24T09:00")).unwrap();
        assert_eq!(e.phase.as_deref(), Some("last-quarter"));
        assert!(next_moon_event(&astro, Some("2027-01-01T00:00")).is_none());
        assert!(next_moon_event(&astro, None).is_some());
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
