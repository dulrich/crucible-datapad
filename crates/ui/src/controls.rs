//! Control strip: the Moon / Contrast / Sun light segments (after the N1 Console surround control,
//! lucide icons drawn procedurally) plus a rotate toggle. Pure drawing + hit targets.

use crate::dashboard::UsbControl;
use crate::text::{Fonts, Weight};
use crate::{frame_rect, Target};
use screen::{Rect, Surface};

/// Number of light segments (Moon, Contrast, Sun).
pub const LIGHT_SEGMENTS: u8 = 3;
/// Width of one light segment of the top strip's cluster.
const SEG_W: i32 = 84;
/// Height of the away-mode control.
pub(crate) const STRIP_H: i32 = 100;

/// The dashboard strip's Refresh button in a `width`-wide frame: one strip button left of the
/// light cluster, the only button pixels that change with `busy`.
pub(crate) fn refresh_rect(width: i32) -> Rect {
    Rect::new(
        refresh_x(width),
        STRIP_BTN_Y,
        STRIP_BTN as u32,
        STRIP_BTN as u32,
    )
}

/// Left edge of the dashboard strip's Refresh button.
pub(crate) fn refresh_x(width: i32) -> i32 {
    cluster_x(width) - STRIP_GAP - STRIP_BTN
}

/// Left edge of the dashboard strip's USB control (left of Refresh).
pub(crate) fn usb_x(width: i32) -> i32 {
    refresh_x(width) - STRIP_GAP - USB_W
}

/// Left edge of the dashboard strip's search button (left of the USB slot, which is reserved
/// whether or not the control is drawn).
pub(crate) fn search_x(width: i32) -> i32 {
    usb_x(width) - STRIP_GAP - STRIP_BTN
}

/// The dashboard strip's search (magnifier) button in a `width`-wide frame: `Target::Search`.
pub(crate) fn search_button(s: &mut Surface, width: i32) -> Vec<(Rect, Target)> {
    let r = Rect::new(
        search_x(width),
        STRIP_BTN_Y,
        STRIP_BTN as u32,
        STRIP_BTN as u32,
    );
    outlined(s, r);
    icon_search(s, r.x + STRIP_BTN / 2, STRIP_BTN_Y + STRIP_BTN / 2);
    vec![(r, Target::Search)]
}

/// Horizontal span fill of a disk centred at (cx, cy); `min_x` clips spans on the left.
pub(crate) fn disk(s: &mut Surface, cx: i32, cy: i32, r: i32, min_x: i32, g: u8) {
    for dy in -r..=r {
        let hw = (((r * r - dy * dy) as f64).sqrt()).round() as i32;
        let x0 = (cx - hw).max(min_x);
        let x1 = cx + hw;
        if x1 >= x0 {
            s.fill_rect(Rect::new(x0, cy + dy, (x1 - x0 + 1) as u32, 1), g);
        }
    }
}

pub(crate) fn ring(s: &mut Surface, cx: i32, cy: i32, r: i32, t: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, r, i32::MIN, fg);
    disk(s, cx, cy, r - t, i32::MIN, bg);
}

fn moon(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, 17, i32::MIN, fg);
    disk(s, cx + 10, cy - 8, 14, i32::MIN, bg);
}

fn contrast(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    ring(s, cx, cy, 18, 3, fg, bg);
    disk(s, cx, cy, 15, cx, fg);
}

fn sun(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    ring(s, cx, cy, 9, 3, fg, bg);
    // Axis rays.
    s.fill_rect(Rect::new(cx - 1, cy - 20, 3, 7), fg);
    s.fill_rect(Rect::new(cx - 1, cy + 14, 3, 7), fg);
    s.fill_rect(Rect::new(cx - 20, cy - 1, 7, 3), fg);
    s.fill_rect(Rect::new(cx + 14, cy - 1, 7, 3), fg);
    // Diagonal rays as stepped 3 px squares.
    for k in 10..15 {
        for (sx, sy) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            s.fill_rect(Rect::new(cx + sx * k - 1, cy + sy * k - 1, 3, 3), fg);
        }
    }
}

