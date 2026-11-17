//! Throwaway design mocks for the dashboard revamp (deleted in WP-3). Writes full-frame PGMs to
//! `runs/spike/datapad-dashboard-revamp/`: three dashboard variants, the reader control bar and the
//! Settings view. Drawn with the public `ui` text helpers and `screen::Surface` primitives only.
#[path = "../tests/common/mod.rs"]
mod common;

use screen::{Rect, Surface};
use std::f64::consts::PI;
use ui::{size, Fonts, Orientation, Weight};
use Weight::{Bold, Medium, Regular};

const INK: u8 = 0x00;
const MID: u8 = 0x60;
const SOFT: u8 = 0xA8;
const FAINT: u8 = 0xDC;
const M: i32 = 40;

// Fixture clock: Tuesday 2026-11-17, 15:20.
const NOW: i32 = 15 * 60 + 20;
const SUNRISE: i32 = 7 * 60 + 4;
const SUNSET: i32 = 18 * 60 + 12;
const NOON: i32 = 12 * 60 + 38;
const DAWN: i32 = 6 * 60 + 41;
const DUSK: i32 = 18 * 60 + 35;
const MOON_ILLUM: f64 = 52.6;

fn hm(m: i32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

struct C<'a> {
    s: Surface,
    f: &'a Fonts,
}

impl<'a> C<'a> {
    fn new(f: &'a Fonts, w: u32, h: u32) -> C<'a> {
        C {
            s: Surface::new(w, h, 255),
            f,
        }
    }
    fn t(&mut self, x: i32, base: i32, text: &str, px: f32, w: Weight, g: u8) -> i32 {
        self.f.draw(&mut self.s, w, text, px, x, base, g)
    }
    fn tr(&mut self, right: i32, base: i32, text: &str, px: f32, w: Weight, g: u8) {
        self.f.draw_right(&mut self.s, w, text, px, right, base, g);
    }
    fn tc(&mut self, cx: i32, base: i32, text: &str, px: f32, w: Weight, g: u8) {
        let tw = self.f.measure(w, text, px);
        self.t(cx - tw / 2, base, text, px, w, g);
    }
    fn mw(&self, text: &str, px: f32, w: Weight) -> i32 {
        self.f.measure(w, text, px)
    }
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, g: u8) {
        if w > 0 && h > 0 {
            self.s.fill_rect(Rect::new(x, y, w as u32, h as u32), g);
        }
    }
    fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, g: u8) {
        self.fill(x, y, w, t, g);
        self.fill(x, y + h - t, w, t, g);
        self.fill(x, y, t, h, g);
        self.fill(x + w - t, y, t, h, g);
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
    /// `text` ellipsized to `max_w`.
    fn fit(&self, text: &str, px: f32, w: Weight, max_w: i32) -> String {
        self.f.ellipsize(w, text, px, max_w)
    }
    /// Wrap to `max_w`, at most `n` lines (the last ellipsized).
    fn wrapn(&self, text: &str, px: f32, w: Weight, max_w: i32, n: usize) -> Vec<String> {
        let mut l = self.f.wrap(w, text, px, max_w);
        if l.len() > n {
            let tail = l[n - 1..].join(" ");
            l.truncate(n - 1);
            l.push(self.f.ellipsize(w, &tail, px, max_w));
        }
        l
    }
}

// ---------- shared widgets ----------

fn gear(c: &mut C, cx: i32, cy: i32, r: i32, g: u8) {
    for k in 0..8 {
        let a = k as f64 * PI / 4.0;
        let (tx, ty) = (
            cx + ((r + 4) as f64 * a.cos()).round() as i32,
            cy + ((r + 4) as f64 * a.sin()).round() as i32,
        );
        c.fill(tx - 4, ty - 4, 8, 8, g);
    }
    c.ring(cx, cy, r + 1, r / 2 + 1, g);
}

/// Outlined button; `disabled` greys it out.
#[allow(clippy::too_many_arguments)]
fn btn(c: &mut C, x: i32, y: i32, w: i32, h: i32, label: &str, px: f32, disabled: bool) {
    let g = if disabled { SOFT } else { INK };
    c.frame(x, y, w, h, 3, g);
    let tw = c.mw(label, px, Bold);
    c.t(
        x + (w - tw) / 2,
        y + h / 2 + (px * 0.36) as i32,
        label,
        px,
        Bold,
        g,
    );
}

