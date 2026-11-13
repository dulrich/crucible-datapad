//! Reading index (paginated list of items) and the item reader (paginated block model).

use crate::text::{Fonts, Weight};
use crate::{frame_rect, size, Feed, Frame, Orientation, Target};
use feeds::models::{Block, BlockKind, ReadingEntry, ReadingIndex, ReadingItem};
use screen::{Rect, Surface};
use std::collections::HashSet;

const M: i32 = 40;
const BODY_TOP: i32 = 170;
/// Body bottom sits this far above the frame bottom (1340 in portrait).
const BODY_FOOT: i32 = 108;
/// Index row pitch: portrait 166 (7 rows); landscape 158 so five rows fit above the footer.
const ROW_H: i32 = 166;
const ROW_H_LANDSCAPE: i32 = 158;
/// Text measure: the portrait content width, kept in landscape so lines stay readable.
const MEASURE: i32 = 1072 - 2 * M;

/// Per-orientation page geometry.
#[derive(Clone, Copy)]
struct Geo {
    o: Orientation,
    w: i32,
    h: i32,
    /// Left edge of the text column (centred measure).
    tx: i32,
}

impl Geo {
    fn new(o: Orientation) -> Geo {
        let (w, h) = size(o);
        let (w, h) = (w as i32, h as i32);
        Geo {
            o,
            w,
            h,
            tx: ((w - MEASURE) / 2).max(M),
        }
    }
    fn row_h(self) -> i32 {
        match self.o {
            Orientation::Portrait => ROW_H,
            Orientation::Landscape => ROW_H_LANDSCAPE,
        }
    }
    fn body_bottom(self) -> i32 {
        self.h - BODY_FOOT
    }
    fn surface(self) -> Surface {
        Surface::new(self.w as u32, self.h as u32, 255)
    }
}

fn rows_per_page(g: Geo) -> usize {
    ((g.body_bottom() - BODY_TOP) / g.row_h()) as usize
}

fn pages_for(n: usize, per: usize) -> usize {
    n.div_ceil(per).max(1)
}

/// Mark-read button: sits left of the exit corner on every item page.
fn mark_rect(g: Geo) -> Rect {
    Rect::new(g.w - crate::EXIT_SIZE as i32 - 16 - 220, 40, 220, 80)
}

/// Thick line drawn as stepped squares (the check mark; the trimmed Inter lacks U+2713).
fn thick_line(s: &mut Surface, a: (i32, i32), b: (i32, i32), t: i32, g: u8) {
    let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).max(1);
    for i in 0..=n {
        let x = a.0 + (b.0 - a.0) * i / n;
        let y = a.1 + (b.1 - a.1) * i / n;
        s.fill_rect(Rect::new(x - t / 2, y - t / 2, t as u32, t as u32), g);
    }
}

/// The mark-read button: framed `Mark read`, or filled with a procedural check and `Read` when marked.
fn draw_mark(f: &Fonts, s: &mut Surface, r: Rect, marked: bool) {
    let (fg, bg) = if marked { (255, 0) } else { (0, 255) };
    s.fill_rect(r, bg);
    frame_rect(s, r, 3, 0);
    let label = if marked { "Read" } else { "Mark read" };
    let tw = f.measure(Weight::Bold, label, 30.0);
    let icon_w = if marked { 36 } else { 0 };
    let x0 = r.x + (r.w as i32 - tw - icon_w) / 2;
    let cy = r.y + r.h as i32 / 2;
    if marked {
        thick_line(s, (x0, cy + 1), (x0 + 9, cy + 10), 5, fg);
        thick_line(s, (x0 + 9, cy + 10), (x0 + 26, cy - 10), 5, fg);
    }
    f.draw(s, Weight::Bold, label, 30.0, x0 + icon_w, cy + 11, fg);
}

