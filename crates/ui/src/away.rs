//! Away screen: a static frame shown while the power key has put the session away.

use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation};
use feeds::models::Quote;
use screen::{Rect, Surface};

use crate::reader::parse_pgm;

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

/// What the away frame draws besides the "Left at" line. Both `None` is the plain `none` frame
/// ([`away`]); an image alone is `gallery`, a quote alone `quote`, both `gallery+quote`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AwayContent {
    /// Raw P5 bytes of an image exactly the panel size for the orientation (anything else is ignored).
    pub image: Option<Vec<u8>>,
    pub quote: Option<Quote>,
}

const QUOTE_PX: f32 = 54.0;
const QUOTE_LH: i32 = 70;
const WHO_PX: f32 = 36.0;
const SRC_PX: f32 = 28.0;
/// Padding between the quote block and its box, and the width of the fading edge band.
const BOX_PAD: i32 = 40;
const FADE: i32 = 48;

/// [`away`] with a gallery image and/or a quote (see [`AwayContent`]); no content gives exactly
/// [`away`]'s frame. Static like it: no targets, no dynamic rects.
pub fn away_with(
    fonts: &Fonts,
    orientation: Orientation,
    left_at: &str,
    content: &AwayContent,
) -> Frame {
    let (w, h) = size(orientation);
    let image = content
        .image
        .as_deref()
        .and_then(parse_pgm)
        .filter(|&(iw, ih, _)| (iw, ih) == (w, h));
    let quote = content.quote.as_ref();
    if image.is_none() && quote.is_none() {
        return away(fonts, orientation, left_at);
    }
    let mut s = Surface::new(w, h, 255);
    let (wi, hi) = (w as i32, h as i32);
    if let Some((iw, ih, px)) = image {
        s.blit(px, iw, ih, 0, 0);
    }
    let centre = |s: &mut Surface, wt: Weight, t: &str, px: f32, y: i32, g: u8| {
        let t = fonts.ellipsize(wt, t, px, wi - 80);
        let tw = fonts.measure(wt, &t, px);
        fonts.draw(s, wt, &t, px, (wi - tw) / 2, y, g);
    };
    let left = format!("Left at {left_at}");
    if image.is_some() {
        // A white chip keeps the line readable on any image.
        let tw = fonts.measure(Weight::Regular, &left, 32.0);
        let (cw, ch) = (tw + 48, 56);
        let (cx, cy) = ((wi - cw) / 2, hi - 40 - ch);
        s.fill_rect(Rect::new(cx, cy, cw as u32, ch as u32), 255);
        fonts.draw(&mut s, Weight::Regular, &left, 32.0, cx + 24, cy + 38, 0x30);
    } else {
        centre(&mut s, Weight::Regular, &left, 32.0, hi - 60, 0x50);
    }
    if let Some(q) = quote {
        let tw = (wi - 220).min(1000);
        let max_lines = if hi > wi { 10 } else { 7 };
        let mut lines = fonts.wrap(Weight::Medium, q.text.trim(), QUOTE_PX, tw);
        if lines.len() > max_lines {
            lines.truncate(max_lines);
            if let Some(l) = lines.last_mut() {
                *l = fonts.ellipsize(Weight::Medium, &format!("{l}…"), QUOTE_PX, tw);
            }
        }
        let source = q.source.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let block_h =
            lines.len() as i32 * QUOTE_LH + 24 + 44 + if source.is_some() { 40 } else { 0 };
        let top = ((hi - block_h) / 2).max(0);
        if image.is_some() {
            let (iw, ih) = (tw + 2 * BOX_PAD, block_h + 2 * BOX_PAD);
            let (ow, oh) = (iw + 2 * FADE, ih + 2 * FADE);
            let (ox, oy) = ((wi - ow) / 2, top - BOX_PAD - FADE);
            s.blend_coverage(&fade_box(ow, oh, FADE), ow as u32, oh as u32, ox, oy, 255);
        }
        let mut y = top + 50;
        for l in &lines {
            centre(&mut s, Weight::Medium, l, QUOTE_PX, y, 0);
            y += QUOTE_LH;
        }
        y += 4;
        if !q.who.trim().is_empty() {
            centre(
                &mut s,
                Weight::Medium,
                &format!("— {}", q.who.trim()),
                WHO_PX,
                y + 20,
                0x30,
            );
        }
        if let Some(src) = source {
            let src = fonts.ellipsize(Weight::Regular, src, SRC_PX, tw);
            centre(&mut s, Weight::Regular, &src, SRC_PX, y + 60, 0x50);
        }
    }
    Frame {
        orientation,
        surface: s,
        dynamic: Vec::new(),
        targets: Vec::new(),
        pages: 1,
    }
}

/// White coverage of a `w` x `h` box whose outer `band` pixels ramp linearly from almost clear at
/// the edge to opaque, so the box melts into whatever is under it.
fn fade_box(w: i32, h: i32, band: i32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let d = x.min(w - 1 - x).min(y).min(h - 1 - y);
            v.push(if d >= band {
                255
            } else {
                ((d + 1) * 255 / band) as u8
            });
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_ramps_from_edge_to_opaque() {
        let v = fade_box(10, 10, 4);
        assert!(v[0] < 100, "corner is nearly clear");
        assert!(v[4 * 10 + 4] == 255, "inside the band is opaque");
        assert!(v[5] < v[10 + 5] && v[10 + 5] < v[2 * 10 + 5]);
    }
}
