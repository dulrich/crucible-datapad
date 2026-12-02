//! Away screen: a static frame shown while the power key has put the session away.

use crate::canvas::Canvas;
use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation};
use feeds::models::{Quote, Region};

use crate::reader::parse_pgm;

/// "Away" plus the return hint and the time the session was left (e.g. "14:05"). No targets and no
/// dynamic rects: the frame is drawn once and left on the panel.
pub fn away(fonts: &Fonts, orientation: Orientation, left_at: &str) -> Frame {
    let mut c = Canvas::new(fonts, orientation);
    let (wi, hi) = (c.s.width() as i32, c.s.height() as i32);
    let mid = hi / 2;
    c.fit_mid(Weight::Bold, "Away", 120.0, wi, mid - 40, wi - 80, 0);
    c.fit_mid(
        Weight::Medium,
        "Press power to return",
        40.0,
        wi,
        mid + 40,
        wi - 80,
        0x30,
    );
    c.fit_mid(
        Weight::Regular,
        &format!("Left at {left_at}"),
        32.0,
        wi,
        mid + 100,
        wi - 80,
        0x50,
    );
    c.finish(Vec::new(), 1)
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
    /// The quote size the block is laid out in; the selection fits against the same value.
    pub size: QuoteSize,
}

impl Default for AwayContent {
    fn default() -> Self {
        AwayContent {
            image: None,
            quote: None,
            quote_box: QuoteBox::Implicit,
            size: QuoteSize::A,
        }
    }
}

/// Where a quote may sit: the implicit centre block (an unassessed image, or a quote on the plain
/// frame; today's widths, limits and placement) or a region in 0..=1000 frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuoteBox {
    /// The centre block over an image that has no assessed regions (the tighter envelope: the box
    /// and its fade stay clear of the screen edges and the chip). Drawn without an image it
    /// takes the plain envelope.
    #[default]
    Implicit,
    /// The centre block on the plain frame (no image): the full screen less a top margin and the
    /// "Left at" line.
    Plain,
    Region(Region),
}

const WHO_PX: f32 = 36.0;
const SRC_PX: f32 = 28.0;
/// Padding between the quote block and its box, and the width of the fading edge band (size A).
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
/// Padding between a quote block and its opaque box, exported for the annotator (size A).
pub const QUOTE_BOX_PAD: i32 = BOX_PAD;
/// Least distance a quote block keeps from a screen edge: its box pad plus the fade band, so the
/// box with its fade stays on screen (size A).
pub const QUOTE_EDGE_PAD: i32 = BOX_PAD + FADE;
/// Depth of the quote-free band on the chip's side: the chip footprint plus the edge pad (size A).
pub const CHIP_BAND: i32 = CHIP_FOOTPRINT + QUOTE_EDGE_PAD;

/// Top margin of the ink on the plain frame, and the clearance kept between the quote block's ink
/// and the "Left at" line's ink above the bottom.
const PLAIN_TOP: i32 = 40;
const PLAIN_CLEAR: i32 = 16;
/// Height of the "Left at" line's ink above its baseline (`hi - 60`).
const LEFT_ASC: i32 = 26;

/// A quote size: the quote text size, line height, box padding and fade width. `A` is the shipped
/// layout; `B` and `C` are the smaller trial sizes picked in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuoteSize {
    #[default]
    A,
    B,
    C,
}

impl QuoteSize {
    /// The Settings segments, in segment order.
    pub const ALL: [QuoteSize; 3] = [QuoteSize::A, QuoteSize::B, QuoteSize::C];

    /// The segment index (the `state.json` encoding).
    pub fn index(self) -> u8 {
        self as u8
    }

    /// The index's size (`None`: no such segment).
    pub fn from_index(i: u8) -> Option<QuoteSize> {
        Self::ALL.get(usize::from(i)).copied()
    }

    /// The letter shown in Settings and the diagnostic.
    pub fn name(self) -> &'static str {
        ["A", "B", "C"][usize::from(self.index())]
    }

    fn style(self) -> Style {
        match self {
            QuoteSize::A => Style {
                px: 54.0,
                lh: 70,
                pad: 40,
                fade: 48,
            },
            QuoteSize::B => Style {
                px: 50.0,
                lh: 65,
                pad: 32,
                fade: 40,
            },
            QuoteSize::C => Style {
                px: 46.0,
                lh: 60,
                pad: 24,
                fade: 32,
            },
        }
    }
}

