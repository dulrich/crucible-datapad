//! Reading index (paginated list of items) and the item reader (paginated block model).

use crate::controls::{outline_button, settings_button_sized};
use crate::text::{Fonts, Weight};
use crate::{
    frame_rect, queue_entries, size, BookEntry, Feed, Frame, Orientation, QueueId, Target,
    READER_SIZES,
};
use feeds::models::{Block, BlockKind, ReadingEntry, ReadingIndex, ReadingItem};
use screen::{Rect, Surface};
use std::collections::HashSet;

const M: i32 = 40;
const BODY_TOP: i32 = 170;
/// Body bottom sits this far above the frame bottom (1340 in portrait).
const BODY_FOOT: i32 = 108;
/// Index row pitch for a two-line title: portrait 166; landscape 158 (five fit above the footer).
/// A one-line title row is one title line (42 px) shorter, so short titles pack more rows a page.
const ROW_H: i32 = 166;
const ROW_H_LANDSCAPE: i32 = 158;
const TITLE_LINE: i32 = 42;
/// Title wrap width: the busy row's inset measure, so a row's height never changes when it
/// turns busy.
const TITLE_W: i32 = MEASURE - 32;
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

/// Pack rows of the given heights into pages: the start index of each page (at least one page).
fn row_pages(g: Geo, heights: &[i32]) -> Vec<usize> {
    let avail = g.body_bottom() - BODY_TOP;
    let mut starts = vec![0];
    let mut used = 0;
    for (i, h) in heights.iter().enumerate() {
        if used + h > avail && used > 0 {
            starts.push(i);
            used = 0;
        }
        used += h;
    }
    starts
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

/// Which footer the chrome draws.
enum Footer<'a> {
    /// The index footer: "n / N" and page arrows.
    Pager,
    /// The item control bar (inside the same `BODY_FOOT` band).
    Bar(&'a ItemNav),
}

/// Item navigation state for the reader control bar: which neighbours exist, and where the open
/// item sits in its queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemNav {
    /// A previous item exists (`Prev item` is enabled).
    pub prev: bool,
    /// A next item exists (`Next item` is enabled).
    pub next: bool,
    /// (1-based index, total), shown as "item 3 of 98" beside the title.
    pub position: Option<(usize, usize)>,
}

/// Bar geometry: buttons are 76 px tall, 16 px below the band's top edge.
const BAR_BTN_H: i32 = 76;
const BAR_NAV_W: i32 = 230;
const BAR_SETTINGS_W: i32 = 200;

