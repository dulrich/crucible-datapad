//! Cards dashboard (layout follows `references/spikes/2026-11-12-cards`).

use crate::controls::{
    mode_strip, refresh_rect, strip, usb_control, MODE_W, STRIP_H, STRIP_W, USB_W,
};
use crate::text::{Fonts, Weight};
use crate::{frame_rect, size, CardId, Feed, Frame, Orientation, Target, EXIT_SIZE};
use feeds::models::{Daily, FleetSummary, Forecast, NameList, RateLimits, ReadingIndex, Status};
use screen::{Rect, Surface};

const M: i32 = 40;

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
    pub rate_limits: Feed<RateLimits>,
    pub daily: Feed<Daily>,
    pub status: Feed<Status>,
    /// Exporter `/fleet.json` summary, drawn under the host lines of the fleet card.
    pub fleet: Feed<FleetSummary>,
    pub reading: Feed<ReadingIndex>,
    /// Active light segment (0 Moon, 1 Contrast, 2 Sun).
    pub light: u8,
    /// Active away-mode segment (0 none, 1 gallery, 2 quote, 3 gallery+quote, 4 mixed).
    pub away_mode: u8,
    /// A refresh is running: the refresh segment is drawn filled and the status line reads
    /// `Wi-Fi on · refreshing…`. Only pixels inside [`busy_rects`] differ from the idle frame.
    pub busy: bool,
    /// USB control beside the away-mode control (hidden, replug hint or button).
    pub usb: UsbControl,
}

const STRIP_Y: i32 = 172;
/// Top of the away-mode control: just under the status line, ending where the exit corner ends.
const MODE_Y: i32 = 160 - STRIP_H;

fn status_rect() -> Rect {
    Rect::new(M, 14, 850, 40)
}

fn strip_x(width: i32) -> i32 {
    width - M - STRIP_W
}

