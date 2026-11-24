//! Icon and shape drawing for the top strip and the reader: filled disks and rings, the light
//! glyphs (moon, contrast, sun), the refresh, home, list, magnifier, gear and rotate icons
//! (lucide-style, drawn procedurally), and the line and triangle primitives they share.

use crate::frame_rect;
use screen::{Rect, Surface};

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

pub(crate) fn moon(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    disk(s, cx, cy, 17, i32::MIN, fg);
    disk(s, cx + 10, cy - 8, 14, i32::MIN, bg);
}

pub(crate) fn contrast(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
    ring(s, cx, cy, 18, 3, fg, bg);
    disk(s, cx, cy, 15, cx, fg);
}

pub(crate) fn sun(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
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

/// Refresh glyph (lucide rotate-cw style): a clockwise ring open at the upper right, ending in an arrowhead.
pub(crate) fn refresh_icon(s: &mut Surface, cx: i32, cy: i32, fg: u8, bg: u8) {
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
    // Pixel centres are tested, so integer vertices sit on the centres (+ 0.5).
    let v = [(ex - 2, ey - 11), (ex - 2, ey + 11), (ex + 14, ey)];
    tri_f(s, v.map(|(x, y)| (x as f32 + 0.5, y as f32 + 0.5)), fg);
}

pub(crate) fn icon_home(s: &mut Surface, cx: i32, cy: i32) {
    thick_line(s, (cx - 24, cy - 2), (cx, cy - 24), 5, 0);
    thick_line(s, (cx + 24, cy - 2), (cx, cy - 24), 5, 0);
    frame_rect(s, Rect::new(cx - 16, cy - 4, 32, 28), 5, 0);
    s.fill_rect(Rect::new(cx - 5, cy + 6, 10, 18), 0);
}

pub(crate) fn icon_list(s: &mut Surface, cx: i32, cy: i32) {
    for dy in [-16, 0, 16] {
        disk(s, cx - 20, cy + dy, 4, i32::MIN, 0);
        s.fill_rect(Rect::new(cx - 9, cy + dy - 2, 32, 5), 0);
    }
}

/// Magnifier: a ring with a thick handle running to the lower right.
pub(crate) fn icon_search(s: &mut Surface, cx: i32, cy: i32) {
    ring(s, cx - 6, cy - 6, 17, 5, 0, 255);
    thick_line(s, (cx + 7, cy + 7), (cx + 22, cy + 22), 7, 0);
}

pub(crate) fn icon_gear(s: &mut Surface, cx: i32, cy: i32) {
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
pub(crate) fn icon_rotate(s: &mut Surface, cx: i32, cy: i32, landscape: bool) {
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

/// Thick line drawn as stepped squares (the check mark; the trimmed Inter lacks U+2713).
pub(crate) fn thick_line(s: &mut Surface, a: (i32, i32), b: (i32, i32), t: i32, g: u8) {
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
