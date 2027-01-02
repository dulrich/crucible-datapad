//! Controls shared by the strip, Settings, the dashboard and the reader: the outlined text button,
//! segmented controls (text and drawn) and the USB control, with the label-centring helper they
//! share. Pure drawing + hit targets.

use crate::dashboard::UsbControl;
use crate::strip::{STRIP_BTN, STRIP_BTN_Y};
use crate::text::{Fonts, Weight};
use crate::{frame_rect, Target};
use screen::{Rect, Surface};

/// Left edge of `t` centred in the span `x..x + width`.
pub(crate) fn centered_x(fonts: &Fonts, w: Weight, t: &str, px: f32, x: i32, width: i32) -> i32 {
    x + (width - fonts.measure(w, t, px)) / 2
}

/// Draw `t` centred in `r`: horizontally in the rect, its baseline `0.36 em` under the rect's middle.
fn label_in(s: &mut Surface, fonts: &Fonts, w: Weight, r: Rect, t: &str, px: f32, g: u8) {
    let x = centered_x(fonts, w, t, px, r.x, r.w as i32);
    fonts.draw(s, w, t, px, x, r.y + r.h as i32 / 2 + (px * 0.36) as i32, g);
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
    label_in(s, fonts, Weight::Bold, r, label, px, g);
    target.map(|t| (r, t)).into_iter().collect()
}

/// A segmented control filling `r` split into `n` equal segments, the selected one (`sel`; `None`
/// when no segment is) filled black. `cell(s, i, rect, on)` draws segment `i` over its rect;
/// `target(i)` is its hit target. `rules` draws a black rule between two unselected neighbours. The
/// frame goes on last.
pub(crate) fn seg_cells(
    s: &mut Surface,
    r: Rect,
    n: usize,
    sel: Option<usize>,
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
        let on = sel == Some(i);
        if on {
            s.fill_rect(seg, 0);
        } else if rules && i > 0 && sel != Some(i - 1) {
            s.fill_rect(Rect::new(sx - 1, r.y, 2, r.h), 0);
        }
        cell(s, i, seg, on);
        targets.push((seg, target(i as u8)));
    }
    frame_rect(s, r, 3, 0);
    targets
}

/// One segment of a text control: its label, the label's size and its hit target.
pub(crate) struct Segment {
    pub(crate) label: String,
    pub(crate) px: f32,
    pub(crate) target: Target,
}

impl Segment {
    pub(crate) fn new(label: impl Into<String>, px: f32, target: Target) -> Segment {
        Segment {
            label: label.into(),
            px,
            target,
        }
    }
}

/// Label ink and weight of a text segment: white and bold on the black of a selected one.
fn seg_ink(on: bool) -> (u8, Weight) {
    if on {
        (255, Weight::Bold)
    } else {
        (0, Weight::Medium)
    }
}

/// A text segmented control filling `r`, the selected segment (`sel`, if any) inverted and bold.
pub(crate) fn seg_control(
    s: &mut Surface,
    fonts: &Fonts,
    r: Rect,
    segs: &[Segment],
    sel: Option<usize>,
) -> Vec<(Rect, Target)> {
    let target = |i: u8| segs[usize::from(i)].target.clone();
    seg_cells(s, r, segs.len(), sel, true, target, |s, i, cell, on| {
        let (g, w) = seg_ink(on);
        label_in(s, fonts, w, cell, &segs[i].label, segs[i].px, g);
    })
}

/// An on / off button filling `r`: a one-segment control whose segment is selected when `on`, else
/// none is. The label is ellipsized to the button.
pub(crate) fn toggle_button(
    s: &mut Surface,
    fonts: &Fonts,
    r: Rect,
    seg: &Segment,
    on: bool,
) -> Vec<(Rect, Target)> {
    let target = |_| seg.target.clone();
    seg_cells(s, r, 1, on.then_some(0), false, target, |s, _, cell, on| {
        let (g, w) = seg_ink(on);
        let label = fonts.ellipsize(w, &seg.label, seg.px, cell.w as i32 - 24);
        label_in(s, fonts, w, cell, &label, seg.px, g);
    })
}