/// The numbers of a [`QuoteSize`].
#[derive(Clone, Copy)]
struct Style {
    px: f32,
    lh: i32,
    pad: i32,
    fade: i32,
}

impl Style {
    /// Distance from a block's top to its first baseline.
    fn asc(self) -> i32 {
        self.px as i32 - 4
    }
    /// Distance from a block's top to the top of its first line's ink (ascenders).
    fn ink_top(self) -> i32 {
        self.asc() - self.px as i32 * 4 / 5
    }
    /// Distance from a block's top to the bottom of its last ink (descenders of the who line, or
    /// of the source line when present) for `lines` quote lines.
    fn ink_bottom(self, lines: usize, has_source: bool) -> i32 {
        let below = if has_source {
            60 + SRC_PX as i32 / 4
        } else {
            20 + WHO_PX as i32 / 4
        };
        self.asc() + lines as i32 * self.lh + 4 + below
    }
    /// Least distance a quote block keeps from a screen edge: its box pad plus the fade band.
    fn edge(self) -> i32 {
        self.pad + self.fade
    }
}

/// Quote wrap width cap for an orientation.
fn width_cap(orientation: Orientation) -> i32 {
    let (w, _) = size(orientation);
    (w as i32 - 220).min(1000)
}

/// The nominal height of a quote block of `lines` text lines, with the who line (and the source
/// line when present): what centring uses. The ink reaches a little below it; the envelope
/// ([`Geom`]) is measured to the ink.
fn block_height(st: Style, lines: usize, has_source: bool) -> i32 {
    lines as i32 * st.lh + 24 + 44 + if has_source { 40 } else { 0 }
}

/// The geometry a quote is fitted to and painted in: the wrap width, the least block top, the
/// lowest ink row and the line limit that follows. `away_with` and [`quote_fits_in`] both take it
/// from [`geometry`], so selection and layout cannot drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geom {
    tw: i32,
    /// Least block top.
    top_min: i32,
    /// Lowest row the block's ink may reach.
    bot_max: i32,
    lines: usize,
    /// The usable rect and chip side, for a region.
    rect: Option<(ChipSide, (i32, i32, i32, i32))>,
}

impl Geom {
    /// The block top for a block centred at `want`, kept inside the envelope.
    fn place(&self, st: Style, want: i32, lines: usize, has_source: bool) -> i32 {
        let hi = self.bot_max - st.ink_bottom(lines, has_source);
        want.min(hi).max(self.top_min)
    }
}

/// The geometry of `qbox` in `orientation` at `size`; `over_image` selects the implicit block's
/// envelope (an unassessed image) over the plain frame's. `None` when nothing fits (invalid
/// region, too narrow, or not one line tall).
fn geometry(
    orientation: Orientation,
    qbox: &QuoteBox,
    size_: QuoteSize,
    over_image: bool,
    has_source: bool,
) -> Option<Geom> {
    let st = size_.style();
    let (_, h) = size(orientation);
    let hi = h as i32;
    let cap_w = width_cap(orientation);
    let (tw, top_min, bot_max, rect) = match qbox {
        QuoteBox::Region(r) => {
            let (side, (x0, y0, x1, y1)) = region_usable(orientation, r, size_)?;
            // A region keeps its usable-rect height measured to the nominal block: the ink
            // reaches `slack` below it, inside the box pad that the rect is already inset by.
            let slack = st.ink_bottom(0, has_source) - block_height(st, 0, has_source);
            (
                (x1 - x0).min(cap_w),
                y0,
                y1 + slack,
                Some((side, (x0, y0, x1, y1))),
            )
        }
        QuoteBox::Plain => {
            let (a, b, c) = plain_geom(st, hi, cap_w);
            (a, b, c, None)
        }
        QuoteBox::Implicit if over_image => {
            let e = st.edge();
            (cap_w, e, hi - CHIP_FOOTPRINT - e, None)
        }
        QuoteBox::Implicit => {
            let (a, b, c) = plain_geom(st, hi, cap_w);
            (a, b, c, None)
        }
    };
    let room = bot_max - top_min - st.ink_bottom(0, has_source);
    let lines = (room / st.lh).max(0) as usize;
    let ok = lines >= 1 && (rect.is_none() || tw >= MIN_REGION_W);
    ok.then_some(Geom {
        tw,
        top_min,
        bot_max,
        lines,
        rect,
    })
}

