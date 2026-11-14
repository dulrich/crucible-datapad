//! Away screen: a static frame shown while the power key has put the session away.

use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation};
use feeds::models::{Quote, Region};
use screen::Surface;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwayContent {
    /// Raw P5 bytes of an image exactly the panel size for the orientation (anything else is ignored).
    pub image: Option<Vec<u8>>,
    pub quote: Option<Quote>,
    /// The box the quote block is fitted to and centred in (the whole-screen centre by default).
    pub quote_box: QuoteBox,
}

impl Default for AwayContent {
    fn default() -> Self {
        AwayContent {
            image: None,
            quote: None,
            quote_box: QuoteBox::Implicit,
        }
    }
}

/// Where a quote may sit: the implicit centre block (an unassessed image, or a quote on the plain
/// frame; today's widths, limits and placement) or a region in 0..=1000 frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuoteBox {
    #[default]
    Implicit,
    Region(Region),
}

const QUOTE_PX: f32 = 54.0;
const QUOTE_LH: i32 = 70;
const WHO_PX: f32 = 36.0;
const SRC_PX: f32 = 28.0;
/// Padding between the quote block and its box, and the width of the fading edge band.
const BOX_PAD: i32 = 40;
const FADE: i32 = 48;
/// Gap kept between the quote box and the "Left at" chip.
const CHIP_GAP: i32 = 8;
/// Width of the "Left at" chip's fading edge band: the quote box's fade scaled to the chip (half
/// its height).
const CHIP_FADE: i32 = 28;

/// Quote wrap width and line limit for an orientation: the one place `away_with` and
/// [`quote_fits`] take them from, so they cannot drift.
fn quote_limits(orientation: Orientation) -> (i32, usize) {
    let (w, h) = size(orientation);
    let (wi, hi) = (w as i32, h as i32);
    ((wi - 220).min(1000), if hi > wi { 10 } else { 7 })
}

/// Height of a quote block of `lines` text lines, with the who line (and the source line when
/// present): the one formula `away_with` lays out with and [`box_limits`] reserves space by.
fn block_height(lines: usize, has_source: bool) -> i32 {
    lines as i32 * QUOTE_LH + 24 + 44 + if has_source { 40 } else { 0 }
}

/// Narrowest wrap width a region may give a quote.
const MIN_REGION_W: i32 = 300;

/// The pixel box (x0, y0, x1, y1) of a region in the orientation's frame; `None` when invalid.
fn region_px(orientation: Orientation, r: &Region) -> Option<(i32, i32, i32, i32)> {
    if !r.valid() {
        return None;
    }
    let (w, h) = size(orientation);
    let (w, h) = (w as i32, h as i32);
    Some((
        r.x0 as i32 * w / 1000,
        r.y0 as i32 * h / 1000,
        r.x1 as i32 * w / 1000,
        r.y1 as i32 * h / 1000,
    ))
}

/// Wrap width and line limit for a quote (with or without a source line) in `qbox`: the one place
/// `away_with` and [`quote_fits_in`] take them from, so they cannot drift. `Implicit` is exactly
/// [`quote_limits`]. A region gives its width and height less the block's padding on every side
/// (and the who/source lines), capped at the implicit limits; `None` when nothing fits (invalid
/// region, too narrow, or not one line tall).
fn box_limits(orientation: Orientation, qbox: &QuoteBox, has_source: bool) -> Option<(i32, usize)> {
    let (cap_w, cap_lines) = quote_limits(orientation);
    let QuoteBox::Region(r) = qbox else {
        return Some((cap_w, cap_lines));
    };
    let (x0, y0, x1, y1) = region_px(orientation, r)?;
    let width = (x1 - x0 - 2 * BOX_PAD).min(cap_w);
    let room = y1 - y0 - 2 * BOX_PAD - block_height(0, has_source);
    let lines = ((room / QUOTE_LH).max(0) as usize).min(cap_lines);
    (width >= MIN_REGION_W && lines >= 1).then_some((width, lines))
}