/// Back button, optional header text, optional mark-read button (`mark` = its marked state),
/// "n / N" footer, page arrows, and the page-zone targets.
fn chrome(
    g: Geo,
    f: &Fonts,
    s: &mut Surface,
    header: &str,
    page: usize,
    count: usize,
    mark: Option<bool>,
) -> Vec<(Rect, Target)> {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(s, back, 3, 0);
    f.draw(s, Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let hdr_w = match mark {
        Some(_) => (mark_rect(g).x - 16 - (M + 230)).min(600),
        None => 600,
    };
    let t = f.ellipsize(Weight::Medium, header, 26.0, hdr_w);
    f.draw(s, Weight::Medium, &t, 26.0, M + 230, 90, 0x50);
    let label = format!("{} / {}", page + 1, count);
    let w = f.measure(Weight::Medium, &label, 30.0);
    f.draw(
        s,
        Weight::Medium,
        &label,
        30.0,
        (g.w - w) / 2,
        g.h - 38,
        0x20,
    );
    if page > 0 {
        f.draw(s, Weight::Bold, "‹", 64.0, M, g.h - 32, 0x40);
    }
    if page + 1 < count {
        f.draw_right(s, Weight::Bold, "›", 64.0, g.w - M, g.h - 32, 0x40);
    }
    let third = (g.w / 3) as u32;
    let body_h = (g.h - BODY_TOP) as u32;
    let mut t = vec![(back, Target::Back)];
    if let Some(m) = mark {
        let r = mark_rect(g);
        draw_mark(f, s, r, m);
        t.push((r, Target::MarkRead));
    }
    t.push((Rect::new(0, BODY_TOP, third, body_h), Target::PrevPage));
    t.push((
        Rect::new(g.w - third as i32, BODY_TOP, third, body_h),
        Target::NextPage,
    ));
    t
}

/// The reading index: one paginated list of items (title, publication, minutes).
/// Items whose id is in `read` (locally marked read) are omitted from the list and the page count.
/// The row of `pending` (an open waiting on a fetch) is drawn busy: filled black with inverted text
/// and a `loading…` marker on its meta line.
pub fn reading_index(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    page: usize,
    orientation: Orientation,
    read: &HashSet<String>,
    pending: Option<&str>,
) -> (Frame, usize) {
    let g = Geo::new(orientation);
    let mut s = g.surface();
    let entries: Vec<&ReadingEntry> = feed
        .value()
        .map_or(&[][..], |i| &i.items[..])
        .iter()
        .filter(|e| !read.contains(&e.id))
        .collect();
    let per = rows_per_page(g);
    let count = pages_for(entries.len(), per);
    let page = page.min(count - 1);
    let header = feed.note().map_or("Reading queue".to_string(), |n| {
        format!("Reading queue · {n}")
    });
    let mut targets = chrome(g, fonts, &mut s, &header, page, count, None);
    // Row targets are checked before the page zones (first match wins).
    let mut rows = Vec::new();
    if feed.value().is_none() {
        let t = "unavailable";
        let w = fonts.measure(Weight::Bold, t, 44.0);
        fonts.draw(&mut s, Weight::Bold, t, 44.0, (g.w - w) / 2, 600, 0x50);
        if let Feed::Missing(Some(reason)) = feed {
            let r = fonts.ellipsize(Weight::Regular, reason, 26.0, MEASURE);
            fonts.draw(&mut s, Weight::Regular, &r, 26.0, g.tx, 660, 0x70);
        }
    } else if entries.is_empty() {
        fonts.draw(&mut s, Weight::Medium, "queue empty", 36.0, g.tx, 600, 0x50);
    }
    for (k, e) in entries.iter().skip(page * per).take(per).enumerate() {
        let y = BODY_TOP + k as i32 * g.row_h();
        let busy = pending == Some(e.id.as_str());
        // A busy row is filled black and its text inset 16 px, so it stays inside the measure.
        let (inset, ink, sub) = if busy { (16, 255, 0xD0) } else { (0, 0, 0x50) };
        if busy {
            s.fill_rect(
                Rect::new(g.tx, y + 2, MEASURE as u32, g.row_h() as u32 - 6),
                0,
            );
        } else {
            s.fill_rect(Rect::new(g.tx, y, (MEASURE) as u32, 2), 0xB0);
        }
        let (tx, tw) = (g.tx + inset, MEASURE - 2 * inset);
        let lines = fonts.wrap(Weight::Bold, &e.title, 34.0, tw);
        for (i, l) in lines.iter().take(2).enumerate() {
            let l = if i == 1 && lines.len() > 2 {
                fonts.ellipsize(Weight::Bold, &format!("{l} …"), 34.0, tw)
            } else {
                l.clone()
            };
            fonts.draw(
                &mut s,
                Weight::Bold,
                &l,
                34.0,
                tx,
                y + 46 + 42 * i as i32,
                ink,
            );
        }
        let meta = match (e.publication.as_deref(), e.minutes) {
            (Some(p), Some(m)) => format!("{p} · {m} min"),
            (Some(p), None) => p.to_string(),
            (None, Some(m)) => format!("{m} min"),
            (None, None) => String::new(),
        };
        let meta_y = y + 46 + 42 * (lines.len().clamp(1, 2) as i32 - 1) + 40;
        let meta_w = if busy { tw - 190 } else { tw };
        let meta = fonts.ellipsize(Weight::Regular, &meta, 26.0, meta_w);
        fonts.draw(&mut s, Weight::Regular, &meta, 26.0, tx, meta_y, sub);
        if busy {
            fonts.draw_right(
                &mut s,
                Weight::Bold,
                "loading…",
                26.0,
                g.tx + MEASURE - inset,
                meta_y,
                255,
            );
        }
        rows.push((
            Rect::new(0, y, g.w as u32, g.row_h() as u32),
            Target::ReadingRow(e.id.clone()),
        ));
    }
    rows.append(&mut targets);
    (
        Frame {
            orientation: g.o,
            surface: s,
            dynamic: Vec::new(),
            targets: rows,
        },
        count,
    )
}

/// A borrowed 8-bit gray bitmap (tightly packed rows) the caller supplies for an image block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gray<'a> {
    pub w: u32,
    pub h: u32,
    pub data: &'a [u8],
}