/// Segmented control; the selected segment is inverted.
#[allow(clippy::too_many_arguments)]
fn seg(c: &mut C, x: i32, y: i32, w: i32, h: i32, labels: &[&str], sel: usize, px: &[f32]) {
    let n = labels.len() as i32;
    for (i, l) in labels.iter().enumerate() {
        let sx = x + w * i as i32 / n;
        let ex = x + w * (i as i32 + 1) / n;
        let on = i == sel;
        if on {
            c.fill(sx, y, ex - sx, h, INK);
        } else if i > 0 && i - 1 != sel {
            c.fill(sx - 1, y, 2, h, INK);
        }
        let p = px[i];
        let (g, wt) = if on { (255, Bold) } else { (INK, Medium) };
        let tw = c.mw(l, p, wt);
        c.t(
            sx + (ex - sx - tw) / 2,
            y + h / 2 + (p * 0.36) as i32,
            l,
            p,
            wt,
            g,
        );
    }
    c.frame(x, y, w, h, 3, INK);
}

fn section_title(c: &mut C, x: i32, y: i32, w: i32, title: &str) -> i32 {
    c.t(x, y + 22, &title.to_uppercase(), 22.0, Bold, MID);
    c.fill(x, y + 32, w, 2, SOFT);
    38
}

// ---------- header and control row ----------

fn header(c: &mut C, w: i32) {
    let _ = w;
    c.t(M, 108, "15:20", 104.0, Bold, INK);
    c.t(M + 320, 62, "Tuesday, November 17", 34.0, Medium, INK);
    c.t(
        M + 320,
        102,
        "Battery 87% · Wi-Fi off · updated 15:19",
        24.0,
        Regular,
        MID,
    );
}

/// Light segment glyphs, Refresh, Rotate, Settings (gear) and the USB control.
fn controls(c: &mut C, h: i32, w: i32) {
    let y = h - 100;
    let bh = 72;
    c.fill(M, y - 14, w - 2 * M, 2, SOFT);
    // Light: moon, contrast, sun
    let sw = 84;
    for i in 0..3 {
        let (cx, cy) = (M + i * sw + sw / 2, y + bh / 2);
        let on = i == 1;
        let (fg, bg) = if on { (255, INK) } else { (INK, 255) };
        if on {
            c.fill(M + i * sw, y, sw, bh, INK);
        }
        match i {
            0 => {
                c.disk(cx, cy, 17, fg);
                c.disk(cx + 10, cy - 8, 14, bg);
            }
            1 => {
                c.ring(cx, cy, 18, 3, fg);
                c.disk(cx, cy, 14, fg);
                c.fill(cx, cy - 14, 15, 29, bg);
            }
            _ => {
                c.ring(cx, cy, 9, 3, fg);
                for k in 0..8 {
                    let a = k as f64 * PI / 4.0;
                    let (rx, ry) = (
                        cx + (17.0 * a.cos()).round() as i32,
                        cy + (17.0 * a.sin()).round() as i32,
                    );
                    c.fill(rx - 2, ry - 2, 5, 5, fg);
                }
            }
        }
    }
    c.frame(M, y, 3 * sw, bh, 3, INK);
    let x = M + 3 * sw + 14;
    btn(c, x, y, 130, bh, "Refresh", 24.0, false);
    btn(c, x + 142, y, 120, bh, "Rotate", 24.0, false);
    // Settings affordance
    let sx = x + 280;
    c.frame(sx, y, 210, bh, 3, INK);
    gear(c, sx + 40, y + bh / 2, 15, INK);
    c.t(sx + 74, y + bh / 2 + 9, "Settings", 26.0, Bold, INK);
    // USB column control (hand-back button)
    let ux = w - M - 150;
    c.frame(ux, y, 150, bh, 3, INK);
    c.tc(ux + 75, y + 32, "USB", 24.0, Bold, INK);
    c.tc(ux + 75, y + 58, "then replug", 16.0, Regular, MID);
}

// ---------- weather ----------