/// Filled triangle (bounding-box scan, edge-function test).
pub(crate) fn tri(s: &mut Surface, p: [(i32, i32); 3], g: u8) {
    let edge = |a: (i32, i32), b: (i32, i32), c: (i32, i32)| {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let x0 = p.iter().map(|q| q.0).min().unwrap_or(0);
    let x1 = p.iter().map(|q| q.0).max().unwrap_or(0);
    let y0 = p.iter().map(|q| q.1).min().unwrap_or(0);
    let y1 = p.iter().map(|q| q.1).max().unwrap_or(0);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let c = (x, y);
            let (a, b, d) = (
                edge(p[0], p[1], c),
                edge(p[1], p[2], c),
                edge(p[2], p[0], c),
            );
            if (a >= 0 && b >= 0 && d >= 0) || (a <= 0 && b <= 0 && d <= 0) {
                s.fill_rect(Rect::new(x, y, 1, 1), g);
            }
        }
    }
}

/// Refresh glyph (lucide rotate-cw style): a clockwise ring open at the upper right, ending in an arrowhead.
fn refresh_icon(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    const R: i32 = 19;
    ring(s, cx, cy, R, 4, fg, bg);
    // Open the gap: pixels whose screen angle (y down) lies in (-80 deg, -25 deg).
    for dy in -R..=R {
        for dx in -R..=R {
            if dx * dx + dy * dy > R * R {
                continue;
            }
            let a = (dy as f64).atan2(dx as f64).to_degrees();
            if a > -80.0 && a < -25.0 {
                s.fill_rect(Rect::new(cx + dx, cy + dy, 1, 1), bg);
            }
        }
    }
    // Arrowhead at the clockwise end (about -80 deg), pointing along the tangent (rightwards).
    let (ex, ey) = (cx + 3, cy - R + 2);
    tri(s, [(ex - 2, ey - 11), (ex - 2, ey + 11), (ex + 14, ey)], fg);
}

/// The dashboard strip's Refresh button in a `width`-wide frame; `busy` draws it filled
/// (inverted). Returns the `Refresh` target.
pub(crate) fn refresh_button(s: &mut Surface, width: i32, busy: bool) -> Vec<(Rect, Target)> {
    let rf = refresh_rect(width);
    let (fg, bg) = if busy { (255, 0) } else { (0, 255) };
    if busy {
        s.fill_rect(rf, 0);
    }
    frame_rect(s, rf, 3, 0);
    refresh_icon(s, rf.x + STRIP_BTN / 2, rf.y + STRIP_BTN / 2, fg, bg);
    vec![(rf, Target::Refresh)]
}

// ---- the shared top strip ----

/// Height of the top strip (a 3 px rule closes it).
pub(crate) const TOP_STRIP_H: i32 = STRIP_BTN_Y + STRIP_BTN + STRIP_PAD_BELOW + 3;
/// Side of every strip control (touch size).
pub(crate) const STRIP_BTN: i32 = 80;
/// Strip control top.
const STRIP_BTN_Y: i32 = STRIP_PAD;
/// Distance of the cluster's right edge from the frame's right edge.
const STRIP_EDGE: i32 = STRIP_PAD;
/// Padding around the strip's buttons: above and at each side.
const STRIP_PAD: i32 = 16;
/// Padding below the buttons, to the rule. Smaller than `STRIP_PAD`: on the device the bezel
/// hides part of the top and side gaps, and a 16 px gap down to the black rule looked larger.
const STRIP_PAD_BELOW: i32 = 12;
const STRIP_GAP: i32 = 14;
/// Width of the cluster `light segments | rotate | gear`.
const CLUSTER_W: i32 = SEG_W * LIGHT_SEGMENTS as i32 + 2 * (STRIP_GAP + STRIP_BTN);

