//! Away screen: a static frame shown while the power key has put the session away.

use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation};
use screen::Surface;

/// "Away" plus the return hint and the time the session was left (e.g. "14:05"). No targets and no
/// dynamic rects: the frame is drawn once and left on the panel.
pub fn away(fonts: &Fonts, orientation: Orientation, left_at: &str) -> Frame {
    let (w, h) = size(orientation);
    let mut s = Surface::new(w, h, 255);
    let (wi, hi) = (w as i32, h as i32);
    let mid = hi / 2;
    let centre = |s: &mut Surface, wt: Weight, t: &str, px: f32, y: i32, g: u8| {
        let t = fonts.ellipsize(wt, t, px, wi - 80);
        let tw = fonts.measure(wt, &t, px);
        fonts.draw(s, wt, &t, px, (wi - tw) / 2, y, g);
    };
    centre(&mut s, Weight::Bold, "Away", 120.0, mid - 40, 0);
    centre(
        &mut s,
        Weight::Medium,
        "Press power to return",
        40.0,
        mid + 40,
        0x30,
    );
    centre(
        &mut s,
        Weight::Regular,
        &format!("Left at {left_at}"),
        32.0,
        mid + 100,
        0x50,
    );
    Frame {
        orientation,
        surface: s,
        dynamic: Vec::new(),
        targets: Vec::new(),
        pages: 1,
    }
}