/// Decode a binary PGM (`P5`, maxval 255, one whitespace byte before the pixels): `(w, h, pixels)`.
/// Anything else (other magic, 16-bit maxval, zero size, a short body) is `None`.
pub fn parse_pgm(b: &[u8]) -> Option<(u32, u32, &[u8])> {
    fn ws(c: u8) -> bool {
        matches!(c, b' ' | b'\t' | b'\n' | b'\r')
    }
    fn num(b: &[u8], i: &mut usize) -> Option<u32> {
        while *i < b.len() && ws(b[*i]) {
            *i += 1;
        }
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        if *i == st || *i - st > 9 {
            return None;
        }
        std::str::from_utf8(&b[st..*i]).ok()?.parse().ok()
    }
    if b.get(..2)? != b"P5" {
        return None;
    }
    let mut i = 2;
    let w = num(b, &mut i)?;
    let h = num(b, &mut i)?;
    let max = num(b, &mut i)?;
    if max != 255 || w == 0 || h == 0 || !ws(*b.get(i)?) {
        return None;
    }
    i += 1;
    let n = (w as usize).checked_mul(h as usize)?;
    let body = b.get(i..)?;
    (body.len() >= n).then(|| (w, h, &body[..n]))
}

/// Height of the framed placeholder drawn for an unavailable image.
const PLACEHOLDER_H: i32 = 120;
/// Left indent of quoted blocks (callout bodies, quotes) and per list level.
const QUOTE_INDENT: i32 = 36;
const LEVEL_INDENT: i32 = 36;

struct Img {
    /// Pixel source when the buffer is present and matches `w`x`h`.
    pixels: Option<(u32, u32, Vec<u8>)>,
    alt: String,
}

struct Line {
    text: String,
    weight: Weight,
    px: f32,
    gray: u8,
    indent: i32,
    gap: i32,
    h: i32,
    /// List nesting level (0..=3) when this line carries the bullet.
    bullet: Option<u8>,
    bar: bool,
    img: Option<Img>,
}