/// What the strip shows at its left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StripLeft {
    /// Nothing drawn; the caller draws text over the left area (the dashboard's date and time).
    Text,
    /// A `home` icon (a list's title follows).
    Home,
    /// `home | list` icons (reader pages).
    HomeList,
    /// A `home` icon, and a magnifier ([`Target::Search`]) just left of the cluster (the queue
    /// lists and the Bookshelf); the title area ends before it.
    HomeSearch,
}

/// What [`top_strip`] drew: its targets and the free area at the left for the caller's text.
pub(crate) struct StripDrawn {
    pub(crate) targets: Vec<(Rect, Target)>,
    /// Left edge of the free text area.
    pub(crate) text_x: i32,
    /// Right edge of the free text area (the cluster's left edge less a gap).
    pub(crate) text_end: i32,
}

/// The cluster's left edge in a `width`-wide frame.
pub(crate) fn cluster_x(width: i32) -> i32 {
    width - STRIP_EDGE - CLUSTER_W
}

fn outlined(s: &mut Surface, r: Rect) {
    s.fill_rect(r, 255);
    frame_rect(s, r, 3, 0);
}

/// An outlined button laid over a neighbour's border: white fill inside the border only, so the
/// shared edge stays one border wide.
fn outlined_over(s: &mut Surface, r: Rect) {
    s.fill_rect(
        Rect::new(
            r.x + 3,
            r.y + 3,
            r.w.saturating_sub(6),
            r.h.saturating_sub(6),
        ),
        255,
    );
    frame_rect(s, r, 3, 0);
}

fn thick_line(s: &mut Surface, a: (i32, i32), b: (i32, i32), t: i32, g: u8) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let n = dx.abs().max(dy.abs()).max(1);
    for i in 0..=n {
        let (x, y) = (a.0 + dx * i / n, a.1 + dy * i / n);
        s.fill_rect(Rect::new(x - t / 2, y - t / 2, t as u32, t as u32), g);
    }
}

/// Filled triangle with float vertices (pixel centres tested).
fn tri_f(s: &mut Surface, p: [(f32, f32); 3], g: u8) {
    let min_x = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor() as i32;
    let max_x = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as i32;
    let min_y = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i32;
    let max_y = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i32;
    let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
        (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
    };
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let (d0, d1, d2) = (
                edge(p[0], p[1], fx, fy),
                edge(p[1], p[2], fx, fy),
                edge(p[2], p[0], fx, fy),
            );
            if (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0) {
                s.fill_rect(Rect::new(x, y, 1, 1), g);
            }
        }
    }
}

fn icon_home(s: &mut Surface, cx: i32, cy: i32) {
    thick_line(s, (cx - 24, cy - 2), (cx, cy - 24), 5, 0);
    thick_line(s, (cx + 24, cy - 2), (cx, cy - 24), 5, 0);
    frame_rect(s, Rect::new(cx - 16, cy - 4, 32, 28), 5, 0);
    s.fill_rect(Rect::new(cx - 5, cy + 6, 10, 18), 0);
}

fn icon_list(s: &mut Surface, cx: i32, cy: i32) {
    for dy in [-16, 0, 16] {
        disk(s, cx - 20, cy + dy, 4, i32::MIN, 0);
        s.fill_rect(Rect::new(cx - 9, cy + dy - 2, 32, 5), 0);
    }
}

/// Magnifier: a ring with a thick handle running to the lower right.
fn icon_search(s: &mut Surface, cx: i32, cy: i32) {
    ring(s, cx - 6, cy - 6, 17, 5, 0, 255);
    thick_line(s, (cx + 7, cy + 7), (cx + 22, cy + 22), 7, 0);
}

fn icon_gear(s: &mut Surface, cx: i32, cy: i32) {
    disk(s, cx, cy, 15, i32::MIN, 0);
    for k in 0..8 {
        let a = k as f64 * std::f64::consts::FRAC_PI_4;
        disk(
            s,
            cx + (a.cos() * 19.0).round() as i32,
            cy + (a.sin() * 19.0).round() as i32,
            5,
            i32::MIN,
            0,
        );
    }
    disk(s, cx, cy, 7, i32::MIN, 255);
}