/// The rects of a dashboard frame in `orientation` whose pixels change with `DashboardInput::busy`:
/// `[status line, refresh segment]`. A device partial (DU) update of exactly these shows the busy state.
pub fn busy_rects(orientation: Orientation) -> [Rect; 2] {
    let (fw, _) = size(orientation);
    [status_rect(), refresh_rect(strip_x(fw as i32), STRIP_Y)]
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

    /// Card frame, title and (optional) status note; registers the hit target.
    fn card(&mut self, id: CardId, title: &str, r: Rect, note: Option<&str>) {
        frame_rect(&mut self.s, r, 3, 0);
        self.text(
            Weight::Bold,
            &title.to_uppercase(),
            26.0,
            r.x + 24,
            r.y + 44,
            0x40,
        );
        if let Some(n) = note {
            self.fit_right(
                Weight::Medium,
                n,
                24.0,
                r.x + r.w as i32 - 24,
                r.y + 44,
                r.w as i32 / 2,
                0x30,
            );
        }
        self.targets.push((r, Target::Card(id)));
    }

    fn unavailable(&mut self, f: &Feed<impl Sized>, r: Rect) {
        let cy = r.y + r.h as i32 / 2 + 14;
        let t = "unavailable";
        let w = self.f.measure(Weight::Bold, t, 40.0);
        self.text(Weight::Bold, t, 40.0, r.x + (r.w as i32 - w) / 2, cy, 0x50);
        if let Feed::Missing(Some(reason)) = f {
            let mw = r.w as i32 - 48;
            let t = self.f.ellipsize(Weight::Regular, reason, 24.0, mw);
            let w = self.f.measure(Weight::Regular, &t, 24.0);
            self.text(
                Weight::Regular,
                &t,
                24.0,
                r.x + (r.w as i32 - w) / 2,
                cy + 40,
                0x70,
            );
        }
    }

    fn bar(&mut self, label: &str, reset: &str, pct: f64, x: i32, y: i32, w: i32) {
        self.fit(Weight::Medium, label, 28.0, x, y + 28, 200, 0);
        if !reset.is_empty() {
            let t = format!("resets {reset}");
            self.fit(Weight::Regular, &t, 20.0, x + 205, y + 26, 135, 0x50);
        }
        let bx = x + 345;
        let bw = w - 345 - 110;
        frame_rect(&mut self.s, Rect::new(bx, y + 4, bw as u32, 30), 2, 0);
        let fill = ((bw - 8) as f64 * (pct / 100.0).clamp(0.0, 1.0)) as u32;
        self.s.fill_rect(Rect::new(bx + 4, y + 8, fill, 22), 0x50);
        self.right(Weight::Bold, &format!("{pct:.0}%"), 28.0, x + w, y + 28, 0);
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

fn moon_words(key: &str) -> String {
    key.replace('-', " ")
}

/// The cards dashboard in `orientation`. Portrait stacks the cards; landscape lays them out in two
/// columns under the same header. The control strip sits at the header's right, below the exit corner.
pub fn dashboard(fonts: &Fonts, input: &DashboardInput, orientation: Orientation) -> Frame {
    let (fw, fh) = size(orientation);
    let (wi, hi) = (fw as i32, fh as i32);
    let mut c = Cx {
        s: Surface::new(fw, fh, 255),
        f: fonts,
        targets: Vec::new(),
    };
    let mut dynamic = Vec::new();
    let (x, w) = (M, wi - 2 * M);
    let strip_x = strip_x(wi);

    // Control strip first: its targets win over the clock card (first match).
    c.targets
        .extend(strip(&mut c.s, strip_x, STRIP_Y, input.light, input.busy));
    // The away-mode control sits in the header's free corner: right-aligned just left of the exit
    // corner, between the status line (ends y 54) and the strip, so no card has to move.
    let mode_x = wi - EXIT_SIZE as i32 - 8 - MODE_W;
    c.targets
        .extend(mode_strip(&mut c.s, fonts, mode_x, MODE_Y, input.away_mode));
    // The USB control takes the column just left of the away-mode control (the clock's right margin).
    let usb_x = mode_x - 8 - USB_W;
    c.targets
        .extend(usb_control(&mut c.s, fonts, usb_x, MODE_Y, input.usb));

    // Header: device status line (dynamic), clock (dynamic), date. Stays clear of the exit corner.
    let status_rect = status_rect();
    c.fit(
        Weight::Regular,
        &status_line(&input.device, input.busy),
        24.0,
        M,
        44,
        850,
        0x50,
    );
    dynamic.push(status_rect);
    c.text(Weight::Bold, &input.clock, 150.0, M, 190, 0);
    // Narrowed from 620 so it stays clear of the (wider) control strip.
    // With the USB control showing, the clock rect stops short of its column (the widest clock ends at x 495).
    let clock_w = if input.usb == UsbControl::Hidden {
        530
    } else {
        usb_x - 8 - (M - 4)
    };
    dynamic.push(Rect::new(M - 4, 70, clock_w as u32, 130));
    c.fit(
        Weight::Medium,
        &input.date,
        44.0,
        M + 8,
        250,
        strip_x - 16 - (M + 8),
        0x20,
    );
    c.targets.push((
        Rect::new(0, 0, (strip_x - 8) as u32, 290),
        Target::Card(CardId::Clock),
    ));

    match orientation {
        Orientation::Portrait => {
            weather_card(&mut c, input, Rect::new(x, 290, w as u32, 470));
            burn_card(&mut c, input, Rect::new(x, 790, w as u32, 360));
            let hw = ((w - 24) / 2) as u32;
            fleet_card(
                &mut c,
                &input.status,
                &input.fleet,
                Rect::new(x, 1180, hw, 210),
            );
            reading_card(
                &mut c,
                &input.reading,
                Rect::new(x + hw as i32 + 24, 1180, hw, 210),
            );
        }
        Orientation::Landscape => {
            let lw = (w - 24) / 2 - 8;
            let rx = x + lw + 24;
            let rw = (wi - M - rx) as u32;
            weather_card(&mut c, input, Rect::new(x, 290, lw as u32, 470));
            fleet_card(
                &mut c,
                &input.status,
                &input.fleet,
                Rect::new(x, 784, lw as u32, 226),
            );
            burn_card(&mut c, input, Rect::new(rx, 290, rw, 360));
            reading_card(&mut c, &input.reading, Rect::new(rx, 674, rw, 336));
        }
    }

    c.text(
        Weight::Regular,
        "Weather data by Open-Meteo.com",
        22.0,
        M,
        hi - 22,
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

fn weather_card(c: &mut Cx, input: &DashboardInput, r: Rect) {
    let mut note = input.weather.note();
    if let (None, Some(f)) = (&note, input.weather.value()) {
        if f.stale {
            note = Some("stale".to_string());
        }
    }
    let loc = input
        .weather
        .value()
        .and_then(|f| f.location.as_ref())
        .and_then(|l| l.name.clone());
    let title_note = match (&loc, &note) {
        (Some(l), Some(n)) => Some(format!("{l} · {n}")),
        (Some(l), None) => Some(l.clone()),
        (None, n) => n.clone(),
    };
    c.card(CardId::Weather, "Weather", r, title_note.as_deref());
    let Some(fc) = input.weather.value() else {
        c.unavailable(&input.weather, r);
        return;
    };
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let rx = x + w - 24;
    let now = fc.now.as_ref();
    c.text(
        Weight::Bold,
        &n0(now.and_then(|n| n.temp)),
        120.0,
        x + 24,
        y + 180,
        0,
    );
    if let Some(l) = now.and_then(|n| n.label.as_deref()) {
        c.fit(Weight::Medium, l, 36.0, x + 28, y + 230, w / 2 - 60, 0);
    }
    if let Some(d0) = fc.days.first() {
        c.right(
            Weight::Medium,
            &format!("H {}  L {}", n0(d0.hi), n0(d0.lo)),
            34.0,
            rx,
            y + 100,
            0,
        );
        c.right(
            Weight::Regular,
            &format!("Rain {}", pct0(d0.precip_chance)),
            30.0,
            rx,
            y + 145,
            0x20,
        );
        let rise = d0.sunrise.as_deref().map_or("–", short_time);
        let set = d0.sunset.as_deref().map_or("–", short_time);
        c.right(
            Weight::Regular,
            &format!("Sun {rise}–{set}"),
            30.0,
            rx,
            y + 190,
            0x20,
        );
    }
    if let Some(m) = &fc.moon {
        let phase = m.phase.as_deref().map(moon_words).unwrap_or_default();
        let il = m.illumination.map_or(String::new(), |i| pct0(Some(i)));
        // Right half only, so a narrow (landscape) card never collides with the condition label.
        c.fit_right(
            Weight::Regular,
            format!("Moon {phase} {il}").trim_end(),
            30.0,
            rx,
            y + 235,
            w / 2 - 24,
            0x20,
        );
    }
    // Hourly strip.
    c.s.fill_rect(Rect::new(x + 24, y + 262, (w - 48) as u32, 2), 0x90);
    let hours: Vec<_> = fc.hours.iter().step_by(4).take(6).collect();
    let cw = (w - 48) / hours.len().max(1) as i32;
    for (i, h) in hours.iter().enumerate() {
        let cx = x + 24 + i as i32 * cw;
        c.text(
            Weight::Regular,
            h.time.get(11..16).unwrap_or("?"),
            26.0,
            cx + 10,
            y + 302,
            0x30,
        );
        c.text(Weight::Bold, &n0(h.temp), 38.0, cx + 10, y + 346, 0);
    }
    // Daily strip.
    c.s.fill_rect(Rect::new(x + 24, y + 366, (w - 48) as u32, 2), 0x90);
    let dw = (w - 48) / 4;
    for (i, d) in fc.days.iter().skip(1).take(4).enumerate() {
        let cx = x + 24 + i as i32 * dw;
        c.text(
            Weight::Medium,
            d.date.get(5..).unwrap_or(&d.date),
            26.0,
            cx + 10,
            y + 404,
            0x30,
        );
        let t = format!("{}/{}  {}", n0(d.hi), n0(d.lo), pct0(d.precip_chance));
        c.fit(Weight::Regular, &t, 28.0, cx + 10, y + 446, dw - 12, 0);
    }
}

fn window_label(source: &str, key: &str, label: Option<&str>) -> String {
    let short = match key {
        "week_all" | "secondary_week" => "week",
        "week_fable" => "week fable",
        "primary_5h" => "5h",
        k => label.unwrap_or(k),
    };
    format!("{source} {short}")
}

fn burn_card(c: &mut Cx, input: &DashboardInput, r: Rect) {
    // A missing rate-limits feed already says so in the card body.
    let note = match &input.rate_limits {
        Feed::Missing(_) => None,
        rl => rl.note().or_else(|| input.daily.note()),
    };
    c.card(CardId::TokenBurn, "Token burn", r, note.as_deref());
    let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
    match input.rate_limits.value() {
        Some(rl) => {
            let mut row = y + 70;
            'outer: for src in &rl.sources {
                for win in &src.windows {
                    if row + 46 > y + h - 60 {
                        break 'outer;
                    }
                    let label = window_label(&src.source, &win.window_key, win.label.as_deref());
                    let reset = win.resets_at.as_deref().map_or("", short_time);
                    c.bar(
                        &label,
                        reset,
                        win.used_percent.unwrap_or(0.0),
                        x + 24,
                        row,
                        w - 48,
                    );
                    row += 46;
                }
            }
        }
        None => c.unavailable(&input.rate_limits, Rect::new(x, y, r.w, r.h - 60)),
    }
    let line = match input.daily.value() {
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
    c.fit(Weight::Bold, &line, 32.0, x + 24, y + h - 30, w - 48, 0);
}

/// `"a, b +3"`: the carried names, plus how many more the exporter counted.
fn names(l: &NameList) -> String {
    let mut t = l.names.join(", ");
    let more = (l.count as usize).saturating_sub(l.names.len());
    if more > 0 {
        t.push_str(&format!(" +{more}"));
    }
    t
}

/// Summary lines of the fleet card (most important first).
fn fleet_lines(fs: &FleetSummary) -> Vec<(Weight, String, u8)> {
    let plural = |n: u32| if n == 1 { "" } else { "s" };
    let mut v = vec![(
        Weight::Medium,
        format!(
            "{}/{} containers up · {} vuln surface{}",
            fs.running,
            fs.total,
            fs.vuln_surfaces,
            plural(fs.vuln_surfaces)
        ),
        0,
    )];
    if fs.unhealthy.count > 0 {
        v.push((
            Weight::Bold,
            format!("Unhealthy: {}", names(&fs.unhealthy)),
            0x20,
        ));
    }
    if fs.behind.count > 0 {
        v.push((
            Weight::Regular,
            format!("Behind: {}", names(&fs.behind)),
            0x20,
        ));
    }
    if fs.tools_behind.count > 0 {
        v.push((
            Weight::Regular,
            format!("Tools behind: {}", names(&fs.tools_behind)),
            0x20,
        ));
    }
    if v.len() == 1 {
        v.push((Weight::Regular, "nothing behind".into(), 0x50));
    }
    v
}

/// Fleet card title note: the host status note wins; otherwise a stale fleet summary says so
/// (a missing summary already reads "fleet summary unavailable" in the body).
fn fleet_note(feed: &Feed<Status>, fleet: &Feed<FleetSummary>) -> Option<String> {
    feed.note().or_else(|| match fleet {
        Feed::Stale(_) => fleet.note(),
        _ => None,
    })
}

fn fleet_card(c: &mut Cx, feed: &Feed<Status>, fleet: &Feed<FleetSummary>, r: Rect) {
    c.card(
        CardId::Fleet,
        "Fleet",
        r,
        fleet_note(feed, fleet).as_deref(),
    );
    let (x, y, w, h) = (r.x + 24, r.y, r.w as i32 - 48, r.h as i32);
    let mut row = y + 80;
    match feed.value() {
        Some(st) => {
            // two host rows at most, so the summary lines below always fit the card
            let max = if st.hosts.len() > 2 { 1 } else { 2 };
            for host in st.hosts.iter().take(max) {
                let t = format!(
                    "{} {} · {} svc",
                    if host.ok { "OK" } else { "DOWN" },
                    host.host_id,
                    host.services.len()
                );
                let g = if host.ok { 0 } else { 0x20 };
                let wt = if host.ok {
                    Weight::Medium
                } else {
                    Weight::Bold
                };
                c.fit(wt, &t, 28.0, x, row, w, g);
                row += 30;
            }
            if st.hosts.len() > max {
                c.text(
                    Weight::Regular,
                    &format!("+{} more hosts", st.hosts.len() - max),
                    24.0,
                    x,
                    row,
                    0x50,
                );
                row += 30;
            }
            if st.hosts.is_empty() {
                c.text(Weight::Regular, "no hosts reported", 26.0, x, row, 0x50);
                row += 30;
            }
        }
        None => {
            let t = match feed {
                Feed::Missing(Some(reason)) => format!("hosts unavailable · {reason}"),
                _ => "hosts unavailable".to_string(),
            };
            c.fit(Weight::Regular, &t, 24.0, x, row, w, 0x50);
            row += 30;
        }
    }
    row += 2;
    let bottom = y + h - 16; // last baseline: descenders stay clear of the border band
    match fleet.value() {
        Some(fs) => {
            for (wt, t, g) in fleet_lines(fs) {
                if row > bottom {
                    break;
                }
                c.fit(wt, &t, 24.0, x, row, w, g);
                row += 26;
            }
        }
        None => c.fit(
            Weight::Regular,
            "fleet summary unavailable",
            22.0,
            x,
            row,
            w,
            0x60,
        ),
    }
}

fn reading_card(c: &mut Cx, feed: &Feed<ReadingIndex>, r: Rect) {
    c.card(CardId::Reading, "Reading queue", r, feed.note().as_deref());
    let (x, y, w) = (r.x + 24, r.y, r.w as i32 - 48);
    match feed.value() {
        Some(ri) => {
            let mins: u32 = ri.items.iter().filter_map(|i| i.minutes).sum();
            c.fit(
                Weight::Bold,
                &format!("{} unread · {mins} min", ri.items.len()),
                32.0,
                x,
                y + 96,
                w,
                0,
            );
            match ri.items.first() {
                Some(i) => {
                    let t = format!("Next: {}", i.title);
                    let lines = c.f.wrap(Weight::Regular, &t, 26.0, w);
                    for (k, l) in lines.iter().take(2).enumerate() {
                        let l = if k == 1 && lines.len() > 2 {
                            c.f.ellipsize(Weight::Regular, &format!("{l} …"), 26.0, w)
                        } else {
                            l.clone()
                        };
                        c.text(Weight::Regular, &l, 26.0, x, y + 138 + 34 * k as i32, 0x20);
                    }
                }
                None => {
                    c.text(Weight::Regular, "queue empty", 26.0, x, y + 138, 0x50);
                }
            }
        }
        None => c.unavailable(feed, r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::cache::Cached;

    fn c<T>(value: T, age_secs: u64) -> Cached<T> {
        Cached {
            value,
            fetched_at: 0,
            age_secs,
        }
    }

    #[test]
    fn fleet_note_falls_back_to_stale_summary() {
        let st = || Feed::Fresh(c(Status { hosts: vec![] }, 0));
        let fresh = Feed::Fresh(c(FleetSummary::default(), 0));
        let stale = Feed::Stale(c(FleetSummary::default(), 7200));
        let missing: Feed<FleetSummary> = Feed::Missing(None);
        assert_eq!(fleet_note(&st(), &fresh), None);
        assert_eq!(fleet_note(&st(), &stale).as_deref(), Some("stale · 2 h"));
        assert_eq!(fleet_note(&st(), &missing), None, "body says unavailable");
        let st_stale = Feed::Stale(c(Status { hosts: vec![] }, 3600));
        assert_eq!(
            fleet_note(&st_stale, &stale).as_deref(),
            Some("stale · 1 h"),
            "host status note wins"
        );
    }
}