fn plain_geom(st: Style, hi: i32, cap_w: i32) -> (i32, i32, i32) {
    (
        cap_w,
        PLAIN_TOP - st.ink_top(),
        hi - 60 - LEFT_ASC - PLAIN_CLEAR,
    )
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
/// band (the chip footprint plus the edge pad deep). The chip goes at the bottom unless the top
/// band costs the region strictly less height than the bottom one (a tie stays at the bottom).
/// The side is always chosen from size A's pads, so a region drawn against A's band keeps its
/// chip side at every size; the rect is then computed with `size`'s pads on that side. `None` for
/// an invalid region; the rect may be empty.
pub(crate) fn region_usable(
    orientation: Orientation,
    r: &Region,
    size_: QuoteSize,
) -> Option<(ChipSide, (i32, i32, i32, i32))> {
    let (x0, y0, x1, y1) = region_px(orientation, r)?;
    let (w, h) = size(orientation);
    let (w, h) = (w as i32, h as i32);
    let rect = |st: Style, side: ChipSide| {
        let band = CHIP_FOOTPRINT + st.edge();
        let (top, bottom) = match side {
            ChipSide::Top => (band, st.edge()),
            ChipSide::Bottom => (st.edge(), band),
        };
        (
            (x0 + st.pad).max(st.edge()),
            (y0 + st.pad).max(top),
            (x1 - st.pad).min(w - st.edge()),
            (y1 - st.pad).min(h - bottom),
        )
    };
    let a = QuoteSize::A.style();
    let (t, b) = (rect(a, ChipSide::Top), rect(a, ChipSide::Bottom));
    let side = if t.3 - t.1 > b.3 - b.1 {
        ChipSide::Top
    } else {
        ChipSide::Bottom
    };
    Some((side, rect(size_.style(), side)))
}

/// Whether the quote's text wraps within its box's line limit (and is not blank), i.e. whether
/// [`away_with`] shows it whole. Callers skip quotes that do not fit. This is the implicit block
/// over an image; see [`quote_fits_in`].
pub fn quote_fits(fonts: &Fonts, orientation: Orientation, size_: QuoteSize, q: &Quote) -> bool {
    quote_fits_in(fonts, orientation, &QuoteBox::Implicit, size_, q)
}

/// [`quote_fits`] against a quote box: the wrap width and line limit come from the box's
/// geometry, the same one [`away_with`] draws in. `QuoteBox::Plain` is the no-image screen,
/// `Implicit` the centre block over an image.
pub fn quote_fits_in(
    fonts: &Fonts,
    orientation: Orientation,
    qbox: &QuoteBox,
    size_: QuoteSize,
    q: &Quote,
) -> bool {
    let has_source = q.source.as_deref().is_some_and(|s| !s.trim().is_empty());
    let Some(g) = geometry(orientation, qbox, size_, true, has_source) else {
        return false;
    };
    let text = q.text.trim();
    !text.is_empty()
        && fonts
            .wrap(Weight::Medium, text, size_.style().px, g.tw)
            .len()
            <= g.lines
}

/// The line limit of a quote box (with or without a source line): the plain frame's for
/// `QuoteBox::Plain`, the over-image block's for `Implicit`. For tests and reports; `None` when
/// nothing fits.
pub fn quote_line_cap(
    orientation: Orientation,
    qbox: &QuoteBox,
    size_: QuoteSize,
    has_source: bool,
) -> Option<usize> {
    geometry(orientation, qbox, size_, true, has_source).map(|g| g.lines)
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
    let st = content.size.style();
    let image = content
        .image
        .as_deref()
        .and_then(parse_pgm)
        .filter(|&(iw, ih, _)| (iw, ih) == (w, h));
    // A quote whose box cannot hold even one line is never drawn.
    let quote = content.quote.as_ref().and_then(|q| {
        let has_source = q.source.as_deref().is_some_and(|s| !s.trim().is_empty());
        geometry(
            orientation,
            &content.quote_box,
            content.size,
            image.is_some(),
            has_source,
        )
        .map(|g| (q, g))
    });
    if image.is_none() && quote.is_none() {
        return away(fonts, orientation, left_at);
    }
    let mut c = Canvas::new(fonts, orientation);
    let (wi, hi) = (w as i32, h as i32);
    if let Some((iw, ih, px)) = image {
        c.s.blit(px, iw, ih, 0, 0);
    }
    let left = format!("Left at {left_at}");
    // Only a region quote moves the chip; everything else keeps it at the bottom.
    let usable = quote.as_ref().and_then(|(_, g)| g.rect);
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
        c.s.blend_coverage(
            &fade_box(ow, oh, CHIP_FADE),
            ow as u32,
            oh as u32,
            cx - CHIP_FADE,
            cy - CHIP_FADE,
            255,
        );
        c.text(Weight::Regular, &left, 32.0, cx + 24, cy + 38, 0x30);
    } else {
        let y = match side {
            ChipSide::Top => 78,
            ChipSide::Bottom => hi - 60,
        };
        c.fit_mid(Weight::Regular, &left, 32.0, wi, y, wi - 80, 0x50);
    }
    if let Some((q, g)) = quote {
        let tw = g.tw;
        // The geometry's line limit is what the selection fitted against; a quote that was not
        // checked (a caller drawing straight) is cut with an ellipsis rather than overflow.
        let mut lines = fonts.wrap(Weight::Medium, q.text.trim(), st.px, tw);
        if lines.len() > g.lines {
            lines.truncate(g.lines);
            if let Some(l) = lines.last_mut() {
                *l = fonts.ellipsize(Weight::Medium, &format!("{l}…"), st.px, tw);
            }
        }
        let source = q.source.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let block_h = block_height(st, lines.len(), source.is_some());
        // The block is centred in its box: the whole screen for the implicit centre block, else
        // the region (`cx2` is twice the horizontal centre, so the implicit case is the old
        // `(wi - tw) / 2` exactly).
        let (mut cx2, want) = match usable {
            Some((_, (x0, y0, x1, y1))) => (x0 + x1, y0 + (y1 - y0 - block_h) / 2),
            None => (wi, (hi - block_h) / 2),
        };
        // Keep the block's ink inside the envelope (on screen, and clear of the "Left at" chip or
        // line; a region's rect already clears them).
        let top = g.place(st, want, lines.len(), source.is_some());
        if image.is_some() {
            let (iw, ih) = (tw + 2 * st.pad, block_h + 2 * st.pad);
            let (ow, oh) = (iw + 2 * st.fade, ih + 2 * st.fade);
            // Slide the box (and its text) horizontally to keep the fade fully on screen.
            let ox0 = (cx2 - ow) / 2;
            let ox = ox0.min(wi - ow).max(0);
            cx2 += 2 * (ox - ox0);
            let oy = top - st.pad - st.fade;
            c.s.blend_coverage(
                &fade_box(ow, oh, st.fade),
                ow as u32,
                oh as u32,
                ox,
                oy,
                255,
            );
        }
        // Who and source fit the quote's own width inside a region; the implicit block keeps the
        // frame-wide limit.
        let line_w = if usable.is_some() { tw } else { wi - 80 };
        let mut y = top + st.asc();
        for l in &lines {
            c.fit_mid(Weight::Medium, l, st.px, cx2, y, line_w, 0);
            y += st.lh;
        }
        y += 4;
        if !q.who.trim().is_empty() {
            c.fit_mid(
                Weight::Medium,
                &format!("— {}", q.who.trim()),
                WHO_PX,
                cx2,
                y + 20,
                line_w,
                0x30,
            );
        }
        if let Some(src) = source {
            let src = fonts.ellipsize(Weight::Regular, src, SRC_PX, tw);
            c.fit_mid(Weight::Regular, &src, SRC_PX, cx2, y + 60, line_w, 0x50);
        }
    }
    c.finish(Vec::new(), 1)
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
            ..Quote::default()
        }
    }

    const A: QuoteSize = QuoteSize::A;
    const SIZES: [QuoteSize; 3] = QuoteSize::ALL;
    const ORIENTS: [Orientation; 2] = [Orientation::Portrait, Orientation::Landscape];

    #[test]
    fn quote_fits_rejects_long_and_accepts_short_in_both_orientations() {
        let f = Fonts::embedded();
        let long = q(&"lorem ipsum dolor ".repeat(84));
        let short = q("Two short lines of a quote that wraps once or twice at most here.");
        for o in ORIENTS {
            for z in SIZES {
                assert!(!quote_fits(&f, o, z, &long), "{o:?} {z:?}");
                assert!(quote_fits(&f, o, z, &short), "{o:?} {z:?}");
                assert!(!quote_fits(&f, o, z, &q("  ")), "blank never fits");
            }
        }
    }

    /// A quote that wraps to exactly `n` lines at width `tw` and size `z`.
    fn quote_of_lines(f: &Fonts, z: QuoteSize, tw: i32, n: usize, src: bool) -> Quote {
        let mut text = String::new();
        let mut got = 0;
        while got < n {
            text.push_str("measure ");
            got = f.wrap(Weight::Medium, text.trim(), z.style().px, tw).len();
        }
        assert_eq!(got, n, "word steps are small enough to land on {n} lines");
        Quote {
            text,
            who: "w".into(),
            source: src.then(|| "Source".into()),
            ..Quote::default()
        }
    }

    #[test]
    fn caps_derive_from_the_box_height_not_a_fixed_count() {
        // The plain screen takes more than the old 10 / 7, and the over-image block fewer than
        // plain; B and C take at least as many as A.
        for o in ORIENTS {
            for src in [false, true] {
                let plain = |z| quote_line_cap(o, &QuoteBox::Plain, z, src).unwrap();
                let img = |z| quote_line_cap(o, &QuoteBox::Implicit, z, src).unwrap();
                let old = if o == Orientation::Portrait { 10 } else { 7 };
                assert!(plain(A) > old, "{o:?} src {src}");
                assert!(img(A) <= plain(A), "{o:?}");
                assert!(
                    plain(QuoteSize::B) >= plain(A) && plain(QuoteSize::C) >= plain(QuoteSize::B)
                );
                eprintln!(
                    "caps {o:?} src {src}: plain A/B/C {}/{}/{}, implicit-over-image {}/{}/{}",
                    plain(A),
                    plain(QuoteSize::B),
                    plain(QuoteSize::C),
                    img(A),
                    img(QuoteSize::B),
                    img(QuoteSize::C)
                );
            }
        }
    }

    /// The exact-fit boundary, with and without a source line: a quote of the capped line count is
    /// accepted and drawn whole with its ink inside the envelope, one more line is refused.
    #[test]
    fn exact_fit_boundary_plain_and_over_image() {
        let f = Fonts::embedded();
        for o in ORIENTS {
            let (w, h) = size(o);
            for z in SIZES {
                for src in [false, true] {
                    for (qbox, over) in [(QuoteBox::Plain, false), (QuoteBox::Implicit, true)] {
                        let g = geometry(o, &qbox, z, over, src).unwrap();
                        let fit = quote_of_lines(&f, z, g.tw, g.lines, src);
                        let over_q = quote_of_lines(&f, z, g.tw, g.lines + 1, src);
                        assert!(
                            quote_fits_in(&f, o, &qbox, z, &fit),
                            "{o:?} {z:?} {src} {over}"
                        );
                        assert!(
                            !quote_fits_in(&f, o, &qbox, z, &over_q),
                            "{o:?} {z:?} {src} {over}"
                        );
                        // Draw it (on a flat grey image when over an image) and measure the ink.
                        let image = over.then(|| {
                            let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
                            img.resize(img.len() + (w * h) as usize, 0x80);
                            img
                        });
                        let c = AwayContent {
                            image,
                            quote: Some(fit.clone()),
                            quote_box: qbox,
                            size: z,
                        };
                        let fr = away_with(&f, o, "14:05", &c);
                        let whole = fonts_lines(&f, z, g.tw, &fit);
                        assert_eq!(whole, g.lines);
                        let bg = if over { 0x80 } else { 0xFF };
                        // The quote column: centred, away from the chip text's rows.
                        let rows: Vec<u32> = (0..h)
                            .filter(|&y| (0..w).any(|x| fr.surface.pixel(x, y) != Some(bg)))
                            .collect();
                        let first = *rows.first().unwrap() as i32;
                        let last_quote_ink = if over {
                            // Over an image the chip sits below the envelope; the fade box
                            // starts above the first ink row.
                            rows.iter()
                                .copied()
                                .filter(|&y| (y as i32) < h as i32 - CHIP_FOOTPRINT)
                                .max()
                                .unwrap() as i32
                        } else {
                            // On the plain frame the "Left at" line is the last ink; the quote
                            // ends before its top (baseline hi - 60, ink rises LEFT_ASC).
                            let cut = h as i32 - 60 - LEFT_ASC;
                            rows.iter()
                                .copied()
                                .filter(|&y| (y as i32) < cut)
                                .max()
                                .unwrap() as i32
                        };
                        if over {
                            assert!(first >= 0);
                            assert!(
                                last_quote_ink <= g.bot_max + z.style().edge(),
                                "{o:?} {z:?} {src}: ink {last_quote_ink} past {}",
                                g.bot_max
                            );
                        } else {
                            assert!(first >= PLAIN_TOP, "{o:?} {z:?} {src}: top ink {first}");
                            assert!(
                                last_quote_ink <= g.bot_max,
                                "{o:?} {z:?} {src}: ink {last_quote_ink} past {}",
                                g.bot_max
                            );
                            assert!(
                                last_quote_ink < h as i32 - 60 - LEFT_ASC - PLAIN_CLEAR + 1,
                                "clear of the Left at line"
                            );
                        }
                    }
                }
            }
        }
    }

    fn fonts_lines(f: &Fonts, z: QuoteSize, tw: i32, q: &Quote) -> usize {
        f.wrap(Weight::Medium, q.text.trim(), z.style().px, tw)
            .len()
    }

    /// Whatever `quote_fits_in` accepts is drawn whole: no ellipsis, at every size and in both
    /// orientations, for every box kind.
    #[test]
    fn accepted_quotes_are_drawn_whole_without_ellipsis() {
        let f = Fonts::embedded();
        let boxes = [
            QuoteBox::Plain,
            QuoteBox::Implicit,
            QuoteBox::Region(BOTTOM_BAND),
            QuoteBox::Region(TOP_BAND),
        ];
        for o in ORIENTS {
            for z in SIZES {
                for b in boxes {
                    let Some(cap) = quote_line_cap(o, &b, z, false) else {
                        continue;
                    };
                    let g = geometry(o, &b, z, matches!(b, QuoteBox::Implicit), false).unwrap();
                    let fit = quote_of_lines(&f, z, g.tw, cap, false);
                    assert!(quote_fits_in(&f, o, &b, z, &fit), "{o:?} {z:?} {b:?}");
                    // The draw wraps to the same line count and never ellipsizes: every wrapped
                    // line is within the limit, so no truncation branch runs.
                    assert!(fonts_lines(&f, z, g.tw, &fit) <= g.lines);
                }
            }
        }
    }

    /// The Ashe near-miss (docs/spikes/quote-rotation/font-candidates.md) was refused by the old
    /// landscape cap of 7; the plain landscape screen takes it, with its source line, at every size.
    #[test]
    fn ashe_near_miss_fits_landscape_plain() {
        let f = Fonts::embedded();
        let mut ashe = q("Most people resist change, even when it promises to be for the better. But change will come, and if you acknowledge this simple but indisputable fact of life, and understand that you must adjust to all change, then you will have a head start.");
        ashe.source = Some("Days of Grace: A Memoir".into());
        let o = Orientation::Landscape;
        for z in SIZES {
            let g = geometry(o, &QuoteBox::Plain, z, false, true).unwrap();
            let n = fonts_lines(&f, z, g.tw, &ashe);
            eprintln!("ashe {z:?}: {n} lines, plain cap {}", g.lines);
            assert!(quote_fits_in(&f, o, &QuoteBox::Plain, z, &ashe), "{z:?}");
        }
        assert!(
            fonts_lines(
                &f,
                A,
                geometry(o, &QuoteBox::Plain, A, false, true).unwrap().tw,
                &ashe
            ) > 7
        );
    }

    /// The chip side of a region is chosen from size A's geometry for every size, so a size with
    /// smaller pads never flips it (landscape y 38..1000 ties at A and would prefer the top at C).
    #[test]
    fn chip_side_is_chosen_from_size_a() {
        let r = Region {
            x0: 100,
            y0: 38,
            x1: 900,
            y1: 1000,
            weight: 1,
        };
        let o = Orientation::Landscape;
        let (side_a, rect_a) = region_usable(o, &r, A).unwrap();
        for z in SIZES {
            let (side, rect) = region_usable(o, &r, z).unwrap();
            assert_eq!(side, side_a, "{z:?}");
            assert!(
                rect.1 <= rect_a.1 && rect.3 >= rect_a.3,
                "{z:?} only enlarges"
            );
        }
        // The flip a per-size choice would make: C alone prefers the top here.
        let c = QuoteSize::C.style();
        let band = CHIP_FOOTPRINT + c.edge();
        let (_, h) = size(o);
        let (y0, y1) = (38 * h as i32 / 1000, 1000 * h as i32 / 1000);
        let top = (y1 - c.pad).min(h as i32 - c.edge()) - (y0 + c.pad).max(band);
        let bottom = (y1 - c.pad).min(h as i32 - band) - (y0 + c.pad).max(c.edge());
        assert!(
            top > bottom,
            "the fixture is a real flip case: {top} vs {bottom}"
        );
    }

    #[test]
    fn quote_fits_is_per_orientation() {
        let f = Fonts::embedded();
        let ptw = geometry(Orientation::Portrait, &QuoteBox::Plain, A, false, false)
            .unwrap()
            .tw;
        let lg = geometry(Orientation::Landscape, &QuoteBox::Plain, A, false, false).unwrap();
        // One line over the landscape plain cap is refused there; portrait is taller, so it
        // takes at least as many lines.
        let quote = quote_of_lines(&f, A, lg.tw, lg.lines + 1, false);
        assert!(!quote_fits_in(
            &f,
            Orientation::Landscape,
            &QuoteBox::Plain,
            A,
            &quote
        ));
        let pcap = quote_line_cap(Orientation::Portrait, &QuoteBox::Plain, A, false).unwrap();
        assert!(pcap > lg.lines);
        assert_eq!(
            quote_fits_in(&f, Orientation::Portrait, &QuoteBox::Plain, A, &quote),
            f.wrap(Weight::Medium, quote.text.trim(), A.style().px, ptw)
                .len()
                <= pcap
        );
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
    fn regions_are_stricter_than_the_implicit_box_and_uncapped() {
        let f = Fonts::embedded();
        let mid = q("Seven words are plenty for a short quote here.");
        let long = q(&"lorem ipsum dolor ".repeat(20));
        for o in ORIENTS {
            for z in SIZES {
                for qu in [&mid, &long, &q("  ")] {
                    assert_eq!(
                        quote_fits_in(&f, o, &QuoteBox::Implicit, z, qu),
                        quote_fits(&f, o, z, qu)
                    );
                    // The whole-screen block is never tighter than the plain one.
                    assert!(
                        !quote_fits_in(&f, o, &QuoteBox::Implicit, z, qu)
                            || quote_fits_in(&f, o, &QuoteBox::Plain, z, qu)
                    );
                }
                // A region keeps its usable-rect height: a tall one takes more than the old
                // 10 / 7 cap.
                let old = if o == Orientation::Portrait { 10 } else { 7 };
                let tall = Region {
                    x0: 0,
                    y0: 0,
                    x1: 1000,
                    y1: 1000,
                    weight: 1,
                };
                let big = quote_line_cap(o, &QuoteBox::Region(tall), z, false).unwrap();
                assert!(big > old, "{o:?} {z:?}: {big}");
                let thin = Region {
                    x0: 0,
                    y0: 0,
                    x1: 100,
                    y1: 1000,
                    weight: 1,
                };
                assert!(!quote_fits_in(&f, o, &QuoteBox::Region(thin), z, &mid));
                let bad = Region { x1: 0, ..thin };
                assert!(!quote_fits_in(&f, o, &QuoteBox::Region(bad), z, &mid));
                // A source line costs room.
                let no_src = quote_line_cap(o, &QuoteBox::Region(TOP_BAND), z, false);
                let src = quote_line_cap(o, &QuoteBox::Region(TOP_BAND), z, true);
                assert!(src.is_none_or(|n| n <= no_src.unwrap_or(0)));
            }
        }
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
            let cases = [
                (reg(0, 250), ChipSide::Bottom),
                (reg(375, 625), ChipSide::Bottom),
                (reg(750, 1000), ChipSide::Top),
            ];
            for (z, (r, side)) in SIZES.into_iter().flat_map(|z| cases.map(|c| (z, c))) {
                let c = AwayContent {
                    image: Some(img.clone()),
                    quote: Some(q("A quote.")),
                    quote_box: QuoteBox::Region(r),
                    size: z,
                };
                assert!(quote_fits_in(
                    &f,
                    o,
                    &c.quote_box,
                    c.size,
                    c.quote.as_ref().unwrap()
                ));
                let (s, _) = region_usable(o, &r, z).unwrap();
                assert_eq!(s, side, "{o:?} {z:?} {r:?}");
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
                ..AwayContent::default()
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