/// Screen rotation: a device outline with a short quarter-arc arrow around its upper right
/// corner (clockwise), so it never reads as "reload". `landscape` turns the whole glyph 90 degrees
/// counter-clockwise, so the device is a landscape rectangle.
fn icon_rotate(s: &mut Surface, cx: i32, cy: i32, landscape: bool) {
    // A glyph offset (dx, dy) in portrait -> the offset drawn.
    let map = |dx: i32, dy: i32| if landscape { (dy, -dx) } else { (dx, dy) };
    let mapf = |dx: f32, dy: f32| if landscape { (dy, -dx) } else { (dx, dy) };
    // The device: an outline with a small "home" bar at its foot.
    if landscape {
        frame_rect(s, Rect::new(cx - 17, cy - 11, 34, 22), 4, 0);
        s.fill_rect(Rect::new(cx + 10, cy - 4, 3, 8), 0);
    } else {
        frame_rect(s, Rect::new(cx - 11, cy - 17, 22, 34), 4, 0);
        s.fill_rect(Rect::new(cx - 4, cy + 10, 8, 3), 0);
    }
    // The arc: a thin band around the centre, from -85 to -14 degrees (upper right).
    const R_IN: f64 = 24.0;
    const R_OUT: f64 = 28.5;
    for dy in -29..=29i32 {
        for dx in -29..=29i32 {
            let r = ((dx * dx + dy * dy) as f64).sqrt();
            if !(R_IN..=R_OUT).contains(&r) {
                continue;
            }
            let a = (dy as f64).atan2(dx as f64).to_degrees();
            if (-85.0..=-14.0).contains(&a) {
                let (mx, my) = map(dx, dy);
                s.fill_rect(Rect::new(cx + mx, cy + my, 1, 1), 0);
            }
        }
    }
    // Arrowhead at the clockwise end, pointing along the tangent (downwards at the right).
    let ang = (-14.0f64).to_radians();
    let rm = (R_IN + R_OUT) / 2.0;
    let p = (rm as f32 * ang.cos() as f32, rm as f32 * ang.sin() as f32);
    let t = (-ang.sin() as f32, ang.cos() as f32);
    let n = (t.1, -t.0);
    let v = |x: f32, y: f32| {
        let (mx, my) = mapf(x, y);
        (cx as f32 + mx, cy as f32 + my)
    };
    tri_f(
        s,
        [
            v(p.0 + t.0 * 13.0, p.1 + t.1 * 13.0),
            v(p.0 - n.0 * 9.0, p.1 - n.1 * 9.0),
            v(p.0 + n.0 * 9.0, p.1 + n.1 * 9.0),
        ],
        0,
    );
}