/// Whether the quote's text wraps within the orientation's line limit (and is not blank), i.e.
/// whether [`away_with`] shows it whole. Callers skip quotes that do not fit.
pub fn quote_fits(fonts: &Fonts, orientation: Orientation, q: &Quote) -> bool {
    quote_fits_in(fonts, orientation, &QuoteBox::Implicit, q)
}

/// [`quote_fits`] against a quote box: the wrap width and line limit come from the box.
pub fn quote_fits_in(fonts: &Fonts, orientation: Orientation, qbox: &QuoteBox, q: &Quote) -> bool {
    let has_source = q.source.as_deref().is_some_and(|s| !s.trim().is_empty());
    let Some((tw, max_lines)) = box_limits(orientation, qbox, has_source) else {
        return false;
    };
    let text = q.text.trim();
    !text.is_empty() && fonts.wrap(Weight::Medium, text, QUOTE_PX, tw).len() <= max_lines
}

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
    // A quote whose box cannot hold even one line is never drawn.
    let quote = content.quote.as_ref().and_then(|q| {
        let has_source = q.source.as_deref().is_some_and(|s| !s.trim().is_empty());
        box_limits(orientation, &content.quote_box, has_source).map(|l| (q, l))
    });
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
        // A white chip, fading out at its edges like the quote box, keeps the line readable on any
        // image.
        let tw = fonts.measure(Weight::Regular, &left, 32.0);
        let (cw, ch) = (tw + 48, 56);
        let (cx, cy) = ((wi - cw) / 2, hi - 40 - ch);
        let (ow, oh) = (cw + 2 * CHIP_FADE, ch + 2 * CHIP_FADE);
        s.blend_coverage(
            &fade_box(ow, oh, CHIP_FADE),
            ow as u32,
            oh as u32,
            cx - CHIP_FADE,
            cy - CHIP_FADE,
            255,
        );
        fonts.draw(&mut s, Weight::Regular, &left, 32.0, cx + 24, cy + 38, 0x30);
    } else {
        centre(&mut s, Weight::Regular, &left, 32.0, hi - 60, 0x50);
    }
    if let Some((q, (tw, max_lines))) = quote {
        let mut lines = fonts.wrap(Weight::Medium, q.text.trim(), QUOTE_PX, tw);
        if lines.len() > max_lines {
            lines.truncate(max_lines);
            if let Some(l) = lines.last_mut() {
                *l = fonts.ellipsize(Weight::Medium, &format!("{l}…"), QUOTE_PX, tw);
            }
        }
        let source = q.source.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let block_h = block_height(lines.len(), source.is_some());
        // The block is centred in its box: the whole screen for the implicit centre block, else
        // the region (`cx2` is twice the horizontal centre, so the implicit case is the old
        // `(wi - tw) / 2` exactly).
        let (mut cx2, want) = match &content.quote_box {
            QuoteBox::Region(r) => {
                let (x0, y0, x1, y1) = region_px(orientation, r).unwrap_or((0, 0, wi, hi));
                (x0 + x1, y0 + (y1 - y0 - block_h) / 2)
            }
            QuoteBox::Implicit => (wi, (hi - block_h) / 2),
        };
        // Keep the whole box (with the fade when there is an image) on screen and clear of the
        // "Left at" chip (image) or line (no image).
        let pad = if image.is_some() { BOX_PAD + FADE } else { 0 };
        let floor = if image.is_some() {
            hi - 40 - 56 - CHIP_FADE - CHIP_GAP
        } else {
            hi - 60
        };
        let top = want.min(floor - pad - block_h).max(pad).max(0);
        if image.is_some() {
            let (iw, ih) = (tw + 2 * BOX_PAD, block_h + 2 * BOX_PAD);
            let (ow, oh) = (iw + 2 * FADE, ih + 2 * FADE);
            // Slide the box (and its text) horizontally to keep the fade fully on screen.
            let ox0 = (cx2 - ow) / 2;
            let ox = ox0.min(wi - ow).max(0);
            cx2 += 2 * (ox - ox0);
            let oy = top - BOX_PAD - FADE;
            s.blend_coverage(&fade_box(ow, oh, FADE), ow as u32, oh as u32, ox, oy, 255);
        }
        let qcentre = |s: &mut Surface, wt: Weight, t: &str, px: f32, y: i32, g: u8| {
            let t = fonts.ellipsize(wt, t, px, wi - 80);
            let tw = fonts.measure(wt, &t, px);
            fonts.draw(s, wt, &t, px, (cx2 - tw) / 2, y, g);
        };
        let mut y = top + 50;
        for l in &lines {
            qcentre(&mut s, Weight::Medium, l, QUOTE_PX, y, 0);
            y += QUOTE_LH;
        }
        y += 4;
        if !q.who.trim().is_empty() {
            qcentre(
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
            qcentre(&mut s, Weight::Regular, &src, SRC_PX, y + 60, 0x50);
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

    fn q(t: &str) -> Quote {
        Quote {
            text: t.into(),
            who: "w".into(),
            source: None,
        }
    }

    #[test]
    fn quote_fits_rejects_long_and_accepts_short_in_both_orientations() {
        let f = Fonts::embedded();
        let long = q(&"lorem ipsum dolor ".repeat(84));
        let short = q("Two short lines of a quote that wraps once or twice at most here.");
        for o in [Orientation::Portrait, Orientation::Landscape] {
            assert!(!quote_fits(&f, o, &long), "{o:?}");
            assert!(quote_fits(&f, o, &short), "{o:?}");
            assert!(!quote_fits(&f, o, &q("  ")), "blank never fits");
        }
    }

    #[test]
    fn quote_fits_is_per_orientation() {
        let f = Fonts::embedded();
        let (ltw, _) = quote_limits(Orientation::Landscape);
        let (ptw, _) = quote_limits(Orientation::Portrait);
        // Grow a quote word by word until it wraps to exactly 8 lines at the landscape width.
        let mut text = String::new();
        let mut n = 0;
        while n < 8 {
            text.push_str("measure ");
            n = f.wrap(Weight::Medium, text.trim(), QUOTE_PX, ltw).len();
        }
        assert_eq!(n, 8, "word steps are small enough to land on 8 lines");
        let quote = q(&text);
        assert!(!quote_fits(&f, Orientation::Landscape, &quote));
        let p_lines = f.wrap(Weight::Medium, text.trim(), QUOTE_PX, ptw).len();
        assert_eq!(quote_fits(&f, Orientation::Portrait, &quote), p_lines <= 10);
        assert!(p_lines >= 8, "narrower portrait wraps at least as much");
    }

    const TOP_BAND: Region = Region {
        x0: 0,
        y0: 0,
        x1: 1000,
        y1: 250,
        weight: 1,
    };
    const BOTTOM_BAND: Region = Region {
        x0: 0,
        y0: 750,
        x1: 1000,
        y1: 1000,
        weight: 1,
    };

    #[test]
    fn implicit_box_is_the_old_fit_check_and_regions_are_stricter() {
        let f = Fonts::embedded();
        let mid = q("Seven words are plenty for a short quote here.");
        let long = q(&"lorem ipsum dolor ".repeat(20));
        for o in [Orientation::Portrait, Orientation::Landscape] {
            for qu in [&mid, &long, &q("  ")] {
                assert_eq!(
                    quote_fits_in(&f, o, &QuoteBox::Implicit, qu),
                    quote_fits(&f, o, qu)
                );
                // A band never admits more than the implicit box does.
                let band = QuoteBox::Region(BOTTOM_BAND);
                assert!(!quote_fits_in(&f, o, &band, qu) || quote_fits(&f, o, qu));
            }
            let (_, cap) = quote_limits(o);
            let (_, lines) = box_limits(o, &QuoteBox::Region(BOTTOM_BAND), false).unwrap();
            assert!(lines >= 1 && lines <= cap);
            // A sliver or an invalid region holds nothing.
            let thin = Region {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 1000,
                weight: 1,
            };
            assert!(!quote_fits_in(&f, o, &QuoteBox::Region(thin), &mid));
            let bad = Region { x1: 0, ..thin };
            assert!(!quote_fits_in(&f, o, &QuoteBox::Region(bad), &mid));
        }
        // A source line costs room: a band that holds the quote may not once a source is added.
        let o = Orientation::Landscape;
        let (_, no_src) = box_limits(o, &QuoteBox::Region(TOP_BAND), false).unwrap();
        let src = box_limits(o, &QuoteBox::Region(TOP_BAND), true);
        assert!(src.is_none_or(|(_, n)| n <= no_src));
    }

    #[test]
    fn region_block_sits_in_its_region_above_the_chip() {
        let f = Fonts::embedded();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let (w, h) = size(o);
            let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
            img.resize(img.len() + (w * h) as usize, 0x80);
            let ink_rows = |b: Region| {
                let c = AwayContent {
                    image: Some(img.clone()),
                    quote: Some(q("A quote.")),
                    quote_box: QuoteBox::Region(b),
                };
                assert!(quote_fits_in(
                    &f,
                    o,
                    &c.quote_box,
                    c.quote.as_ref().unwrap()
                ));
                let fr = away_with(&f, o, "14:05", &c);
                let chip_top = h - 40 - 56 - (CHIP_FADE + CHIP_GAP) as u32;
                (0..chip_top)
                    .filter(|&y| {
                        (w / 2 - 100..w / 2 + 100).any(|x| fr.surface.pixel(x, y) != Some(0x80))
                    })
                    .collect::<Vec<_>>()
            };
            let (top, bottom) = (ink_rows(TOP_BAND), ink_rows(BOTTOM_BAND));
            assert!(top[0] < bottom[0], "top sits above bottom");
            assert!(*top.last().unwrap() < h / 2);
            assert!(
                bottom[0] > h / 2 - 1,
                "bottom block starts in the lower half"
            );
            assert!(
                *bottom.last().unwrap() as i32 <= h as i32 - 40 - 56 - CHIP_FADE - CHIP_GAP,
                "box ends above the chip"
            );
            // A left-hand column pulls the text left of the screen centre.
            let col = Region {
                x0: 0,
                y0: 300,
                x1: 400,
                y1: 700,
                weight: 1,
            };
            let c = AwayContent {
                image: Some(img.clone()),
                quote: Some(q("A quote.")),
                quote_box: QuoteBox::Region(col),
            };
            let fr = away_with(&f, o, "14:05", &c);
            let right_half_clean =
                (w / 2 + 50..w).all(|x| (0..h - 200).all(|y| fr.surface.pixel(x, y) == Some(0x80)));
            assert!(
                right_half_clean,
                "{o:?}: column text stays in the left part"
            );
            // A quote that fits no line of its box is dropped, not drawn.
            let thin = Region { x1: 100, ..col };
            let c = AwayContent {
                quote_box: QuoteBox::Region(thin),
                ..c
            };
            let plain = away_with(
                &f,
                o,
                "14:05",
                &AwayContent {
                    quote: None,
                    ..c.clone()
                },
            );
            assert_eq!(
                away_with(&f, o, "14:05", &c).surface.data(),
                plain.surface.data()
            );
        }
    }

    #[test]
    fn fade_ramps_from_edge_to_opaque() {
        let v = fade_box(10, 10, 4);
        assert!(v[0] < 100, "corner is nearly clear");
        assert!(v[4 * 10 + 4] == 255, "inside the band is opaque");
        assert!(v[5] < v[10 + 5] && v[10 + 5] < v[2 * 10 + 5]);
    }
}
