//! Control strip: the Moon / Contrast / Sun light segments (after the N1 Console surround control,
//! lucide icons drawn procedurally) plus a rotate toggle. Pure drawing + hit targets.

use crate::{frame_rect, Target};
use screen::{Rect, Surface};

/// Number of light segments (Moon, Contrast, Sun).
pub const LIGHT_SEGMENTS: u8 = 3;
const SEG_W: i32 = 84;
const GAP: i32 = 12;
const ROT_W: i32 = 96;
/// Strip height; also the touch height of every control.
pub(crate) const STRIP_H: i32 = 100;
/// Total strip width.
pub(crate) const STRIP_W: i32 = SEG_W * LIGHT_SEGMENTS as i32 + GAP + ROT_W;

/// Horizontal span fill of a disk centred at (cx, cy); `min_x` clips spans on the left.
fn disk(s: &mut Surface, cx: i32, cy: i32, r: i32, min_x: i32, g: u8) {
    for dy in -r..=r {
        let hw = (((r * r - dy * dy) as f64).sqrt()).round() as i32;
        let x0 = (cx - hw).max(min_x);
        let x1 = cx + hw;
        if x1 >= x0 {
            s.fill_rect(Rect::new(x0, cy + dy, (x1 - x0 + 1) as u32, 1), g);
        }
    }
}

fn ring(s: &mut Surface, cx: i32, cy: i32, r: i32, t: i32, fg: u8, bg: u8) {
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

/// Rotate glyph: a portrait outline crossed by a landscape outline.
fn rotate_icon(s: &mut Surface, cx: i32, cy: i32, fg: u8) {
    frame_rect(s, Rect::new(cx - 11, cy - 20, 22, 40), 3, fg);
    frame_rect(s, Rect::new(cx - 20, cy - 11, 40, 22), 3, fg);
}

/// Draw the strip with its top-left at (x, y); `active` is the selected light segment (clamped).
/// Returns `Light(i)` and `Rotate` targets, each `STRIP_H` tall.
pub(crate) fn strip(s: &mut Surface, x: i32, y: i32, active: u8) -> Vec<(Rect, Target)> {
    let active = active.min(LIGHT_SEGMENTS - 1);
    let mut targets = Vec::new();
    let seg_all = Rect::new(x, y, (SEG_W * LIGHT_SEGMENTS as i32) as u32, STRIP_H as u32);
    for i in 0..LIGHT_SEGMENTS {
        let r = Rect::new(x + i as i32 * SEG_W, y, SEG_W as u32, STRIP_H as u32);
        let on = i == active;
        let (fg, bg) = if on { (255, 0) } else { (0, 255) };
        if on {
            s.fill_rect(r, 0);
        } else if i > 0 && i - 1 != active {
            s.fill_rect(Rect::new(r.x - 1, y, 2, STRIP_H as u32), 0);
        }
        let (cx, cy) = (r.x + SEG_W / 2, y + STRIP_H / 2);
        match i {
            0 => moon(s, cx, cy, fg, bg),
            1 => contrast(s, cx, cy, fg, bg),
            _ => sun(s, cx, cy, fg, bg),
        }
        targets.push((r, Target::Light(i)));
    }
    frame_rect(s, seg_all, 3, 0);
    let rot = Rect::new(
        x + SEG_W * LIGHT_SEGMENTS as i32 + GAP,
        y,
        ROT_W as u32,
        STRIP_H as u32,
    );
    frame_rect(s, rot, 3, 0);
    rotate_icon(s, rot.x + ROT_W / 2, y + STRIP_H / 2, 0);
    targets.push((rot, Target::Rotate));
    targets
}