/// The top strip of a `width`-wide frame: a white band `TOP_STRIP_H` tall closed by a rule, the
/// cluster `light segments | rotate | gear` at a fixed offset from the top right (the same rects
/// on every view of an orientation), and `left`. `active` is the selected light segment
/// (clamped). Targets: `Light(0..=2)`, `Rotate`, `Settings`, then `Home` / `List` per `left`.
pub(crate) fn top_strip(s: &mut Surface, width: i32, active: u8, left: StripLeft) -> StripDrawn {
    s.fill_rect(Rect::new(0, 0, width as u32, TOP_STRIP_H as u32), 255);
    s.fill_rect(Rect::new(0, TOP_STRIP_H - 3, width as u32, 3), 0);
    let y = STRIP_BTN_Y;
    let lx = cluster_x(width);
    let seg_all = Rect::new(
        lx,
        y,
        (SEG_W * LIGHT_SEGMENTS as i32) as u32,
        STRIP_BTN as u32,
    );
    let mut targets = seg_cells(
        s,
        seg_all,
        LIGHT_SEGMENTS as usize,
        usize::from(active.min(LIGHT_SEGMENTS - 1)),
        true,
        Target::Light,
        |s, i, cell, on| {
            let (fg, bg) = if on { (255, 0) } else { (0, 255) };
            let (cx, cy) = (cell.x + SEG_W / 2, y + STRIP_BTN / 2);
            match i {
                0 => moon(s, cx, cy, fg, bg),
                1 => contrast(s, cx, cy, fg, bg),
                _ => sun(s, cx, cy, fg, bg),
            }
        },
    );
    let rx = lx + SEG_W * LIGHT_SEGMENTS as i32 + STRIP_GAP;
    let gx = rx + STRIP_BTN + STRIP_GAP;
    let (rot, gear) = (
        Rect::new(rx, y, STRIP_BTN as u32, STRIP_BTN as u32),
        Rect::new(gx, y, STRIP_BTN as u32, STRIP_BTN as u32),
    );
    outlined(s, rot);
    icon_rotate(s, rx + STRIP_BTN / 2, y + STRIP_BTN / 2, width > 1100);
    targets.push((rot, Target::Rotate));
    outlined(s, gear);
    icon_gear(s, gx + STRIP_BTN / 2, y + STRIP_BTN / 2);
    targets.push((gear, Target::Settings));
    let mut text_x = STRIP_EDGE;
    let mut text_end = lx - 16;
    let cy = y + STRIP_BTN / 2;
    let mut icon = |s: &mut Surface, x: i32, target: Target, draw: fn(&mut Surface, i32, i32)| {
        let r = Rect::new(x, y, STRIP_BTN as u32, STRIP_BTN as u32);
        outlined(s, r);
        draw(s, x + STRIP_BTN / 2, cy);
        targets.push((r, target));
    };
    match left {
        StripLeft::Text => {}
        StripLeft::Home => {
            icon(s, STRIP_EDGE, Target::Home, icon_home);
            text_x = STRIP_EDGE + STRIP_BTN + 18;
        }
        StripLeft::HomeSearch => {
            icon(s, STRIP_EDGE, Target::Home, icon_home);
            text_x = STRIP_EDGE + STRIP_BTN + 18;
            let sx = refresh_x(width);
            icon(s, sx, Target::Search, icon_search);
            text_end = sx - 16;
        }
        StripLeft::HomeList => {
            icon(s, STRIP_EDGE, Target::Home, icon_home);
            // One shared border: the list outline overlaps the home outline by the border width,
            // while the target rects (home 80 wide, list 77) share no pixel.
            const BORDER: i32 = 3;
            let lx = STRIP_EDGE + STRIP_BTN - BORDER;
            let r = Rect::new(lx, y, STRIP_BTN as u32, STRIP_BTN as u32);
            outlined_over(s, r);
            icon_list(s, lx + STRIP_BTN / 2, cy);
            targets.push((
                Rect::new(
                    STRIP_EDGE + STRIP_BTN,
                    y,
                    (STRIP_BTN - BORDER) as u32,
                    STRIP_BTN as u32,
                ),
                Target::List,
            ));
            text_x = lx + STRIP_BTN + 18;
        }
    }
    StripDrawn {
        targets,
        text_x,
        text_end,
    }
}

/// Outlined text button; `target` is `None` for a disabled one, drawn grey with no target.
pub(crate) fn outline_button(
    s: &mut Surface,
    fonts: &Fonts,
    r: Rect,
    label: &str,
    px: f32,
    target: Option<Target>,
) -> Vec<(Rect, Target)> {
    let g = if target.is_some() { 0 } else { 0xB0 };
    frame_rect(s, r, 3, g);
    let tw = fonts.measure(Weight::Bold, label, px);
    fonts.draw(
        s,
        Weight::Bold,
        label,
        px,
        r.x + (r.w as i32 - tw) / 2,
        r.y + r.h as i32 / 2 + (px * 0.36) as i32,
        g,
    );
    target.map(|t| (r, t)).into_iter().collect()
}