/// Bullet for a list `level`: level 0 is the Inter bullet; deeper levels are an en dash and
/// two procedural squares (the trimmed font lacks the white/small bullets).
fn draw_bullet(s: &mut Surface, f: &Fonts, level: u8, x: i32, y: i32, l: &Line, baseline: i32) {
    match level {
        0 => {
            f.draw(s, l.weight, "•", l.px, x, baseline, l.gray);
        }
        1 => {
            f.draw(s, l.weight, "–", l.px, x, baseline, l.gray);
        }
        n => {
            let c = y + l.h / 2;
            let r = Rect::new(x + 2, c - 5, 10, 10);
            if n == 2 {
                s.fill_rect(r, l.gray);
            } else {
                frame_rect(s, r, 2, l.gray);
            }
        }
    }
}

fn build_lines<'a>(
    f: &Fonts,
    item: &ReadingItem,
    images: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> Vec<Line> {
    let mut out = Vec::new();
    let full = MEASURE;
    let push = |out: &mut Vec<Line>,
                f: &Fonts,
                text: &str,
                weight,
                px: f32,
                gray,
                indent: i32,
                gap: i32,
                h,
                bullet,
                bar| {
        for (i, l) in f
            .wrap(weight, text, px, full - indent)
            .into_iter()
            .enumerate()
        {
            out.push(Line {
                text: l,
                weight,
                px,
                gray,
                indent,
                gap: if i == 0 { gap } else { 0 },
                h,
                bullet: if i == 0 { bullet } else { None },
                bar,
                img: None,
            });
        }
    };
    push(
        &mut out,
        f,
        &item.title,
        Weight::Bold,
        44.0,
        0,
        0,
        0,
        58,
        None,
        false,
    );
    if let Some(p) = &item.publication {
        push(
            &mut out,
            f,
            p,
            Weight::Medium,
            26.0,
            0x60,
            0,
            6,
            40,
            None,
            false,
        );
    }
    for b in &item.blocks {
        if b.kind == BlockKind::Image {
            out.push(image_line(b, images));
            continue;
        }
        let t = b.text.trim();
        if b.kind == BlockKind::Other || t.is_empty() {
            continue;
        }
        let q = if b.quoted { QUOTE_INDENT } else { 0 };
        match b.kind {
            BlockKind::Heading => {
                let px = match b.level {
                    Some(1) => 40.0,
                    Some(2) => 34.0,
                    _ => 30.0,
                };
                push(
                    &mut out,
                    f,
                    t,
                    Weight::Bold,
                    px,
                    0,
                    0,
                    30,
                    (px * 1.35) as i32,
                    None,
                    false,
                );
            }
            BlockKind::Paragraph => push(
                &mut out,
                f,
                t,
                Weight::Regular,
                30.0,
                0,
                q,
                18,
                44,
                None,
                b.quoted,
            ),
            BlockKind::ListItem => {
                let lvl = b.level.unwrap_or(0).min(3);
                let indent = q + 40 + LEVEL_INDENT * lvl as i32;
                push(
                    &mut out,
                    f,
                    t,
                    Weight::Regular,
                    30.0,
                    0,
                    indent,
                    8,
                    44,
                    Some(lvl),
                    b.quoted,
                );
            }
            BlockKind::Quote => push(
                &mut out,
                f,
                t,
                Weight::Medium,
                30.0,
                0x30,
                QUOTE_INDENT,
                18,
                44,
                None,
                true,
            ),
            BlockKind::Callout => push(
                &mut out,
                f,
                t,
                Weight::Medium,
                30.0,
                0x30,
                QUOTE_INDENT,
                18,
                44,
                None,
                true,
            ),
            BlockKind::Image | BlockKind::Other => {}
        }
    }
    out
}

/// One atomic image line: the supplied buffer when it matches the declared size, else a placeholder.
fn image_line<'a>(b: &Block, images: &dyn Fn(&str) -> Option<Gray<'a>>) -> Line {
    let alt = b
        .alt
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or("image")
        .to_string();
    let found = b.src.as_deref().and_then(images).filter(|g| {
        Some(g.w) == b.w
            && Some(g.h) == b.h
            && g.w > 0
            && g.h > 0
            && g.data.len() >= g.w as usize * g.h as usize
    });
    let (h, pixels) = match found {
        Some(g) => (
            g.h as i32,
            Some((g.w, g.h, g.data[..g.w as usize * g.h as usize].to_vec())),
        ),
        None => (PLACEHOLDER_H, None),
    };
    Line {
        text: String::new(),
        weight: Weight::Medium,
        px: 26.0,
        gray: 0x60,
        indent: 0,
        gap: 18,
        h,
        bullet: None,
        bar: false,
        img: Some(Img { pixels, alt }),
    }
}

