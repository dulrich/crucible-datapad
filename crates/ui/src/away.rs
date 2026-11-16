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
/// Depth of the "Left at" chip's footprint from its screen edge: the 40 px margin, the 56 px chip, its
/// fade and the gap to the quote box. Exported for the annotator's band (drift-tested).
pub const CHIP_FOOTPRINT: i32 = 40 + 56 + CHIP_FADE + CHIP_GAP;
/// Padding between a quote block and its opaque box, exported for the annotator.
pub const QUOTE_BOX_PAD: i32 = BOX_PAD;
/// Least distance a quote block keeps from a screen edge: its box pad plus the fade band, so the
/// box with its fade stays on screen.
pub const QUOTE_EDGE_PAD: i32 = BOX_PAD + FADE;
/// Depth of the quote-free band on the chip's side: the chip footprint plus the edge pad.
pub const CHIP_BAND: i32 = CHIP_FOOTPRINT + QUOTE_EDGE_PAD;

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

/// Which screen edge the "Left at" chip takes for a quote region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChipSide {
    Top,
    Bottom,
}

/// The chip side and the usable rect (x0, y0, x1, y1) for the quote *text block* in a region: the
/// region inset by the box pad, clipped to the screen-edge pad and, on the chip's side, to the chip
/// band ([`CHIP_BAND`] deep). The chip goes at the bottom unless the top band costs the region
/// strictly less height than the bottom one (a tie stays at the bottom). `None` for an invalid
/// region; the rect may be empty.
pub(crate) fn region_usable(
    orientation: Orientation,
    r: &Region,
) -> Option<(ChipSide, (i32, i32, i32, i32))> {
    let (x0, y0, x1, y1) = region_px(orientation, r)?;
    let (w, h) = size(orientation);
    let (w, h) = (w as i32, h as i32);
    let rect = |side: ChipSide| {
        let (top, bottom) = match side {
            ChipSide::Top => (CHIP_BAND, QUOTE_EDGE_PAD),
            ChipSide::Bottom => (QUOTE_EDGE_PAD, CHIP_BAND),
        };
        (
            (x0 + BOX_PAD).max(QUOTE_EDGE_PAD),
            (y0 + BOX_PAD).max(top),
            (x1 - BOX_PAD).min(w - QUOTE_EDGE_PAD),
            (y1 - BOX_PAD).min(h - bottom),
        )
    };
    let (t, b) = (rect(ChipSide::Top), rect(ChipSide::Bottom));
    if t.3 - t.1 > b.3 - b.1 {
        Some((ChipSide::Top, t))
    } else {
        Some((ChipSide::Bottom, b))
    }
}