/// A segmented control filling `r` split into `n` equal segments, the selected one (`sel`; out of
/// range selects none) filled black. `cell(s, i, rect, on)` draws segment `i` over its rect;
/// `target(i)` is its hit target. `rules` draws a black rule between two unselected neighbours. The
/// frame goes on last.
pub(crate) fn seg_cells(
    s: &mut Surface,
    r: Rect,
    n: usize,
    sel: usize,
    rules: bool,
    target: impl Fn(u8) -> Target,
    mut cell: impl FnMut(&mut Surface, usize, Rect, bool),
) -> Vec<(Rect, Target)> {
    let n = n as i32;
    let mut targets = Vec::new();
    for i in 0..n as usize {
        let sx = r.x + r.w as i32 * i as i32 / n;
        let ex = r.x + r.w as i32 * (i as i32 + 1) / n;
        let seg = Rect::new(sx, r.y, (ex - sx) as u32, r.h);
        let on = i == sel;
        if on {
            s.fill_rect(seg, 0);
        } else if rules && i > 0 && i - 1 != sel {
            s.fill_rect(Rect::new(sx - 1, r.y, 2, r.h), 0);
        }
        cell(s, i, seg, on);
        targets.push((seg, target(i as u8)));
    }
    frame_rect(s, r, 3, 0);
    targets
}

/// A text segmented control filling `r`: one segment per label (`px[i]` its label size), the
/// selected one inverted and bold; a `sel` out of range selects none.
pub(crate) fn seg_control(
    s: &mut Surface,
    fonts: &Fonts,
    r: Rect,
    labels: &[&str],
    px: &[f32],
    sel: usize,
    target: impl Fn(u8) -> Target,
) -> Vec<(Rect, Target)> {
    seg_cells(s, r, labels.len(), sel, true, target, |s, i, seg, on| {
        let (g, w) = if on {
            (255, Weight::Bold)
        } else {
            (0, Weight::Medium)
        };
        let tw = fonts.measure(w, labels[i], px[i]);
        fonts.draw(
            s,
            w,
            labels[i],
            px[i],
            seg.x + (seg.w as i32 - tw) / 2,
            r.y + r.h as i32 / 2 + (px[i] * 0.36) as i32,
            g,
        );
    })
}

/// Number of away-mode segments: none, gallery, quote, gallery+quote, mixed.
pub const MODE_SEGMENTS: u8 = 5;
const MODE_SEG_W: i32 = 66;
/// Total width of the away-mode control.
pub(crate) const MODE_W: i32 = MODE_SEG_W * MODE_SEGMENTS as i32;
const MODE_PX: f32 = 20.0;
/// Short segment labels, in `Target::AwayMode` order.
const MODE_LABELS: [&str; MODE_SEGMENTS as usize] = ["Off", "Image", "Quote", "Both", "Mix"];

/// The away-mode segmented control with its top-left at (x, y), `STRIP_H` tall; `active` is the
/// selected mode (clamped), drawn inverted like the light segments. Returns `AwayMode(i)` targets.
pub fn mode_strip(
    s: &mut Surface,
    fonts: &Fonts,
    x: i32,
    y: i32,
    active: u8,
) -> Vec<(Rect, Target)> {
    let r = Rect::new(x, y, MODE_W as u32, STRIP_H as u32);
    let sel = usize::from(active.min(MODE_SEGMENTS - 1));
    seg_cells(
        s,
        r,
        MODE_LABELS.len(),
        sel,
        true,
        Target::AwayMode,
        |s, i, seg, on| {
            let tw = fonts.measure(Weight::Medium, MODE_LABELS[i], MODE_PX);
            fonts.draw(
                s,
                Weight::Medium,
                MODE_LABELS[i],
                MODE_PX,
                seg.x + (MODE_SEG_W - tw) / 2,
                y + STRIP_H / 2 + 8,
                if on { 255 } else { 0 },
            );
        },
    )
}