/// A stepper filling `r`: `−` | `label` | `+`. The label cell is never a target; a side is a live
/// target (`target(-1)` / `target(1)`) only when allowed, otherwise it draws grey with none, so a
/// refused direction neither highlights nor taps. Sides are `side_w` wide; the frame goes on last.
pub(crate) fn step_control(
    s: &mut Surface,
    fonts: &Fonts,
    r: Rect,
    label: &str,
    label_px: f32,
    allowed: [bool; 2],
    target: impl Fn(i8) -> Target,
) -> Vec<(Rect, Target)> {
    let side_w = (r.w as i32 * 3 / 10).max(80);
    let down = Rect::new(r.x, r.y, side_w as u32, r.h);
    let mid = Rect::new(r.x + side_w, r.y, (r.w as i32 - 2 * side_w) as u32, r.h);
    let up = Rect::new(r.x + r.w as i32 - side_w, r.y, side_w as u32, r.h);
    let mut targets = Vec::new();
    for (cell, glyph, ok, d) in [
        (down, "\u{2212}", allowed[0], -1i8),
        (up, "+", allowed[1], 1),
    ] {
        label_in(
            s,
            fonts,
            Weight::Bold,
            cell,
            glyph,
            44.0,
            if ok { 0 } else { 0xB0 },
        );
        if ok {
            targets.push((cell, target(d)));
        }
    }
    s.fill_rect(Rect::new(mid.x - 1, r.y, 2, r.h), 0);
    s.fill_rect(Rect::new(up.x - 1, r.y, 2, r.h), 0);
    label_in(s, fonts, Weight::Bold, mid, label, label_px, 0);
    frame_rect(s, r, 3, 0);
    targets
}

/// Width of the USB control (a strip button wide).
pub(crate) const USB_W: i32 = STRIP_BTN;
const USB_PX: f32 = 18.0;
const USB_BTN_PX: f32 = 20.0;
const USB_BTN_HINT_PX: f32 = 16.0;
/// Under the button's "USB": tap, then replug only if the drive did not mount.
const USB_BTN_HINT: [&str; 2] = ["then", "replug"];

/// The USB control at `x` in the strip, `STRIP_BTN` tall and `USB_W` wide. The hint is plain grey
/// text (`replug / for / USB`) with no target; the button is a framed "USB" label that returns a
/// single `Target::Usb`. Hidden draws nothing and returns no target.
pub(crate) fn usb_control(
    s: &mut Surface,
    fonts: &Fonts,
    x: i32,
    state: UsbControl,
) -> Vec<(Rect, Target)> {
    let y = STRIP_BTN_Y;
    let r = Rect::new(x, y, USB_W as u32, STRIP_BTN as u32);
    let line = |s: &mut Surface, w: Weight, t: &str, px: f32, ly: i32, g: u8| {
        fonts.draw(s, w, t, px, centered_x(fonts, w, t, px, x, USB_W), ly, g);
    };
    match state {
        UsbControl::Hidden => Vec::new(),
        UsbControl::ReplugHint => {
            for (i, l) in ["replug", "for", "USB"].into_iter().enumerate() {
                line(s, Weight::Medium, l, USB_PX, y + 24 + i as i32 * 21, 0x50);
            }
            Vec::new()
        }
        UsbControl::Button => {
            frame_rect(s, r, 3, 0);
            line(s, Weight::Bold, "USB", USB_BTN_PX, y + 24, 0);
            for (i, l) in USB_BTN_HINT.into_iter().enumerate() {
                let ly = y + 45 + i as i32 * 18;
                line(s, Weight::Medium, l, USB_BTN_HINT_PX, ly, 0x50);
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
            Some(2),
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

    /// A toggle is one segment: the same rect and target on and off, filled only when on.
    #[test]
    fn a_toggle_button_off_selects_no_segment() {
        let f = Fonts::embedded();
        let r = Rect::new(0, 0, 200, 80);
        let seg = Segment::new("wisdom", 26.0, Target::Light(0));
        for (on, ground) in [(false, 255), (true, 0)] {
            let mut s = Surface::new(200, 80, 255);
            let t = toggle_button(&mut s, &f, r, &seg, on);
            assert_eq!(t, [(r, Target::Light(0))]);
            assert_eq!(s.pixel(6, 6), Some(ground), "on: {on}");
            assert_eq!(s.pixel(1, 40), Some(0), "framed");
        }
    }
}