fn weather(c: &mut C, x: i32, y: i32, w: i32, wide: bool) -> i32 {
    c.t(x, y + 80, "12°", 88.0, Bold, INK);
    c.t(x + 160, y + 52, "Partly cloudy", 32.0, Medium, INK);
    c.t(x + 160, y + 84, "Home · feels like 10°", 22.0, Regular, MID);
    let days = [
        ("Tue", "13°", "4°", "40%"),
        ("Wed", "11°", "3°", "10%"),
        ("Thu", "9°", "1°", "65%"),
        ("Fri", "8°", "0°", "20%"),
        ("Sat", "10°", "2°", "0%"),
    ];
    let (dx, dy, dw) = if wide {
        (x, y + 112, w)
    } else {
        (x + 400, y + 4, w - 400)
    };
    let cw = dw / 5;
    for (i, d) in days.iter().enumerate() {
        let cx = dx + cw * i as i32 + cw / 2;
        if i > 0 {
            c.fill(dx + cw * i as i32, dy + 4, 2, 100, FAINT);
        }
        c.tc(cx, dy + 28, d.0, 24.0, Bold, MID);
        c.tc(
            cx,
            dy + 64,
            &format!("{} / {}", d.1, d.2),
            28.0,
            Medium,
            INK,
        );
        c.tc(cx, dy + 92, &format!("{} rain", d.3), 22.0, Regular, MID);
    }
    if wide {
        150 + 112 - 20
    } else {
        140
    }
}

// ---------- sun and moon ----------