/// Width of the USB control (a strip button wide).
pub(crate) const USB_W: i32 = STRIP_BTN;
const USB_PX: f32 = 18.0;
const USB_BTN_PX: f32 = 20.0;
const USB_BTN_HINT_PX: f32 = 16.0;
/// Under the button's "USB": tap, then replug only if the drive did not mount.
const USB_BTN_HINT: [&str; 2] = ["then", "replug"];

/// The USB control in the strip of a `width`-wide frame, `STRIP_BTN` tall and `USB_W` wide, left
/// of Refresh. The hint is plain grey text (`replug / for / USB`) with no target; the button is a
/// framed "USB" label that returns a single `Target::Usb`. Hidden draws nothing and returns no
/// target.
pub(crate) fn usb_control(
    s: &mut Surface,
    fonts: &Fonts,
    width: i32,
    state: UsbControl,
) -> Vec<(Rect, Target)> {
    let (x, y) = (usb_x(width), STRIP_BTN_Y);
    let r = Rect::new(x, y, USB_W as u32, STRIP_BTN as u32);
    match state {
        UsbControl::Hidden => Vec::new(),
        UsbControl::ReplugHint => {
            for (i, line) in ["replug", "for", "USB"].into_iter().enumerate() {
                let tw = fonts.measure(Weight::Medium, line, USB_PX);
                fonts.draw(
                    s,
                    Weight::Medium,
                    line,
                    USB_PX,
                    x + (USB_W - tw) / 2,
                    y + 24 + i as i32 * 21,
                    0x50,
                );
            }
            Vec::new()
        }
        UsbControl::Button => {
            frame_rect(s, r, 3, 0);
            let tw = fonts.measure(Weight::Bold, "USB", USB_BTN_PX);
            fonts.draw(
                s,
                Weight::Bold,
                "USB",
                USB_BTN_PX,
                x + (USB_W - tw) / 2,
                y + 24,
                0,
            );
            for (i, line) in USB_BTN_HINT.into_iter().enumerate() {
                let tw = fonts.measure(Weight::Medium, line, USB_BTN_HINT_PX);
                fonts.draw(
                    s,
                    Weight::Medium,
                    line,
                    USB_BTN_HINT_PX,
                    x + (USB_W - tw) / 2,
                    y + 45 + i as i32 * 18,
                    0x50,
                );
            }
            vec![(r, Target::Usb)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_labels_fit_their_column() {
        let f = Fonts::embedded();
        for l in ["replug", "for", "USB"] {
            assert!(f.measure(Weight::Medium, l, USB_PX) <= USB_W - 4, "{l}");
        }
        assert!(f.measure(Weight::Bold, "USB", USB_BTN_PX) <= USB_W - 12);
        for l in USB_BTN_HINT {
            assert!(
                f.measure(Weight::Medium, l, USB_BTN_HINT_PX) <= USB_W - 12,
                "{l}"
            );
        }
    }

    #[test]
    fn seg_cells_calls_back_per_segment_and_selects_one() {
        let mut s = Surface::new(100, 20, 255);
        let mut seen = Vec::new();
        let t = seg_cells(
            &mut s,
            Rect::new(0, 0, 100, 20),
            4,
            2,
            false,
            Target::Light,
            |_, i, seg, on| seen.push((i, seg.x, seg.w, on)),
        );
        assert_eq!(
            seen,
            [
                (0, 0, 25, false),
                (1, 25, 25, false),
                (2, 50, 25, true),
                (3, 75, 25, false)
            ]
        );
        assert_eq!(t.len(), 4);
        assert_eq!(t[3], (Rect::new(75, 0, 25, 20), Target::Light(3)));
        // The selected segment is filled black; no rules without `rules`.
        assert_eq!(s.pixel(60, 10), Some(0));
        assert_eq!(s.pixel(30, 10), Some(255));
    }

    #[test]
    fn mode_labels_fit_their_segments() {
        let f = Fonts::embedded();
        for l in MODE_LABELS {
            assert!(
                f.measure(Weight::Medium, l, MODE_PX) <= MODE_SEG_W - 6,
                "{l}"
            );
        }
    }
}
