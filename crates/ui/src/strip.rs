//! The top strip shared by every main view: a white band closed by a rule, the cluster
//! `light segments | rotate | gear` at a fixed offset from the top right, optional buttons to its
//! left (right to left), and a left variant. One call draws all of it; the caller draws the text
//! in the free area ([`strip_heading`] for a title and a second line).

use crate::canvas::Canvas;
use crate::controls::{seg_cells, usb_control};
use crate::dashboard::UsbControl;
use crate::icons::{
    contrast, icon_gear, icon_home, icon_list, icon_rotate, icon_search, moon, refresh_icon, sun,
};
use crate::text::{Fonts, Weight};
use crate::{frame_rect, size, Orientation, Target};
use screen::{Rect, Surface};

/// Number of light segments (Moon, Contrast, Sun).
pub const LIGHT_SEGMENTS: u8 = 3;
/// Width of one light segment of the top strip's cluster.
const SEG_W: i32 = 84;
/// Height of the top strip (a 3 px rule closes it).
pub(crate) const TOP_STRIP_H: i32 = STRIP_BTN_Y + STRIP_BTN + STRIP_PAD_BELOW + 3;
/// Side of every strip control (touch size).
pub(crate) const STRIP_BTN: i32 = 80;
/// Strip control top.
pub(crate) const STRIP_BTN_Y: i32 = STRIP_PAD;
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
    /// A `home` icon (a list's or the search's title follows).
    Home,
    /// `home | list` icons (reader pages).
    HomeList,
}

/// One button left of the cluster. `Strip::slots` lists them right to left: slot `i` sits
/// `i + 1` button widths (and gaps) left of the cluster, whether or not it draws anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    /// Refresh; `busy` draws it filled (inverted). Target `Refresh`.
    Refresh { busy: bool },
    /// The magnifier. Target `Search`.
    Search,
    /// The USB control: hidden, the replug hint or the button (target `Usb`, listed last).
    Usb(UsbControl),
}

/// The strip's variable parts: the left variant and the buttons left of the cluster.
#[derive(Clone, Copy)]
pub(crate) struct Strip<'a> {
    pub(crate) left: StripLeft,
    pub(crate) slots: &'a [Slot],
}

/// What [`top_strip`] drew: its targets and the free area at the left for the caller's text.
pub(crate) struct StripDrawn {
    pub(crate) targets: Vec<(Rect, Target)>,
    /// Left edge of the free text area.
    pub(crate) text_x: i32,
    /// Right edge of the free text area (the leftmost slot's left edge, or the cluster's, less a gap).
    pub(crate) text_end: i32,
}

/// The cluster's left edge in a `width`-wide frame.
pub(crate) fn cluster_x(width: i32) -> i32 {
    width - STRIP_EDGE - CLUSTER_W
}

/// Left edge of slot `i` (0 is next to the cluster) in a `width`-wide frame.
pub(crate) fn slot_x(width: i32, i: usize) -> i32 {
    cluster_x(width) - (i as i32 + 1) * (STRIP_GAP + STRIP_BTN)
}

/// Right edge of the free text area with `slots` buttons left of the cluster.
pub(crate) fn text_end(width: i32, slots: usize) -> i32 {
    match slots {
        0 => cluster_x(width) - 16,
        n => slot_x(width, n - 1) - 16,
    }
}

/// The Refresh button's rect (slot 0) in a `width`-wide frame: the only button pixels that change
/// with `busy`.
pub(crate) fn refresh_rect(width: i32) -> Rect {
    Rect::new(
        slot_x(width, 0),
        STRIP_BTN_Y,
        STRIP_BTN as u32,
        STRIP_BTN as u32,
    )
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

/// The top strip of an `o` frame: a white band `TOP_STRIP_H` tall closed by a rule, the cluster
/// `light segments | rotate | gear` at a fixed offset from the top right (the same rects on every
/// view of an orientation), `strip.left`, and `strip.slots` right to left. `active` is the
/// selected light segment (clamped). Targets: `Light(0..=2)`, `Rotate`, `Settings`, then `Home` /
/// `List` per `left`, then the slots' (the USB button's last).
pub(crate) fn top_strip(
    s: &mut Surface,
    fonts: &Fonts,
    o: Orientation,
    active: u8,
    strip: Strip,
) -> StripDrawn {
    let (width, _) = size(o);
    let width = width as i32;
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
    icon_rotate(
        s,
        rx + STRIP_BTN / 2,
        y + STRIP_BTN / 2,
        o == Orientation::Landscape,
    );
    targets.push((rot, Target::Rotate));
    outlined(s, gear);
    icon_gear(s, gx + STRIP_BTN / 2, y + STRIP_BTN / 2);
    targets.push((gear, Target::Settings));
    let mut text_x = STRIP_EDGE;
    let cy = y + STRIP_BTN / 2;
    let mut icon = |s: &mut Surface, x: i32, target: Target, draw: fn(&mut Surface, i32, i32)| {
        let r = Rect::new(x, y, STRIP_BTN as u32, STRIP_BTN as u32);
        outlined(s, r);
        draw(s, x + STRIP_BTN / 2, cy);
        targets.push((r, target));
    };
    match strip.left {
        StripLeft::Text => {}
        StripLeft::Home => {
            icon(s, STRIP_EDGE, Target::Home, icon_home);
            text_x = STRIP_EDGE + STRIP_BTN + 18;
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
    // The USB button's target goes after the other slots' (the order the hit test has always had).
    let mut usb_targets = Vec::new();
    for (i, slot) in strip.slots.iter().enumerate() {
        let x = slot_x(width, i);
        let r = Rect::new(x, y, STRIP_BTN as u32, STRIP_BTN as u32);
        match *slot {
            Slot::Refresh { busy } => {
                let (fg, bg) = if busy { (255, 0) } else { (0, 255) };
                if busy {
                    s.fill_rect(r, 0);
                }
                frame_rect(s, r, 3, 0);
                refresh_icon(s, x + STRIP_BTN / 2, cy, fg, bg);
                targets.push((r, Target::Refresh));
            }
            Slot::Search => {
                outlined(s, r);
                icon_search(s, x + STRIP_BTN / 2, cy);
                targets.push((r, Target::Search));
            }
            Slot::Usb(state) => usb_targets.extend(usb_control(s, fonts, x, state)),
        }
    }
    targets.extend(usb_targets);
    StripDrawn {
        targets,
        text_x,
        text_end: text_end(width, strip.slots.len()),
    }
}

/// The strip's heading in the free area `d` left: `title` bold on the first line, `sub` (grey)
/// under it when given. Both are ellipsized to the area.
pub(crate) fn strip_heading(c: &mut Canvas, d: &StripDrawn, title: &str, sub: Option<&str>) {
    let w = d.text_end - d.text_x;
    c.fit(Weight::Bold, title, 28.0, d.text_x, 42, w, 0);
    if let Some(sub) = sub {
        c.fit(Weight::Regular, sub, 24.0, d.text_x, 76, w, 0x50);
    }
}