/// Wrap width and line limit for a quote (with or without a source line) in `qbox`: the one place
/// `away_with` and [`quote_fits_in`] take them from, so they cannot drift. `Implicit` is exactly
/// [`quote_limits`]. A region gives the width and height of its usable rect (see
/// [`region_usable`]) less the who/source lines, capped at the implicit limits; `None` when nothing fits (invalid
/// region, too narrow, or not one line tall).
fn box_limits(orientation: Orientation, qbox: &QuoteBox, has_source: bool) -> Option<(i32, usize)> {
    let (cap_w, cap_lines) = quote_limits(orientation);
    let QuoteBox::Region(r) = qbox else {
        return Some((cap_w, cap_lines));
    };
    let (_, (x0, y0, x1, y1)) = region_usable(orientation, r)?;
    let width = (x1 - x0).min(cap_w);
    let room = y1 - y0 - block_height(0, has_source);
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
    // Only a region quote moves the chip; everything else keeps it at the bottom.
    let usable = match (&content.quote_box, &quote) {
        (QuoteBox::Region(r), Some(_)) => region_usable(orientation, r),
        _ => None,
    };
    let side = usable.map_or(ChipSide::Bottom, |(s, _)| s);
    if image.is_some() {
        // A white chip, fading out at its edges like the quote box, keeps the line readable on any
        // image.
        let tw = fonts.measure(Weight::Regular, &left, 32.0);
        let (cw, ch) = (tw + 48, 56);
        let cy = match side {
            ChipSide::Top => 40,
            ChipSide::Bottom => hi - 40 - ch,
        };
        let cx = (wi - cw) / 2;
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
        let y = match side {
            ChipSide::Top => 78,
            ChipSide::Bottom => hi - 60,
        };
        centre(&mut s, Weight::Regular, &left, 32.0, y, 0x50);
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
        let (mut cx2, want) = match usable {
            Some((_, (x0, y0, x1, y1))) => (x0 + x1, y0 + (y1 - y0 - block_h) / 2),
            None => (wi, (hi - block_h) / 2),
        };
        // Keep the whole box (with the fade when there is an image) on screen and clear of the
        // "Left at" chip (image) or line (no image).
        let pad = if image.is_some() { BOX_PAD + FADE } else { 0 };
        let floor = if image.is_some() {
            hi - 40 - 56 - CHIP_FADE - CHIP_GAP
        } else {
            hi - 60
        };
        // A region's rect already clears the edges and the chip, so its block sits where centred.
        let top = if usable.is_some() {
            want
        } else {
            want.min(floor - pad - block_h).max(pad).max(0)
        };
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

    /// Rows (inclusive span) holding pixels that differ from the flat 0x80 image, restricted to
    /// columns `xs`, over rows `ys`.
    fn ink_span(
        fr: &Frame,
        xs: std::ops::Range<u32>,
        ys: std::ops::Range<u32>,
    ) -> Option<(u32, u32)> {
        let rows: Vec<u32> = ys
            .filter(|&y| xs.clone().any(|x| fr.surface.pixel(x, y) != Some(0x80)))
            .collect();
        Some((*rows.first()?, *rows.last()?))
    }

    #[test]
    fn region_quote_ink_stays_in_its_region_and_the_chip_moves_away() {
        let f = Fonts::embedded();
        let reg = |y0, y1| Region {
            x0: 100,
            y0,
            x1: 900,
            y1,
            weight: 1,
        };
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let (w, h) = size(o);
            let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
            img.resize(img.len() + (w * h) as usize, 0x80);
            // (region, expected chip side)
            for (r, side) in [
                (reg(0, 250), ChipSide::Bottom),
                (reg(375, 625), ChipSide::Bottom),
                (reg(750, 1000), ChipSide::Top),
            ] {
                let c = AwayContent {
                    image: Some(img.clone()),
                    quote: Some(q("A quote.")),
                    quote_box: QuoteBox::Region(r),
                };
                assert!(quote_fits_in(
                    &f,
                    o,
                    &c.quote_box,
                    c.quote.as_ref().unwrap()
                ));
                let (s, _) = region_usable(o, &r).unwrap();
                assert_eq!(s, side, "{o:?} {r:?}");
                let fr = away_with(&f, o, "14:05", &c);
                let (_, y0, _, y1) = region_px(o, &r).unwrap();
                // The chip band on its side, plus the opposite side's pad band, hold no quote
                // ink or fade: look only between the chip's fade edge and the far screen pad.
                let (lo, hi) = match side {
                    ChipSide::Top => (CHIP_FOOTPRINT as u32, h),
                    ChipSide::Bottom => (0, h - CHIP_FOOTPRINT as u32),
                };
                let (a, b) = ink_span(&fr, w / 2 - 100..w / 2 + 100, lo..hi).unwrap();
                assert!(
                    a as i32 >= y0 - FADE && b as i32 <= y1 + FADE,
                    "{o:?} {r:?}: ink {a}..{b} outside region {y0}..{y1}"
                );
                // The chip's opaque corner is on its own edge (white on the grey image).
                let corner = match side {
                    ChipSide::Top => 40 + 28,
                    ChipSide::Bottom => h - 40 - 56 + 28,
                };
                let cw = f.measure(Weight::Regular, "Left at 14:05", 32.0) + 48;
                let cx = (w as i32 - cw) / 2;
                assert_eq!(
                    fr.surface.pixel(cx as u32 + 10, corner),
                    Some(255),
                    "{o:?} {r:?}: chip on its side"
                );
            }
        }
    }

    #[test]
    fn column_quote_stays_in_its_column_and_a_thin_region_drops_it() {
        let f = Fonts::embedded();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let (w, h) = size(o);
            let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
            img.resize(img.len() + (w * h) as usize, 0x80);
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
            let (_, _, rx1, _) = region_px(o, &col).unwrap();
            let right_clean = (rx1 as u32 + FADE as u32..w).all(|x| {
                (CHIP_BAND as u32..h - CHIP_BAND as u32)
                    .all(|y| fr.surface.pixel(x, y) == Some(0x80))
            });
            assert!(right_clean, "{o:?}: column ink stays in the column");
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