/// Back button, optional header text, optional mark-read button (`mark` = its marked state),
/// the footer, and the page-zone targets. Footer-bar targets come before the page zones (first
/// match wins).
#[allow(clippy::too_many_arguments)]
fn chrome(
    g: Geo,
    f: &Fonts,
    s: &mut Surface,
    header: &str,
    page: usize,
    count: usize,
    mark: Option<bool>,
    footer: Footer,
) -> Vec<(Rect, Target)> {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(s, back, 3, 0);
    f.draw(s, Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let hdr_w = match mark {
        Some(_) => (mark_rect(g).x - 16 - (M + 230)).min(600),
        None => 600,
    };
    let t = f.ellipsize(Weight::Medium, header, 26.0, hdr_w);
    let position = match footer {
        Footer::Bar(nav) => nav.position,
        Footer::Pager => None,
    };
    if let Some((n, total)) = position {
        f.draw(s, Weight::Medium, &t, 26.0, M + 230, 76, 0x50);
        let pos = format!("item {n} of {total}");
        f.draw(s, Weight::Regular, &pos, 22.0, M + 230, 108, 0x70);
    } else {
        f.draw(s, Weight::Medium, &t, 26.0, M + 230, 90, 0x50);
    }
    let label = format!("{} / {}", page + 1, count);
    let mut bar_targets = Vec::new();
    match footer {
        Footer::Pager => {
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
        }
        Footer::Bar(nav) => {
            let by = g.h - BODY_FOOT;
            s.fill_rect(Rect::new(M, by, (g.w - 2 * M) as u32, 2), 0xB0);
            let y = by + 16;
            bar_targets.extend(outline_button(
                s,
                f,
                Rect::new(M, y, BAR_NAV_W as u32, BAR_BTN_H as u32),
                "‹ Prev item",
                26.0,
                nav.prev.then_some(Target::PrevItem),
            ));
            bar_targets.extend(settings_button_sized(
                s,
                f,
                M + BAR_NAV_W + 20,
                y,
                BAR_SETTINGS_W,
                BAR_BTN_H,
            ));
            let w = f.measure(Weight::Medium, &label, 30.0);
            f.draw(
                s,
                Weight::Medium,
                &label,
                30.0,
                g.w / 2 + 60 - w / 2,
                y + BAR_BTN_H / 2 + 10,
                0,
            );
            bar_targets.extend(outline_button(
                s,
                f,
                Rect::new(g.w - M - BAR_NAV_W, y, BAR_NAV_W as u32, BAR_BTN_H as u32),
                "Next item ›",
                26.0,
                nav.next.then_some(Target::NextItem),
            ));
        }
    }
    let third = (g.w / 3) as u32;
    let body_h = (g.h - BODY_TOP) as u32;
    let mut t = vec![(back, Target::Back)];
    if let Some(m) = mark {
        let r = mark_rect(g);
        draw_mark(f, s, r, m);
        t.push((r, Target::MarkRead));
    }
    t.append(&mut bar_targets);
    t.push((Rect::new(0, BODY_TOP, third, body_h), Target::PrevPage));
    t.push((
        Rect::new(g.w - third as i32, BODY_TOP, third, body_h),
        Target::NextPage,
    ));
    t
}

/// One index row: a wrapped bold title, a meta line and the target a tap opens.
struct IdxRow {
    title: String,
    meta: String,
    target: Target,
    /// Drawn busy (filled black, `loading…`).
    busy: bool,
}

/// What an empty page says.
enum Blank<'a> {
    /// The feed itself is unavailable, with its reason.
    Unavailable(Option<&'a str>),
    /// Empty list, left-aligned note.
    Left(&'a str),
    /// Empty list, centred note.
    Centre(&'a str),
}

/// The paginated index frame shared by the reading queues and the Bookshelf.
fn index_frame(
    fonts: &Fonts,
    orientation: Orientation,
    header: &str,
    rows_in: &[IdxRow],
    page: usize,
    blank: Blank,
) -> Frame {
    let g = Geo::new(orientation);
    let mut s = g.surface();
    // Titles wrap once: their line count (1 or 2 shown) sets each row's height and the paging.
    let titles: Vec<Vec<String>> = rows_in
        .iter()
        .map(|e| fonts.wrap(Weight::Bold, &e.title, 34.0, TITLE_W))
        .collect();
    let heights: Vec<i32> = titles
        .iter()
        .map(|l| g.row_h() - TITLE_LINE * (2 - l.len().clamp(1, 2) as i32))
        .collect();
    let starts = row_pages(g, &heights);
    let count = starts.len();
    let page = page.min(count - 1);
    let end = starts.get(page + 1).copied().unwrap_or(rows_in.len());
    let mut targets = chrome(g, fonts, &mut s, header, page, count, None, Footer::Pager);
    // Row targets are checked before the page zones (first match wins).
    let mut rows = Vec::new();
    match blank {
        Blank::Unavailable(reason) => {
            let t = "unavailable";
            let w = fonts.measure(Weight::Bold, t, 44.0);
            fonts.draw(&mut s, Weight::Bold, t, 44.0, (g.w - w) / 2, 600, 0x50);
            if let Some(reason) = reason {
                let r = fonts.ellipsize(Weight::Regular, reason, 26.0, MEASURE);
                fonts.draw(&mut s, Weight::Regular, &r, 26.0, g.tx, 660, 0x70);
            }
        }
        Blank::Left(t) if rows_in.is_empty() => {
            fonts.draw(&mut s, Weight::Medium, t, 36.0, g.tx, 600, 0x50);
        }
        Blank::Centre(t) if rows_in.is_empty() => {
            let t = fonts.ellipsize(Weight::Medium, t, 36.0, MEASURE);
            let w = fonts.measure(Weight::Medium, &t, 36.0);
            fonts.draw(&mut s, Weight::Medium, &t, 36.0, (g.w - w) / 2, 600, 0x50);
        }
        _ => {}
    }
    let mut y = BODY_TOP;
    for k in starts[page]..end {
        let (e, lines, row_h) = (&rows_in[k], &titles[k], heights[k]);
        let busy = e.busy;
        // A busy row is filled black and its text inset 16 px, so it stays inside the measure.
        let (inset, ink, sub) = if busy { (16, 255, 0xD0) } else { (0, 0, 0x50) };
        if busy {
            s.fill_rect(Rect::new(g.tx, y + 2, MEASURE as u32, row_h as u32 - 6), 0);
        } else {
            s.fill_rect(Rect::new(g.tx, y, (MEASURE) as u32, 2), 0xB0);
        }
        let (tx, tw) = (g.tx + inset, MEASURE - 2 * inset);
        for (i, l) in lines.iter().take(2).enumerate() {
            let l = if i == 1 && lines.len() > 2 {
                fonts.ellipsize(Weight::Bold, &format!("{l} …"), 34.0, TITLE_W)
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
        let meta_y = y + 46 + 42 * (lines.len().clamp(1, 2) as i32 - 1) + 40;
        let meta_w = if busy { tw - 190 } else { tw };
        let meta = fonts.ellipsize(Weight::Regular, &e.meta, 26.0, meta_w);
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
        // Landscape: only the text column opens an item; the margins page-turn.
        let row_rect = if orientation == Orientation::Landscape {
            Rect::new(g.tx, y, MEASURE as u32, row_h as u32)
        } else {
            Rect::new(0, y, g.w as u32, row_h as u32)
        };
        rows.push((row_rect, e.target.clone()));
        y += row_h;
    }
    rows.append(&mut targets);
    Frame {
        orientation: g.o,
        surface: s,
        dynamic: Vec::new(),
        targets: rows,
        pages: count,
    }
}

/// The reading index: one paginated list of items (title, publication, minutes).
/// `queue` `None` lists every entry under "Reading queue"; `Some(q)` lists that queue's entries
/// ([`queue_entries`]) under "<Queue> · N" (the Bookshelf has no index entries, so it renders an
/// empty list). Items whose id is in `read` (locally marked read) are omitted from the list, the
/// count and the page count.
/// The row of `pending` (an open waiting on a fetch) is drawn busy: filled black with inverted text
/// and a `loading…` marker on its meta line.
pub fn reading_index(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    queue: Option<QueueId>,
    page: usize,
    orientation: Orientation,
    read: &HashSet<String>,
    pending: Option<&str>,
) -> Frame {
    let all: Vec<&ReadingEntry> = match (feed.value(), queue) {
        (None, _) | (Some(_), Some(QueueId::Bookshelf)) => Vec::new(),
        (Some(i), None) => i.items.iter().collect(),
        (Some(i), Some(q)) => queue_entries(i, q),
    };
    let rows: Vec<IdxRow> = all
        .into_iter()
        .filter(|e| !read.contains(&e.id))
        .map(|e| IdxRow {
            title: e.title.clone(),
            meta: index_meta(e.publication.as_deref(), e.minutes, e.date.as_deref()),
            target: Target::ReadingRow(e.id.clone()),
            busy: pending == Some(e.id.as_str()),
        })
        .collect();
    let name = match queue {
        None => "Reading queue".to_string(),
        Some(q) => format!("{} · {}", q.label(), rows.len()),
    };
    let header = feed
        .note()
        .map_or(name.clone(), |n| format!("{name} · {n}"));
    let blank = match feed {
        Feed::Missing(r) => Blank::Unavailable(r.as_deref()),
        _ => Blank::Left("queue empty"),
    };
    index_frame(fonts, orientation, &header, &rows, page, blank)
}

/// The Bookshelf list: one paginated list of books (title, "author · NN%"), each row a
/// `Target::Book(path)`. An empty list draws `note` (default "No books found") centred.
pub fn bookshelf_index(
    fonts: &Fonts,
    books: &[BookEntry],
    page: usize,
    orientation: Orientation,
    note: Option<&str>,
) -> Frame {
    let rows: Vec<IdxRow> = books
        .iter()
        .map(|b| {
            let mut parts: Vec<String> = Vec::new();
            if let Some(a) = &b.author {
                parts.push(a.clone());
            }
            if let Some(p) = b.percent {
                parts.push(format!("{p}%"));
            }
            IdxRow {
                title: b.title.clone(),
                meta: parts.join(" · "),
                target: Target::Book(b.path.clone()),
                busy: false,
            }
        })
        .collect();
    let header = format!("{} · {}", QueueId::Bookshelf.label(), rows.len());
    index_frame(
        fonts,
        orientation,
        &header,
        &rows,
        page,
        Blank::Centre(note.unwrap_or("No books found")),
    )
}

/// `YYYY-MM-DD` as `Nov 11` (English 3-letter month, no leading zero, no year); `None` if malformed.
pub(crate) fn short_date(d: &str) -> Option<String> {
    let b = d.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let t = &b[r];
        t.iter()
            .all(u8::is_ascii_digit)
            .then(|| t.iter().fold(0, |a, c| a * 10 + (c - b'0') as u32))
    };
    let (y, m, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + leap as u32,
        _ => return None,
    };
    (1..=max)
        .contains(&day)
        .then(|| format!("{} {day}", &crate::MONTHS[m as usize - 1][..3]))
}

/// Index row meta line: `publication · N min · Nov 11`, each part only when present.
pub(crate) fn index_meta(
    publication: Option<&str>,
    minutes: Option<u32>,
    date: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(p) = publication {
        parts.push(p.to_string());
    }
    if let Some(m) = minutes {
        parts.push(format!("{m} min"));
    }
    if let Some(d) = date.and_then(short_date) {
        parts.push(d);
    }
    parts.join(" · ")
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
    /// Styled runs, drawn left to right (empty for image lines).
    runs: Vec<(String, Weight)>,
    /// The block's base weight (bullets, and the run weight when no bold applies).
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

/// Text scale of each reader preset ([`READER_SIZES`] order; Medium is the base metrics).
const PRESET_SCALE: [f32; 3] = [0.85, 1.0, 1.2];

/// Line pitch of body text (30 px type), and the gaps before a paragraph/quote/callout and a list item.
const PITCH: i32 = 40;
const PARA_GAP: i32 = 14;
const LIST_GAP: i32 = 4;

/// The trimmed text of `text` as runs: `bold` ranges (half-open char offsets into the untrimmed
/// `text`) in `Weight::Bold`, the rest in `base`. A range that is empty, inverted, out of bounds
/// or overlaps an accepted one is ignored (rendered regular); ranges are clipped to the trim.
fn block_runs(text: &str, bold: &[(u32, u32)], base: Weight) -> Vec<(String, Weight)> {
    let total = text.chars().count();
    let lead = text.chars().take_while(|c| c.is_whitespace()).count();
    let trimmed = text.trim();
    let tlen = trimmed.chars().count();
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    let mut prev_end = 0usize;
    for &(s, e) in bold {
        let (s, e) = (s as usize, e as usize);
        if s >= e || e > total || s < prev_end {
            continue;
        }
        prev_end = e;
        let (s, e) = (s.saturating_sub(lead), e.saturating_sub(lead).min(tlen));
        if s < e {
            cuts.push((s, e));
        }
    }
    let mut out: Vec<(String, Weight)> = Vec::new();
    let mut ci = 0;
    for (i, ch) in trimmed.chars().enumerate() {
        while ci < cuts.len() && i >= cuts[ci].1 {
            ci += 1;
        }
        let w = if ci < cuts.len() && i >= cuts[ci].0 {
            Weight::Bold
        } else {
            base
        };
        match out.last_mut() {
            Some((t, lw)) if *lw == w => t.push(ch),
            _ => out.push((ch.to_string(), w)),
        }
    }
    out
}

/// How one wrapped block is set: its type, spacing and decoration.
struct Style {
    weight: Weight,
    px: f32,
    gray: u8,
    indent: i32,
    gap: i32,
    h: i32,
    bullet: Option<u8>,
    bar: bool,
}

impl Style {
    /// Body text at the standard pitch; the per-kind arms override what differs.
    const BODY: Style = Style {
        weight: Weight::Regular,
        px: 30.0,
        gray: 0,
        indent: 0,
        gap: PARA_GAP,
        h: PITCH,
        bullet: None,
        bar: false,
    };

    /// The style of a text block of `kind` (`None`: the kind draws nothing here).
    fn of(b: &Block) -> Option<Style> {
        let q = if b.quoted { QUOTE_INDENT } else { 0 };
        Some(match b.kind {
            BlockKind::Heading => {
                let px = match b.level {
                    Some(1) => 40.0,
                    Some(2) => 34.0,
                    _ => 30.0,
                };
                Style {
                    weight: Weight::Bold,
                    px,
                    gap: 30,
                    h: (px * 1.35) as i32,
                    ..Style::BODY
                }
            }
            BlockKind::Paragraph => Style {
                indent: q,
                bar: b.quoted,
                ..Style::BODY
            },
            BlockKind::ListItem => {
                let lvl = b.level.unwrap_or(0).min(3);
                Style {
                    indent: q + 40 + LEVEL_INDENT * lvl as i32,
                    gap: LIST_GAP,
                    bullet: Some(lvl),
                    bar: b.quoted,
                    ..Style::BODY
                }
            }
            BlockKind::Quote | BlockKind::Callout => Style {
                weight: Weight::Medium,
                gray: 0x30,
                indent: QUOTE_INDENT,
                bar: true,
                ..Style::BODY
            },
            BlockKind::Image | BlockKind::Other => return None,
        })
    }
}

/// Wrap `runs` under `st` and push the lines (gap and bullet only on the first).
fn push_lines(out: &mut Vec<Line>, f: &Fonts, runs: &[(&str, Weight)], st: &Style, k: f32) {
    // Preset scale: type size, line pitch and paragraph gap (exactly the base at 1.0).
    let (px, h, gap) = (
        st.px * k,
        (st.h as f32 * k).round() as i32,
        (st.gap as f32 * k).round() as i32,
    );
    for (i, l) in f
        .wrap_runs(runs, px, MEASURE - st.indent)
        .into_iter()
        .enumerate()
    {
        out.push(Line {
            runs: l,
            weight: st.weight,
            px,
            gray: st.gray,
            indent: st.indent,
            gap: if i == 0 { gap } else { 0 },
            h,
            bullet: if i == 0 { st.bullet } else { None },
            bar: st.bar,
            img: None,
        });
    }
}

fn build_lines<'a>(
    f: &Fonts,
    item: &ReadingItem,
    k: f32,
    images: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> Vec<Line> {
    let mut out = Vec::new();
    let title = Style {
        weight: Weight::Bold,
        px: 44.0,
        gap: 0,
        h: 58,
        ..Style::BODY
    };
    push_lines(&mut out, f, &[(&item.title, Weight::Bold)], &title, k);
    if let Some(p) = &item.publication {
        let publ = Style {
            weight: Weight::Medium,
            px: 26.0,
            gray: 0x60,
            gap: 6,
            h: 40,
            ..Style::BODY
        };
        push_lines(&mut out, f, &[(p, Weight::Medium)], &publ, k);
    }
    for b in &item.blocks {
        if b.kind == BlockKind::Image {
            out.push(image_line(b, images));
            continue;
        }
        let Some(st) = Style::of(b) else { continue };
        if b.text.trim().is_empty() {
            continue;
        }
        // Headings are all bold; every other kind wraps its bold ranges over the style's weight.
        let runs = match b.kind {
            BlockKind::Heading => vec![(b.text.trim().to_string(), Weight::Bold)],
            _ => block_runs(&b.text, &b.bold, st.weight),
        };
        let refs: Vec<(&str, Weight)> = runs.iter().map(|(t, w)| (t.as_str(), *w)).collect();
        push_lines(&mut out, f, &refs, &st, k);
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
        runs: Vec::new(),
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

/// An item laid out once for one orientation: wrapped lines, page breaks and decoded images.
/// Draw any page from it with [`ItemLayout::page_frame`]; a different item or orientation needs
/// a new layout.
pub struct ItemLayout {
    g: Geo,
    preset: u8,
    title: String,
    lines: Vec<Line>,
    pages: Vec<Vec<(usize, i32)>>,
}

impl ItemLayout {
    /// Lay `item` out for `orientation`. `images` maps an image block's `src` to its pixels
    /// (copied here once); a missing or mismatched image draws its placeholder.
    pub fn new<'a>(
        fonts: &Fonts,
        item: &ReadingItem,
        orientation: Orientation,
        preset: u8,
        images: &dyn Fn(&str) -> Option<Gray<'a>>,
    ) -> ItemLayout {
        let g = Geo::new(orientation);
        let preset = preset.min(READER_SIZES.len() as u8 - 1);
        let lines = build_lines(fonts, item, PRESET_SCALE[preset as usize], images);
        let pages = paginate(g, &lines);
        ItemLayout {
            g,
            preset,
            title: item.title.clone(),
            lines,
            pages,
        }
    }

    pub fn orientation(&self) -> Orientation {
        self.g.o
    }

    /// The reader text preset this layout was built for (an index into [`READER_SIZES`]; a larger
    /// request is built as, and reports, the largest preset).
    pub fn preset(&self) -> u8 {
        self.preset
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// One page (clamped to the last; title first on page 1). `marked` is the item's read mark:
    /// the chrome shows `Mark read` (false) or a checked `Read` (true) as `Target::MarkRead` on
    /// every page; the bottom bar draws `nav` (a disabled end has no target). The frame carries
    /// the page count.
    pub fn page_frame(&self, fonts: &Fonts, page: usize, marked: bool, nav: &ItemNav) -> Frame {
        let g = self.g;
        let count = self.pages.len();
        let page = page.min(count - 1);
        let mut s = g.surface();
        let targets = chrome(
            g,
            fonts,
            &mut s,
            &self.title,
            page,
            count,
            Some(marked),
            Footer::Bar(nav),
        );
        for &(i, y) in &self.pages[page] {
            let l = &self.lines[i];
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
            let mut pen = x;
            for (t, w) in &l.runs {
                pen += fonts.draw(&mut s, *w, t, l.px, pen, baseline, l.gray);
            }
        }
        Frame {
            orientation: g.o,
            surface: s,
            dynamic: Vec::new(),
            targets,
            pages: count,
        }
    }
}

fn draw_image(g: Geo, f: &Fonts, s: &mut Surface, img: &Img, y: i32, h: i32) {
    match &img.pixels {
        Some((w, ph, data)) => {
            // Clip to the page body (an image taller than it cannot be split).
            let rows = (*ph).min((g.body_bottom() - y).max(0) as u32);
            let x = g.tx + (MEASURE - *w as i32) / 2;
            let n = *w as usize * rows as usize;
            s.blit(&data[..n], *w, rows, x, y);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn bold_text(runs: &[(String, Weight)]) -> String {
        runs.iter()
            .filter(|(_, w)| *w == Weight::Bold)
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn block_runs_valid_ranges_and_trim_shift() {
        let r = block_runs("  héllo wörld ok  ", &[(2, 7), (8, 13)], Weight::Medium);
        assert_eq!(bold_text(&r), "héllo|wörld");
        let all: String = r.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(all, "héllo wörld ok");
        // a range straddling the leading trim is clipped to the visible text
        let r = block_runs("  abc", &[(0, 4)], Weight::Regular);
        assert_eq!(bold_text(&r), "ab");
    }

    #[test]
    fn block_runs_invalid_ranges_render_regular() {
        let t = "añb 中文 end";
        for bad in [
            vec![(5, 2)],
            vec![(3, 3)],
            vec![(0, 999)],
            vec![(u32::MAX, u32::MAX)],
            vec![(0, 3), (2, 5)],
            vec![(4, 6), (0, 2)],
        ] {
            let r = block_runs(t, &bad, Weight::Regular);
            let all: String = r.iter().map(|(t, _)| t.as_str()).collect();
            assert_eq!(all, t, "{bad:?}");
        }
        assert_eq!(bold_text(&block_runs(t, &[(5, 2)], Weight::Regular)), "");
        assert_eq!(bold_text(&block_runs(t, &[(0, 999)], Weight::Regular)), "");
        assert_eq!(
            bold_text(&block_runs(t, &[(0, 3), (2, 5)], Weight::Regular)),
            "añb"
        );
        assert_eq!(
            bold_text(&block_runs(t, &[(4, 6), (0, 2)], Weight::Regular)),
            "中文"
        );
    }

    #[test]
    fn short_date_formats_and_rejects() {
        assert_eq!(short_date("2026-11-11").as_deref(), Some("Nov 11"));
        assert_eq!(short_date("2026-01-05").as_deref(), Some("Jan 5"));
        assert_eq!(short_date("2024-02-29").as_deref(), Some("Feb 29"));
        for bad in [
            "",
            "2026-13-01",
            "2026-00-10",
            "2026-02-30",
            "2025-02-29",
            "2026-1-1",
            "2026/11/11",
            "2026-11-1x",
            "Nov 11",
            "２０２６-11-11",
            "2026-11-11T00:00",
        ] {
            assert_eq!(short_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn index_meta_combinations() {
        let d = Some("2026-11-11");
        assert_eq!(index_meta(None, None, d), "Nov 11");
        assert_eq!(index_meta(Some("Pub"), None, d), "Pub · Nov 11");
        assert_eq!(index_meta(None, Some(5), d), "5 min · Nov 11");
        assert_eq!(index_meta(Some("Pub"), Some(5), d), "Pub · 5 min · Nov 11");
        assert_eq!(index_meta(Some("Pub"), Some(5), Some("bad")), "Pub · 5 min");
        assert_eq!(index_meta(None, None, None), "");
    }
}