fn moon_disc(c: &mut C, cx: i32, cy: i32, r: i32, illum: f64, waxing: bool) {
    c.disk(cx, cy, r + 3, INK);
    let f = illum / 100.0;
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

/// Sun arc: sunrise/sunset on the horizon, solar noon at the apex, "now" marked.
fn sun_arc(c: &mut C, x: i32, y: i32, w: i32, h: i32) {
    let rx = (w / 2 - 34) as f64;
    let cx = x + w / 2;
    let base = y + h - 98;
    let ry = (base - y - 48) as f64;
    c.fill(cx - rx as i32 - 26, base, 2 * rx as i32 + 52, 3, MID);
    let nowf = (NOW - SUNRISE) as f64 / (SUNSET - SUNRISE) as f64;
    let pt = |f: f64| -> (i32, i32) {
        (
            cx + (-(PI * f).cos() * rx).round() as i32,
            base - ((PI * f).sin() * ry).round() as i32,
        )
    };
    for i in 0..=240 {
        let f = i as f64 / 240.0;
        let (px, py) = pt(f);
        if f <= nowf {
            c.fill(px - 3, py - 3, 7, 7, INK);
        } else if i % 5 < 3 {
            c.fill(px - 2, py - 2, 4, 4, MID);
        }
    }
    for ex in [cx - rx as i32, cx + rx as i32] {
        c.ring(ex, base + 1, 11, 5, INK);
    }
    let (nx, ny) = pt(0.5);
    c.fill(nx - 1, ny - 24, 3, 18, INK);
    c.tc(
        nx,
        ny - 30,
        &format!("Noon {}", hm(NOON)),
        22.0,
        Medium,
        MID,
    );
    c.tc(cx, base - 26, "11 h 08 m of daylight", 22.0, Regular, MID);
    let (mx, my) = pt(nowf);
    c.disk(mx, my, 19, 255);
    c.disk(mx, my, 15, INK);
    c.disk(mx, my, 6, 255);
    c.tr(
        mx - 26,
        my + 9,
        &format!("Now {}", hm(NOW)),
        24.0,
        Bold,
        INK,
    );
    let lx = cx - rx as i32 - 11;
    let rr = cx + rx as i32 + 11;
    c.t(lx, base + 32, "Sunrise", 20.0, Regular, MID);
    c.t(lx, base + 64, &hm(SUNRISE), 30.0, Bold, INK);
    c.t(
        lx,
        base + 90,
        &format!("Dawn {}", hm(DAWN)),
        22.0,
        Regular,
        MID,
    );
    c.tr(rr, base + 32, "Sunset", 20.0, Regular, MID);
    c.tr(rr, base + 64, &hm(SUNSET), 30.0, Bold, INK);
    c.tr(
        rr,
        base + 90,
        &format!("Dusk {}", hm(DUSK)),
        22.0,
        Regular,
        MID,
    );
}

fn moon_block(c: &mut C, x: i32, y: i32, w: i32) {
    let _ = w;
    moon_disc(c, x + 46, y + 56, 40, MOON_ILLUM, true);
    c.t(x + 102, y + 50, "First quarter", 28.0, Bold, INK);
    c.t(x + 102, y + 80, "53% lit · waxing", 22.0, Regular, MID);
    c.t(x, y + 140, "Moonrise 13:28", 24.0, Medium, INK);
    c.t(x, y + 170, "Moonset 00:25", 24.0, Medium, INK);
    c.t(x, y + 214, "Full moon Tue 24", 26.0, Bold, INK);
    c.t(x, y + 242, "08:54", 22.0, Regular, MID);
}

/// Arc + moon side by side; `moon_left` swaps the sides.
fn sunmoon_arc(c: &mut C, x: i32, y: i32, w: i32, h: i32, moon_left: bool) {
    let wa = if w < 800 { w * 54 / 100 } else { w * 58 / 100 };
    let wm = w - wa;
    if moon_left {
        moon_block(c, x + 4, y, wm);
        sun_arc(c, x + wm, y, wa, h);
    } else {
        sun_arc(c, x, y, wa, h);
        moon_block(c, x + wa + 24, y, wm - 24);
    }
}

/// Day-length bar (24 h) with twilight, sunrise/noon/sunset ticks and "now"; moon row beneath.
fn sunmoon_bar(c: &mut C, x: i32, y: i32, w: i32) {
    let px = |m: i32| x + (m as i64 * w as i64 / 1440) as i32;
    let by = y + 44;
    let bh = 26;
    c.fill(x, by, w, bh, 255);
    c.fill(px(DAWN), by, px(DUSK) - px(DAWN), bh, 0xB8);
    c.fill(px(SUNRISE), by, px(SUNSET) - px(SUNRISE), bh, 0x30);
    c.frame(x, by, w, bh, 2, INK);
    for m in [SUNRISE, NOON, SUNSET] {
        c.fill(px(m) - 1, by + bh, 3, 14, INK);
    }
    // now marker: a triangle pointing down onto the bar
    let nx = px(NOW);
    for r in 0..16 {
        c.fill(nx - (16 - r), by - 18 + r, 2 * (16 - r) + 1, 1, INK);
    }
    c.tc(nx, by - 26, &format!("Now {}", hm(NOW)), 24.0, Bold, INK);
    c.t(x, by + bh + 50, "00", 20.0, Regular, SOFT);
    c.tr(x + w, by + bh + 50, "24", 20.0, Regular, SOFT);
    c.tc(
        px(SUNRISE),
        by + bh + 36,
        &format!("Rise {}", hm(SUNRISE)),
        22.0,
        Bold,
        INK,
    );
    c.tc(
        px(NOON),
        by + bh + 36,
        &format!("Noon {}", hm(NOON)),
        22.0,
        Medium,
        MID,
    );
    c.tc(
        px(SUNSET),
        by + bh + 36,
        &format!("Set {}", hm(SUNSET)),
        22.0,
        Bold,
        INK,
    );
    c.t(
        x,
        y + 146,
        &format!(
            "Civil dawn {} · dusk {} · 11 h 08 m of daylight",
            hm(DAWN),
            hm(DUSK)
        ),
        22.0,
        Regular,
        MID,
    );
    let my = y + 196;
    moon_disc(c, x + 38, my, 32, MOON_ILLUM, true);
    c.t(
        x + 90,
        my - 14,
        "First quarter · 53% lit, waxing",
        26.0,
        Bold,
        INK,
    );
    c.t(
        x + 90,
        my + 14,
        "Moonrise 13:28 · Moonset 00:25",
        22.0,
        Regular,
        MID,
    );
    c.t(
        x + 90,
        my + 40,
        "Full moon Tue 24 · 08:54",
        22.0,
        Medium,
        INK,
    );
}

// ---------- token burn ----------

fn pbar(c: &mut C, x: i32, y: i32, w: i32, pct: i32) {
    c.frame(x, y, w, 20, 2, INK);
    c.fill(x + 2, y + 2, (w - 4) * pct / 100, 16, INK);
}

/// One slot: tag, bar, percent. Returns nothing; `w` is the slot width.
fn slot(c: &mut C, x: i32, base: i32, w: i32, tag: &str, pct: i32) {
    c.t(x, base, tag, 22.0, Medium, MID);
    let bx = x + 38;
    let bw = w - 38 - 74;
    pbar(c, bx, base - 18, bw, pct);
    c.tr(x + w, base + 2, &format!("{pct}%"), 28.0, Bold, INK);
}

#[allow(clippy::type_complexity)]
fn burn(c: &mut C, x: i32, y: i32, w: i32) -> i32 {
    let mut yy = y + section_title(c, x, y, w, "Token burn");
    let lw = 172;
    let rest = w - lw;
    let rows: [(&str, Option<(i32, i32)>, i32, Option<&str>); 4] = [
        ("Claude", None, 10, Some("resets Sat 15:59")),
        ("Fable", None, 0, None),
        ("codex-b", Some((10, 22)), 0, None),
        ("codex-a", Some((8, 22)), 0, None),
    ];
    for (i, (label, five, wk, reset)) in rows.iter().enumerate() {
        let base = yy + 34;
        if i > 0 {
            c.fill(x, yy - 6, w, 1, FAINT);
        }
        c.t(x, base, label, 26.0, Bold, INK);
        match five {
            Some((h5, wk)) => {
                let sw = (rest - 24) / 2;
                slot(c, x + lw, base, sw, "5h", *h5);
                slot(c, x + lw + sw + 24, base, sw, "wk", *wk);
            }
            None => match reset {
                Some(r) => {
                    let rw = c.mw(r, 22.0, Regular) + 10;
                    slot(c, x + lw, base, rest - rw - 16, "wk", *wk);
                    c.tr(x + w, base, r, 22.0, Regular, MID);
                }
                None => slot(c, x + lw, base, rest - 16 - 160, "wk", *wk),
            },
        }
        yy += 42;
    }
    38 + 4 * 42
}

// ---------- queues ----------

struct Entry {
    title: &'static str,
    sub: &'static str,
    right: String,
    book: bool,
}

fn e(title: &'static str, sub: &'static str, right: &str) -> Entry {
    Entry {
        title,
        sub,
        right: right.to_string(),
        book: false,
    }
}
fn bk(title: &'static str, author: &'static str, pct: u32) -> Entry {
    Entry {
        title,
        sub: author,
        right: format!("{pct}%"),
        book: true,
    }
}

fn queues() -> Vec<(&'static str, u32, Vec<Entry>)> {
    vec![
        (
            "Today",
            98,
            vec![
                e("The Quiet Collapse of the Open Web Is a Choice, Not an Accident", "Platformer", "7 min"),
                e("What the Rust Borrow Checker Taught Me About Designing Teams", "Hillel Wayne", "12 min"),
                e("A Field Guide to E-Ink Refresh Waveforms and Ghosting", "Dave's Notes", "9 min"),
                e("How Sourdough Starters Spread Across Three Continents", "Aeon", "15 min"),
                e("Small Languages for Large Problems", "Increment", "6 min"),
                e("The Case for Writing Fewer Dashboards", "Honeycomb", "5 min"),
            ],
        ),
        (
            "Works",
            6,
            vec![
                e("Designing Data-Intensive Applications, Chapter 7: Transactions and Isolation Levels", "Kleppmann", "42 min"),
                e("Notes Toward a Theory of Slow Software", "Maggie Appleton", "18 min"),
                e("The Soul of a New Machine, Part Two", "Tracy Kidder", "35 min"),
                e("Postgres Internals: How the Planner Chooses a Join Order", "Citus Blog", "26 min"),
            ],
        ),
        (
            "Backlog",
            994,
            vec![
                e("An Unhurried History of the Interface Between Humans and Clocks", "Long Now", "31 min"),
                e("Why Static Linking Keeps Winning on Small Devices", "Fabien", "11 min"),
                e("Letters from a Lighthouse Keeper on the Orkney Coast", "Granta", "22 min"),
                e("The Economics of Boring Technology, Revisited", "Dan McKinley", "8 min"),
            ],
        ),
        (
            "Bookshelf",
            149,
            vec![
                bk("The Dispossessed", "Ursula K. Le Guin", 64),
                bk("Godel, Escher, Bach: An Eternal Golden Braid", "Douglas Hofstadter", 12),
                bk("A Pattern Language", "Christopher Alexander", 38),
                bk("Piranesi", "Susanna Clarke", 91),
            ],
        ),
    ]
}

/// One list row: wrapped title (max `lines`), right-aligned note, optional sub line. Returns height.
#[allow(clippy::too_many_arguments)]
fn entry(
    c: &mut C,
    x: i32,
    y: i32,
    w: i32,
    en: &Entry,
    px: f32,
    lines: usize,
    sub_line: bool,
) -> i32 {
    let right = if sub_line || !en.book {
        en.right.clone()
    } else {
        format!("{} · {}", en.sub, en.right)
    };
    let rp = px - 4.0;
    let right = c.fit(&right, rp, Regular, 340);
    let rw = c.mw(&right, rp, Regular);
    let ls = c.wrapn(en.title, px, Medium, w - rw - 20, lines);
    let pitch = (px * 1.24) as i32;
    let asc = (px * 0.9) as i32;
    for (i, l) in ls.iter().enumerate() {
        c.t(x, y + pitch * i as i32 + asc, l, px, Medium, INK);
    }
    c.tr(x + w, y + asc, &right, rp, Regular, MID);
    let mut h = pitch * ls.len() as i32;
    if sub_line {
        let s = c.fit(en.sub, 22.0, Regular, w);
        c.t(x, y + h + 20, &s, 22.0, Regular, MID);
        h += 28;
    }
    h + 8
}

/// Variant A: four short lists stacked, each with its count.
fn queues_stacked(c: &mut C, x: i32, y: i32, w: i32, h: i32, land: bool) {
    let q = queues();
    let bh = h / 4;
    let (lines, n) = if land { (2, 2) } else { (1, 2) };
    for (i, (name, count, items)) in q.iter().enumerate() {
        let by = y + bh * i as i32;
        c.t(x, by + 26, name, 28.0, Bold, INK);
        c.tr(x + w, by + 26, &count.to_string(), 28.0, Bold, INK);
        c.fill(x, by + 36, w, 2, INK);
        let mut yy = by + 46;
        for en in items.iter().take(n) {
            yy += entry(c, x, yy, w, en, 28.0, lines, false);
        }
    }
}

/// Variant B: tabs over one list (Today active), paged.
fn queues_tabs(c: &mut C, x: i32, y: i32, w: i32, h: i32) {
    let q = queues();
    let tw = w / 4;
    for (i, (name, count, _)) in q.iter().enumerate() {
        let tx = x + tw * i as i32;
        let on = i == 0;
        if on {
            c.fill(tx, y, tw, 70, INK);
        }
        let g = if on { 255 } else { INK };
        c.tc(tx + tw / 2, y + 30, name, 24.0, Bold, g);
        c.tc(
            tx + tw / 2,
            y + 58,
            &count.to_string(),
            24.0,
            Regular,
            if on { 255 } else { MID },
        );
    }
    c.frame(x, y, w, 70, 3, INK);
    // Sub-title for the active list
    let rows_h = h - 70 - 56;
    let mut yy = y + 70 + 14;
    let mut shown = 0;
    let all = &q[0].2;
    // the fixture has six Today entries; repeat the cycle if more rows fit
    let mut idx = 0;
    while yy + 108 <= y + 70 + rows_h && shown < 12 {
        let en = &all[idx % all.len()];
        let used = entry(c, x + 4, yy, w - 8, en, 28.0, 2, true);
        yy += used;
        c.fill(x, yy + 4, w, 1, FAINT);
        yy += 14;
        idx += 1;
        shown += 1;
    }
    let fy = y + h - 20;
    c.t(x, fy, &format!("1-{shown} of 98"), 24.0, Medium, MID);
    btn(c, x + w - 200, fy - 40, 90, 52, "‹", 36.0, true);
    btn(c, x + w - 100, fy - 40, 100, 52, "›", 36.0, false);
}

/// Variant C: 2x2 tiles with a big count and the top titles of each queue.
fn queues_tiles(c: &mut C, x: i32, y: i32, w: i32, h: i32, land: bool) {
    let q = queues();
    let gap = 16;
    let (tw, th) = ((w - gap) / 2, (h - gap) / 2);
    let (lines, n) = if land { (2, 3) } else { (1, 4) };
    for (i, (name, count, items)) in q.iter().enumerate() {
        let tx = x + (i as i32 % 2) * (tw + gap);
        let ty = y + (i as i32 / 2) * (th + gap);
        c.frame(tx, ty, tw, th, 3, INK);
        c.t(tx + 16, ty + 36, name, 28.0, Bold, INK);
        c.tr(tx + tw - 16, ty + 44, &count.to_string(), 52.0, Bold, INK);
        c.fill(tx + 16, ty + 58, tw - 32, 2, SOFT);
        let mut yy = ty + 72;
        for en in items.iter().take(n) {
            let sub = land;
            let en2 = Entry {
                title: en.title,
                sub: en.sub,
                right: if en.book {
                    en.right.clone()
                } else {
                    String::new()
                },
                book: en.book && land,
            };
            let _ = sub;
            yy += entry(c, tx + 16, yy, tw - 32, &en2, 26.0, lines, land);
        }
    }
}

// ---------- dashboard ----------

fn dashboard(f: &Fonts, variant: char, land: bool) -> Surface {
    let o = if land {
        Orientation::Landscape
    } else {
        Orientation::Portrait
    };
    let (w, h) = size(o);
    let (wi, hi) = (w as i32, h as i32);
    let mut c = C::new(f, w, h);
    header(&mut c, wi);
    controls(&mut c, hi, wi);
    let sm_h = if variant == 'b' { 290 } else { 288 };
    let bottom = hi - 116;
    let (mut y, lx, lw);
    if land {
        lx = M;
        lw = 660;
        y = 140;
        c.fill(M + lw + 20, 150, 2, bottom - 150, SOFT);
    } else {
        lx = M;
        lw = wi - 2 * M;
        y = 140;
    }
    y += weather(&mut c, lx, y, lw, land) + 14;
    match variant {
        'b' => {
            y += section_title(&mut c, lx, y, lw, "Sun & moon");
            sunmoon_bar(&mut c, lx, y, lw);
            y += sm_h - 38 + 14;
        }
        _ => {
            y += section_title(&mut c, lx, y, lw, "Sun & moon");
            sunmoon_arc(&mut c, lx, y, lw, sm_h - 38, variant == 'c');
            y += sm_h - 38 + 14;
        }
    }
    y += burn(&mut c, lx, y, lw) + 14;
    let (qx, qy, qw, qh) = if land {
        (M + lw + 44, 150, wi - (M + lw + 44) - M, bottom - 150)
    } else {
        (M, y, wi - 2 * M, bottom - y)
    };
    match variant {
        'a' => queues_stacked(&mut c, qx, qy, qw, qh, land),
        'b' => queues_tabs(&mut c, qx, qy, qw, qh),
        _ => queues_tiles(&mut c, qx, qy, qw, qh, land),
    }
    c.s
}

// ---------- reader control bar ----------

fn reader(f: &Fonts, land: bool) -> Surface {
    let o = if land {
        Orientation::Landscape
    } else {
        Orientation::Portrait
    };
    let item = common::item(
        "The Quiet Collapse of the Open Web Is a Choice, Not an Accident",
        30,
    );
    let frame = ui::ItemLayout::new(f, &item, o, &|_| None).page_frame(f, 1, false);
    let pages = frame.pages;
    let (w, h) = (frame.surface.width() as i32, frame.surface.height() as i32);
    let mut c = C {
        s: frame.surface,
        f,
    };
    // Top row: Back, title with queue position, Mark read (beside the exit corner).
    c.fill(0, 0, w, 156, 255);
    btn(&mut c, M, 40, 200, 80, "‹ Back", 32.0, false);
    let mark_x = w - 160 - 16 - 220;
    btn(&mut c, mark_x, 40, 220, 80, "Mark read", 28.0, false);
    let tx = M + 230;
    let t = c.fit(
        "The Quiet Collapse of the Open Web Is a Choice, Not an Accident",
        26.0,
        Medium,
        mark_x - 16 - tx,
    );
    c.t(tx, 76, &t, 26.0, Medium, INK);
    let pos = if land {
        "Today · item 98 of 98"
    } else {
        "Today · item 1 of 98"
    };
    c.t(tx, 108, pos, 22.0, Regular, MID);
    // Bottom bar: Prev item, Settings, page indicator, Next item.
    let by = h - 108;
    c.fill(0, by, w, 108, 255);
    c.fill(M, by, w - 2 * M, 2, SOFT);
    let (y, bh) = (by + 16, 76);
    btn(&mut c, M, y, 230, bh, "‹ Prev item", 26.0, !land);
    c.frame(M + 250, y, 200, bh, 3, INK);
    gear(&mut c, M + 250 + 38, y + bh / 2, 14, INK);
    c.t(M + 250 + 70, y + bh / 2 + 9, "Settings", 26.0, Bold, INK);
    c.tc(
        w / 2 + 60,
        y + bh / 2 + 10,
        &format!("2 / {pages}"),
        30.0,
        Medium,
        INK,
    );
    btn(&mut c, w - M - 230, y, 230, bh, "Next item ›", 26.0, land);
    c.s
}

// ---------- settings ----------

#[allow(clippy::type_complexity)]
fn settings(f: &Fonts) -> Surface {
    let (w, h) = size(Orientation::Portrait);
    let mut c = C::new(f, w, h);
    let wi = w as i32;
    btn(&mut c, M, 40, 200, 80, "‹ Back", 32.0, false);
    c.t(M + 240, 98, "Settings", 46.0, Bold, INK);
    let rows: [(&str, &str, Vec<&str>, Vec<f32>, usize); 8] = [
        (
            "Away mode",
            "",
            vec!["None", "Gallery", "Quote", "Both", "Mixed"],
            vec![26.0; 5],
            3,
        ),
        (
            "Light",
            "",
            vec!["Moon", "Contrast", "Sun"],
            vec![28.0; 3],
            1,
        ),
        (
            "Orientation",
            "",
            vec!["Portrait", "Landscape"],
            vec![28.0; 2],
            0,
        ),
        (
            "Reader text size",
            "",
            vec!["Small", "Medium", "Large"],
            vec![24.0, 30.0, 38.0],
            1,
        ),
        (
            "Dashboard list density",
            "",
            vec!["Compact", "Comfortable"],
            vec![28.0; 2],
            1,
        ),
        (
            "Refresh interval",
            "",
            vec!["15 min", "30 min", "60 min"],
            vec![28.0; 3],
            1,
        ),
        (
            "Suspend while away",
            "",
            vec!["Off", "On"],
            vec![28.0; 2],
            1,
        ),
        (
            "USB mode",
            "applies at next launch",
            vec!["Button", "Handback"],
            vec![28.0; 2],
            0,
        ),
    ];
    let mut y = 176;
    for (label, note, labels, px, sel) in rows.iter() {
        c.t(M, y + 28, label, 28.0, Bold, INK);
        if !note.is_empty() {
            c.tr(wi - M, y + 28, note, 24.0, Regular, MID);
        }
        seg(&mut c, M, y + 42, wi - 2 * M, 72, labels, *sel, px);
        y += 140;
    }
    c.t(
        M,
        y + 24,
        "Changes save at once; USB mode applies at the next launch.",
        22.0,
        Regular,
        MID,
    );
    c.s
}

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runs/spike/datapad-dashboard-revamp");
    std::fs::create_dir_all(&dir).expect("create output dir");
    let f = Fonts::embedded();
    let mut out: Vec<(String, Surface)> = Vec::new();
    for v in ['a', 'b', 'c'] {
        for (land, name) in [(false, "portrait"), (true, "landscape")] {
            out.push((format!("dash-{v}-{name}.pgm"), dashboard(&f, v, land)));
        }
    }
    out.push(("reader-bar-portrait.pgm".into(), reader(&f, false)));
    out.push(("reader-bar-landscape.pgm".into(), reader(&f, true)));
    out.push(("settings-portrait.pgm".into(), settings(&f)));
    for (name, s) in out {
        let p = dir.join(&name);
        s.write_pgm(&p).expect("write pgm");
        println!("wrote {}", p.display());
    }
}
