//! Reading index (paginated list of items) and the item reader (paginated block model).

use crate::text::{Fonts, Weight};
use crate::{frame_rect, size, Feed, Frame, Orientation, Target};
use feeds::models::{BlockKind, ReadingIndex, ReadingItem};
use screen::{Rect, Surface};

const M: i32 = 40;
const BODY_TOP: i32 = 170;
/// Body bottom sits this far above the frame bottom (1340 in portrait).
const BODY_FOOT: i32 = 108;
const ROW_H: i32 = 166;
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
    fn body_bottom(self) -> i32 {
        self.h - BODY_FOOT
    }
    fn surface(self) -> Surface {
        Surface::new(self.w as u32, self.h as u32, 255)
    }
}

fn rows_per_page(g: Geo) -> usize {
    ((g.body_bottom() - BODY_TOP) / ROW_H) as usize
}

fn pages_for(n: usize, per: usize) -> usize {
    n.div_ceil(per).max(1)
}

/// Back button, optional header text, "n / N" footer, page arrows, and the page-zone targets.
fn chrome(
    g: Geo,
    f: &Fonts,
    s: &mut Surface,
    header: &str,
    page: usize,
    count: usize,
) -> Vec<(Rect, Target)> {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(s, back, 3, 0);
    f.draw(s, Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let t = f.ellipsize(Weight::Medium, header, 26.0, 600);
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
    vec![
        (back, Target::Back),
        (Rect::new(0, BODY_TOP, third, body_h), Target::PrevPage),
        (
            Rect::new(g.w - third as i32, BODY_TOP, third, body_h),
            Target::NextPage,
        ),
    ]
}

/// The reading index: one paginated list of items (title, publication, minutes).
pub fn reading_index(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    page: usize,
    orientation: Orientation,
) -> (Frame, usize) {
    let g = Geo::new(orientation);
    let mut s = g.surface();
    let entries = feed.value().map_or(&[][..], |i| &i.items[..]);
    let per = rows_per_page(g);
    let count = pages_for(entries.len(), per);
    let page = page.min(count - 1);
    let header = feed.note().map_or("Reading queue".to_string(), |n| {
        format!("Reading queue · {n}")
    });
    let mut targets = chrome(g, fonts, &mut s, &header, page, count);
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
        let y = BODY_TOP + k as i32 * ROW_H;
        s.fill_rect(Rect::new(g.tx, y, (MEASURE) as u32, 2), 0xB0);
        let lines = fonts.wrap(Weight::Bold, &e.title, 34.0, MEASURE);
        for (i, l) in lines.iter().take(2).enumerate() {
            let l = if i == 1 && lines.len() > 2 {
                fonts.ellipsize(Weight::Bold, &format!("{l} …"), 34.0, MEASURE)
            } else {
                l.clone()
            };
            fonts.draw(
                &mut s,
                Weight::Bold,
                &l,
                34.0,
                g.tx,
                y + 46 + 42 * i as i32,
                0,
            );
        }
        let meta = match (e.publication.as_deref(), e.minutes) {
            (Some(p), Some(m)) => format!("{p} · {m} min"),
            (Some(p), None) => p.to_string(),
            (None, Some(m)) => format!("{m} min"),
            (None, None) => String::new(),
        };
        let meta = fonts.ellipsize(Weight::Regular, &meta, 26.0, MEASURE);
        fonts.draw(
            &mut s,
            Weight::Regular,
            &meta,
            26.0,
            g.tx,
            y + 46 + 42 * (lines.len().clamp(1, 2) as i32 - 1) + 40,
            0x50,
        );
        rows.push((
            Rect::new(0, y, g.w as u32, ROW_H as u32),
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

struct Line {
    text: String,
    weight: Weight,
    px: f32,
    gray: u8,
    indent: i32,
    gap: i32,
    h: i32,
    bullet: bool,
    bar: bool,
}

fn build_lines(f: &Fonts, item: &ReadingItem) -> Vec<Line> {
    let mut out = Vec::new();
    let full = MEASURE;
    let mut push =
        |f: &Fonts, text: &str, weight, px: f32, gray, indent: i32, gap: i32, h, bullet, bar| {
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
                    bullet: bullet && i == 0,
                    bar,
                });
            }
        };
    push(
        f,
        &item.title,
        Weight::Bold,
        44.0,
        0,
        0,
        0,
        58,
        false,
        false,
    );
    if let Some(p) = &item.publication {
        push(f, p, Weight::Medium, 26.0, 0x60, 0, 6, 40, false, false);
    }
    for b in &item.blocks {
        let t = b.text.trim();
        if b.kind == BlockKind::Other || t.is_empty() {
            continue;
        }
        match b.kind {
            BlockKind::Heading => {
                let px = match b.level {
                    Some(1) => 40.0,
                    Some(2) => 34.0,
                    _ => 30.0,
                };
                push(
                    f,
                    t,
                    Weight::Bold,
                    px,
                    0,
                    0,
                    30,
                    (px * 1.35) as i32,
                    false,
                    false,
                );
            }
            BlockKind::Paragraph => push(f, t, Weight::Regular, 30.0, 0, 0, 18, 44, false, false),
            BlockKind::ListItem => push(f, t, Weight::Regular, 30.0, 0, 40, 8, 44, true, false),
            BlockKind::Quote => push(f, t, Weight::Medium, 30.0, 0x30, 36, 18, 44, false, true),
            BlockKind::Other => {}
        }
    }
    out
}

/// Greedy page breaks: per page, the (line index, top y) pairs.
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

/// One page of an item (title first on page 1); returns the frame and the page count.
pub fn reading_item(
    fonts: &Fonts,
    item: &ReadingItem,
    page: usize,
    orientation: Orientation,
) -> (Frame, usize) {
    let g = Geo::new(orientation);
    let lines = build_lines(fonts, item);
    let pages = paginate(g, &lines);
    let count = pages.len();
    let page = page.min(count - 1);
    let mut s = g.surface();
    let targets = chrome(g, fonts, &mut s, &item.title, page, count);
    for &(i, y) in &pages[page] {
        let l = &lines[i];
        let x = g.tx + l.indent;
        let baseline = y + ((l.h as f32 - l.px) / 2.0 + l.px * 0.8).round() as i32;
        if l.bullet {
            fonts.draw(&mut s, l.weight, "•", l.px, g.tx + 8, baseline, l.gray);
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