/// Greedy page breaks: per page, the (line index, top y) pairs. A line taller than the page body
/// gets a page of its own (drawing clips it).
fn paginate(g: Geo, lines: &[Line]) -> Vec<Vec<(usize, i32)>> {
    let mut pages: Vec<Vec<(usize, i32)>> = vec![Vec::new()];
    let mut y = BODY_TOP;
    for (i, l) in lines.iter().enumerate() {
        let top = if pages.last().is_some_and(|p| p.is_empty()) {
            0
        } else {
            l.gap
        };
        if y + top + l.h > g.body_bottom() && !pages.last().is_some_and(|p| p.is_empty()) {
            pages.push(Vec::new());
            y = BODY_TOP;
            pages.last_mut().unwrap().push((i, y));
            y += l.h;
        } else {
            y += top;
            pages.last_mut().unwrap().push((i, y));
            y += l.h;
        }
    }
    pages
}

/// [`reading_item_with`] for an unmarked item without image buffers (every image draws its placeholder).
pub fn reading_item(
    fonts: &Fonts,
    item: &ReadingItem,
    page: usize,
    orientation: Orientation,
) -> (Frame, usize) {
    reading_item_with(fonts, item, page, orientation, false, &|_| None)
}

/// One page of an item (title first on page 1); returns the frame and the page count.
/// `marked` is the item's read mark: the chrome shows `Mark read` (false) or a checked `Read` (true)
/// as `Target::MarkRead` on every page. `images` maps an image block's `src` to its pixels.
pub fn reading_item_with<'a>(
    fonts: &Fonts,
    item: &ReadingItem,
    page: usize,
    orientation: Orientation,
    marked: bool,
    images: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> (Frame, usize) {
    let g = Geo::new(orientation);
    let lines = build_lines(fonts, item, images);
    let pages = paginate(g, &lines);
    let count = pages.len();
    let page = page.min(count - 1);
    let mut s = g.surface();
    let targets = chrome(g, fonts, &mut s, &item.title, page, count, Some(marked));
    for &(i, y) in &pages[page] {
        let l = &lines[i];
        if let Some(img) = &l.img {
            draw_image(g, fonts, &mut s, img, y, l.h);
            continue;
        }
        let x = g.tx + l.indent;
        let baseline = y + ((l.h as f32 - l.px) / 2.0 + l.px * 0.8).round() as i32;
        if let Some(lvl) = l.bullet {
            draw_bullet(&mut s, fonts, lvl, g.tx + l.indent - 32, y, l, baseline);
        }
        if l.bar {
            s.fill_rect(Rect::new(g.tx + 6, y, 5, l.h as u32), 0x70);
        }
        fonts.draw(&mut s, l.weight, &l.text, l.px, x, baseline, l.gray);
    }
    (
        Frame {
            orientation: g.o,
            surface: s,
            dynamic: Vec::new(),
            targets,
        },
        count,
    )
}

fn draw_image(g: Geo, f: &Fonts, s: &mut Surface, img: &Img, y: i32, h: i32) {
    match &img.pixels {
        Some((w, ph, data)) => {
            // Clip to the page body (an image taller than it cannot be split).
            let rows = (*ph).min((g.body_bottom() - y).max(0) as u32);
            let x = g.tx + (MEASURE - *w as i32) / 2;
            let n = *w as usize * rows as usize;
            let _ = s.blit(&data[..n], *w, rows, x, y);
        }
        None => {
            let r = Rect::new(g.tx, y, MEASURE as u32, h as u32);
            frame_rect(s, r, 3, 0xA0);
            let t = f.ellipsize(Weight::Medium, &img.alt, 26.0, MEASURE - 40);
            let tw = f.measure(Weight::Medium, &t, 26.0);
            f.draw(
                s,
                Weight::Medium,
                &t,
                26.0,
                g.tx + (MEASURE - tw) / 2,
                y + h / 2 + 9,
                0x60,
            );
        }
    }
}
