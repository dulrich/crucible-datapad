//! Reading index (paginated list of items) and the item reader (paginated block model).

use crate::controls::{outline_button, settings_button_sized};
use crate::text::{Fonts, Run, Weight};
use crate::{
    frame_rect, queue_entries, size, BookEntry, Feed, Frame, Orientation, QueueId, Target,
    READER_SIZES,
};
use feeds::models::{Block, BlockKind, Note, ReadingEntry, ReadingIndex, ReadingItem, TocEntry};
use screen::{Rect, Surface};
use std::collections::{HashMap, HashSet};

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
    /// The book control bar: section buttons, Contents, Settings.
    Book(&'a BookNav),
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
    /// Percent read, 0..=100, drawn after the position in the chrome header; `None` draws nothing.
    pub progress: Option<u8>,
}

/// Book reader bar state. The page-zone taps stay `Target::PrevPage`/`NextPage` (the session
/// crosses a section boundary when the page index runs off either end); the bar's section
/// buttons emit `Target::PrevItem`/`NextItem` (previous/next section) and are disabled when the
/// matching flag is false.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookNav {
    /// A previous section exists.
    pub prev_section: bool,
    /// A next section exists.
    pub next_section: bool,
    /// Section label such as `3/12`, drawn as `section 3/12` beside the title.
    pub label: String,
    /// Percent read of the whole book, drawn after the label; `None` draws nothing.
    pub progress: Option<u8>,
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
    sub: Option<&str>,
) -> Vec<(Rect, Target)> {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(s, back, 3, 0);
    f.draw(s, Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let hdr_w = match mark {
        Some(_) => (mark_rect(g).x - 16 - (M + 230)).min(600),
        None => 600,
    };
    let t = f.ellipsize(Weight::Medium, header, 26.0, hdr_w);
    if let Some(pos) = sub {
        f.draw(s, Weight::Medium, &t, 26.0, M + 230, 76, 0x50);
        f.draw(s, Weight::Regular, pos, 22.0, M + 230, 108, 0x70);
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
        Footer::Book(nav) => {
            let by = g.h - BODY_FOOT;
            s.fill_rect(Rect::new(M, by, (g.w - 2 * M) as u32, 2), 0xB0);
            let y = by + 16;
            let (bw, cw, sw, gap) = (170, 160, BAR_SETTINGS_W, 10);
            bar_targets.extend(outline_button(
                s,
                f,
                Rect::new(M, y, bw as u32, BAR_BTN_H as u32),
                "‹ Section",
                26.0,
                nav.prev_section.then_some(Target::PrevItem),
            ));
            bar_targets.extend(outline_button(
                s,
                f,
                Rect::new(M + bw + gap, y, cw as u32, BAR_BTN_H as u32),
                "Contents",
                26.0,
                Some(Target::Toc),
            ));
            bar_targets.extend(settings_button_sized(
                s,
                f,
                M + bw + gap + cw + gap,
                y,
                sw,
                BAR_BTN_H,
            ));
            let w = f.measure(Weight::Medium, &label, 30.0);
            f.draw(
                s,
                Weight::Medium,
                &label,
                30.0,
                (M + bw + cw + sw + 3 * gap + g.w - M - bw) / 2 - w / 2,
                y + BAR_BTN_H / 2 + 10,
                0,
            );
            bar_targets.extend(outline_button(
                s,
                f,
                Rect::new(g.w - M - bw, y, bw as u32, BAR_BTN_H as u32),
                "Section ›",
                26.0,
                nav.next_section.then_some(Target::NextItem),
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
    let mut targets = chrome(
        g,
        fonts,
        &mut s,
        header,
        page,
        count,
        None,
        Footer::Pager,
        None,
    );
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
/// and a `loading…` marker on its meta line. A row whose id is in `progress` (item id → percent)
/// ends its meta line with `NN%`.
#[allow(clippy::too_many_arguments)]
pub fn reading_index(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    queue: Option<QueueId>,
    page: usize,
    orientation: Orientation,
    read: &HashSet<String>,
    pending: Option<&str>,
    progress: &HashMap<String, u8>,
) -> Frame {
    let all: Vec<&ReadingEntry> = match (feed.value(), queue) {
        (None, _) | (Some(_), Some(QueueId::Bookshelf)) => Vec::new(),
        (Some(i), None) => i.items.iter().collect(),
        (Some(i), Some(q)) => queue_entries(i, q),
    };
    let rows: Vec<IdxRow> = all
        .into_iter()
        .filter(|e| !read.contains(&e.id))
        .map(|e| {
            let mut meta = index_meta(e.publication.as_deref(), e.minutes, e.date.as_deref());
            if let Some(p) = progress.get(&e.id) {
                if !meta.is_empty() {
                    meta.push_str(" · ");
                }
                meta.push_str(&format!("{p}%"));
            }
            IdxRow {
                title: e.title.clone(),
                meta,
                target: Target::ReadingRow(e.id.clone()),
                busy: pending == Some(e.id.as_str()),
            }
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
/// `Target::OpenBook(id)` when the entry has a converted-book id, else `Target::Book(path)`. An empty list draws `note` (default "No books found") centred.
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
                target: b.target(),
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

/// Where a laid-out line sits in its source: block index and the half-open Unicode scalar range
/// of `Block.text` it covers (an image line is `start == end == 0`).
#[derive(Clone, Copy, Debug)]
struct LineSrc {
    block: u32,
    start: u32,
    end: u32,
}

struct Line {
    /// Styled `(text, weight, note tag)` pieces, drawn left to right (empty for image lines). A
    /// tag above 0 is `note_ids[tag - 1]`.
    pieces: Vec<(String, Weight, u32)>,
    /// Source range; `None` for the title and publication lines.
    src: Option<LineSrc>,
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

/// A styled segment of a block's trimmed text: `src` is the char offset of its first char in the
/// untrimmed `text`; `tag` is a note tag (0 = none).
struct Seg {
    text: String,
    w: Weight,
    src: u32,
    tag: u32,
}

/// Accept `ranges` the way the wire contract allows: a range that is empty, inverted, out of
/// bounds (`> total`) or overlaps an accepted one is dropped.
fn valid_ranges<T>(
    total: usize,
    ranges: impl IntoIterator<Item = (u32, u32, T)>,
) -> Vec<(usize, usize, T)> {
    let mut out = Vec::new();
    let mut prev_end = 0usize;
    for (s, e, t) in ranges {
        let (s, e) = (s as usize, e as usize);
        if s >= e || e > total || s < prev_end {
            continue;
        }
        prev_end = e;
        out.push((s, e, t));
    }
    out
}

/// The trimmed text of `text` as segments: `bold` ranges (half-open char offsets into the
/// untrimmed `text`) in `Weight::Bold`, then `italic` ranges in `Weight::Italic` (bold wins), the
/// rest in `base`; each `notes` range gets a fresh tag (its id pushed on `note_ids`, tag = index
/// + 1). Invalid ranges are ignored (see [`valid_ranges`]); ranges are clipped to the trim.
fn block_segs(
    text: &str,
    bold: &[(u32, u32)],
    italic: &[(u32, u32)],
    notes: &[(u32, u32, String)],
    base: Weight,
    note_ids: &mut Vec<String>,
) -> Vec<Seg> {
    let total = text.chars().count();
    let lead = text.chars().take_while(|c| c.is_whitespace()).count();
    let mut w_at = vec![base; total];
    for (s, e, _) in valid_ranges(total, italic.iter().map(|&(s, e)| (s, e, ()))) {
        w_at[s..e].fill(Weight::Italic);
    }
    for (s, e, _) in valid_ranges(total, bold.iter().map(|&(s, e)| (s, e, ()))) {
        w_at[s..e].fill(Weight::Bold);
    }
    let mut tag_at = vec![0u32; total];
    for (s, e, id) in valid_ranges(total, notes.iter().map(|(s, e, id)| (*s, *e, id))) {
        note_ids.push(id.clone());
        tag_at[s..e].fill(note_ids.len() as u32);
    }
    let mut out: Vec<Seg> = Vec::new();
    for (i, ch) in text.trim().chars().enumerate() {
        let at = lead + i;
        let (w, tag) = (w_at[at], tag_at[at]);
        match out.last_mut() {
            Some(sg) if sg.w == w && sg.tag == tag => sg.text.push(ch),
            _ => out.push(Seg {
                text: ch.to_string(),
                w,
                src: at as u32,
                tag,
            }),
        }
    }
    out
}

/// [`block_segs`] without italics or notes, as plain `(text, weight)` runs.
#[cfg(test)]
fn block_runs(text: &str, bold: &[(u32, u32)], base: Weight) -> Vec<(String, Weight)> {
    block_segs(text, bold, &[], &[], base, &mut Vec::new())
        .into_iter()
        .map(|g| (g.text, g.w))
        .collect()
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

/// Wrap `runs` under `st` and push the lines (gap and bullet only on the first). `block` is the
/// source block index for lines that carry source offsets (`None` for title lines).
fn push_lines(
    out: &mut Vec<Line>,
    f: &Fonts,
    runs: &[Run],
    st: &Style,
    k: f32,
    block: Option<u32>,
) {
    // Preset scale: type size, line pitch and paragraph gap (exactly the base at 1.0).
    let (px, h, gap) = (
        st.px * k,
        (st.h as f32 * k).round() as i32,
        (st.gap as f32 * k).round() as i32,
    );
    for (i, l) in f
        .wrap_tagged(runs, px, MEASURE - st.indent)
        .into_iter()
        .enumerate()
    {
        out.push(Line {
            pieces: l.pieces,
            src: block.map(|block| LineSrc {
                block,
                start: l.start,
                end: l.end,
            }),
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

/// Lines plus the per-block facts anchors and progress need.
struct Built {
    lines: Vec<Line>,
    /// Note id of tag `n + 1`.
    note_ids: Vec<String>,
    /// Source chars of each block that was laid out (0 for images and skipped blocks).
    block_chars: Vec<u32>,
}

fn plain(text: &str, w: Weight) -> Run<'_> {
    Run {
        text,
        w,
        src: 0,
        tag: 0,
    }
}

/// `lead`: an optional `(title, publication)` laid out before the blocks.
fn build_lines<'a>(
    f: &Fonts,
    lead: Option<(&str, Option<&str>)>,
    blocks: &[Block],
    k: f32,
    images: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> Built {
    let mut out = Vec::new();
    let mut note_ids = Vec::new();
    let mut block_chars = vec![0u32; blocks.len()];
    if let Some((title, publication)) = lead {
        let st = Style {
            weight: Weight::Bold,
            px: 44.0,
            gap: 0,
            h: 58,
            ..Style::BODY
        };
        push_lines(&mut out, f, &[plain(title, Weight::Bold)], &st, k, None);
        if let Some(p) = publication {
            let publ = Style {
                weight: Weight::Medium,
                px: 26.0,
                gray: 0x60,
                gap: 6,
                h: 40,
                ..Style::BODY
            };
            push_lines(&mut out, f, &[plain(p, Weight::Medium)], &publ, k, None);
        }
    }
    for (bi, b) in blocks.iter().enumerate() {
        if b.kind == BlockKind::Image {
            out.push(image_line(b, bi as u32, images));
            continue;
        }
        let Some(st) = Style::of(b) else { continue };
        if b.text.trim().is_empty() {
            continue;
        }
        block_chars[bi] = b.text.chars().count() as u32;
        // Headings are all bold; every other kind wraps its bold and italic ranges over the
        // style's weight. Note references apply to both.
        let segs = match b.kind {
            BlockKind::Heading => {
                block_segs(&b.text, &[], &[], &b.notes, Weight::Bold, &mut note_ids)
            }
            _ => block_segs(
                &b.text,
                &b.bold,
                &b.italic,
                &b.notes,
                st.weight,
                &mut note_ids,
            ),
        };
        let runs: Vec<Run> = segs
            .iter()
            .map(|g| Run {
                text: &g.text,
                w: g.w,
                src: g.src,
                tag: g.tag,
            })
            .collect();
        push_lines(&mut out, f, &runs, &st, k, Some(bi as u32));
    }
    Built {
        lines: out,
        note_ids,
        block_chars,
    }
}

/// One atomic image line: the supplied buffer when it matches the declared size, else a placeholder.
fn image_line<'a>(b: &Block, block: u32, images: &dyn Fn(&str) -> Option<Gray<'a>>) -> Line {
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
        pieces: Vec::new(),
        src: Some(LineSrc {
            block,
            start: 0,
            end: 0,
        }),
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
/// a new layout. Every text line knows its source range, so a position survives a re-layout at
/// another size or orientation as an anchor (`block`, `char`): see [`ItemLayout::anchor_of`] and
/// [`ItemLayout::page_of`].
pub struct ItemLayout {
    g: Geo,
    preset: u8,
    title: String,
    lines: Vec<Line>,
    pages: Vec<Vec<(usize, i32)>>,
    note_ids: Vec<String>,
    /// Source chars of each block laid out; `prefix[i]` = sum over blocks before `i`.
    prefix: Vec<u32>,
    total_chars: u32,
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
        ItemLayout::from_blocks(
            fonts,
            &item.title,
            Some((&item.title, item.publication.as_deref())),
            &item.blocks,
            orientation,
            preset,
            images,
        )
    }

    /// Lay out `blocks` (a book section, a note, an item body). `header` is the chrome title;
    /// `lead` is an optional `(title, publication)` drawn as heading lines before the blocks
    /// (a book section or a note passes `None`). Block indices in anchors index `blocks`.
    pub fn from_blocks<'a>(
        fonts: &Fonts,
        header: &str,
        lead: Option<(&str, Option<&str>)>,
        blocks: &[Block],
        orientation: Orientation,
        preset: u8,
        images: &dyn Fn(&str) -> Option<Gray<'a>>,
    ) -> ItemLayout {
        let g = Geo::new(orientation);
        let preset = preset.min(READER_SIZES.len() as u8 - 1);
        let built = build_lines(fonts, lead, blocks, PRESET_SCALE[preset as usize], images);
        let pages = paginate(g, &built.lines);
        let mut prefix = Vec::with_capacity(built.block_chars.len());
        let mut acc = 0u32;
        for c in &built.block_chars {
            prefix.push(acc);
            acc += c;
        }
        ItemLayout {
            g,
            preset,
            title: header.to_string(),
            lines: built.lines,
            pages,
            note_ids: built.note_ids,
            prefix,
            total_chars: acc,
        }
    }

    /// A footnote body: the note's blocks, no title lines, chrome title `Note`.
    pub fn for_note<'a>(
        fonts: &Fonts,
        note: &Note,
        orientation: Orientation,
        preset: u8,
        images: &dyn Fn(&str) -> Option<Gray<'a>>,
    ) -> ItemLayout {
        ItemLayout::from_blocks(
            fonts,
            "Note",
            None,
            &note.blocks,
            orientation,
            preset,
            images,
        )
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

    /// The page holding source char `char` of block `block` (indices into the laid-out blocks;
    /// `char` is a Unicode scalar offset into `Block.text`). A char in collapsed whitespace or
    /// between lines belongs to the next line; a position past the end is the last page.
    pub fn page_of(&self, block: u32, char: u32) -> usize {
        let hit = self.lines.iter().position(|l| {
            l.src.is_some_and(|s| {
                let end = if l.img.is_some() { 1 } else { s.end };
                (s.block, end) > (block, char)
            })
        });
        match hit {
            Some(li) => self
                .pages
                .iter()
                .position(|p| p.iter().any(|&(i, _)| i == li))
                .unwrap_or(self.pages.len() - 1),
            None => self.pages.len() - 1,
        }
    }

    /// The first source position on `page` (clamped): `(block, char)`; an image line is char 0.
    /// A page with no source line (only title lines) reports the end of the preceding source line,
    /// or `(0, 0)` at the very start.
    pub fn anchor_of(&self, page: usize) -> (u32, u32) {
        let page = page.min(self.pages.len() - 1);
        let first = self.pages[page].first().map_or(0, |&(i, _)| i);
        for &(i, _) in &self.pages[page] {
            if let Some(s) = self.lines[i].src {
                return (s.block, s.start);
            }
        }
        self.lines[..first]
            .iter()
            .rev()
            .find_map(|l| l.src.map(|s| (s.block, s.end)))
            .unwrap_or((0, 0))
    }

    /// Source chars of the laid-out blocks that precede the start of `page`.
    pub fn chars_before(&self, page: usize) -> u32 {
        let (b, c) = self.anchor_of(page);
        self.prefix
            .get(b as usize)
            .copied()
            .unwrap_or(self.total_chars)
            + c
    }

    /// Source chars of all laid-out blocks (the progress denominator).
    pub fn total_chars(&self) -> u32 {
        self.total_chars
    }

    /// Fraction read when `page` opens: chars before its anchor over the total (0.0 when there
    /// is no text).
    pub fn progress(&self, page: usize) -> f32 {
        if self.total_chars == 0 {
            return 0.0;
        }
        (self.chars_before(page) as f32 / self.total_chars as f32).clamp(0.0, 1.0)
    }

    /// One page (clamped to the last; title first on page 1). `marked` is the item's read mark:
    /// the chrome shows `Mark read` (false) or a checked `Read` (true) as `Target::MarkRead` on
    /// every page; the bottom bar draws `nav` (a disabled end has no target; `nav.progress` adds
    /// `NN%` to the header). Note-reference spans are `Target::Note(id)` targets, ahead of the
    /// page zones. The frame carries the page count.
    pub fn page_frame(&self, fonts: &Fonts, page: usize, marked: bool, nav: &ItemNav) -> Frame {
        let mut parts: Vec<String> = Vec::new();
        if let Some((n, total)) = nav.position {
            parts.push(format!("item {n} of {total}"));
        }
        if let Some(p) = nav.progress {
            parts.push(format!("{p}%"));
        }
        let sub = (!parts.is_empty()).then(|| parts.join(" · "));
        self.render(fonts, page, Some(marked), Footer::Bar(nav), sub.as_deref())
    }

    /// A book page: like [`ItemLayout::page_frame`] with no read mark and the book bar
    /// (`nav`: section flags, label, progress; the Contents button is `Target::Toc`).
    pub fn book_frame(&self, fonts: &Fonts, page: usize, nav: &BookNav) -> Frame {
        let mut sub = format!("section {}", nav.label);
        if let Some(p) = nav.progress {
            sub.push_str(&format!(" · {p}%"));
        }
        self.render(fonts, page, None, Footer::Book(nav), Some(&sub))
    }

    /// A footnote page: the pager footer (`n / N`, arrows) and Back; note spans inside it are
    /// targets too.
    pub fn note_frame(&self, fonts: &Fonts, page: usize) -> Frame {
        self.render(fonts, page, None, Footer::Pager, None)
    }

    fn render(
        &self,
        fonts: &Fonts,
        page: usize,
        mark: Option<bool>,
        footer: Footer,
        sub: Option<&str>,
    ) -> Frame {
        let g = self.g;
        let count = self.pages.len();
        let page = page.min(count - 1);
        let mut s = g.surface();
        let mut targets = chrome(
            g,
            fonts,
            &mut s,
            &self.title,
            page,
            count,
            mark,
            footer,
            sub,
        );
        let mut notes: Vec<(Rect, Target)> = Vec::new();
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
            for (t, w, tag) in &l.pieces {
                let dw = fonts.draw(&mut s, *w, t, l.px, pen, baseline, l.gray);
                if let Some(id) = (*tag as usize)
                    .checked_sub(1)
                    .and_then(|n| self.note_ids.get(n))
                {
                    // Underline the reference and widen its hit rect to a fingertip.
                    s.fill_rect(Rect::new(pen, baseline + 4, dw.max(1) as u32, 2), l.gray);
                    let pad = ((NOTE_MIN_W - dw) / 2).max(8);
                    let x0 = (pen - pad).max(0);
                    let x1 = (pen + dw + pad).min(g.w);
                    notes.push((
                        Rect::new(x0, y, (x1 - x0).max(1) as u32, l.h as u32),
                        Target::Note(id.clone()),
                    ));
                }
                pen += dw;
            }
        }
        // Note targets come before the page zones (the last two entries; first match wins).
        let at = targets.len() - 2;
        targets.splice(at..at, notes);
        Frame {
            orientation: g.o,
            surface: s,
            dynamic: Vec::new(),
            targets,
            pages: count,
        }
    }
}

/// Minimum width of a note-reference hit rect.
const NOTE_MIN_W: i32 = 64;

/// A book's table of contents: a paged list of `toc` entries, each row `Target::TocEntry(n)` (its
/// index in `toc`), indented by `level`, with Back. An empty list says `No contents`.
pub fn toc_index(fonts: &Fonts, toc: &[TocEntry], page: usize, orientation: Orientation) -> Frame {
    const TOC_ROW_H: i32 = 76;
    let g = Geo::new(orientation);
    let mut s = g.surface();
    let heights = vec![TOC_ROW_H; toc.len()];
    let starts = row_pages(g, &heights);
    let count = starts.len();
    let page = page.min(count - 1);
    let end = starts.get(page + 1).copied().unwrap_or(toc.len());
    let header = format!("Contents · {}", toc.len());
    let mut targets = chrome(
        g,
        fonts,
        &mut s,
        &header,
        page,
        count,
        None,
        Footer::Pager,
        None,
    );
    if toc.is_empty() {
        let t = "No contents";
        let w = fonts.measure(Weight::Medium, t, 36.0);
        fonts.draw(&mut s, Weight::Medium, t, 36.0, (g.w - w) / 2, 600, 0x50);
    }
    let mut rows = Vec::new();
    let mut y = BODY_TOP;
    for (k, e) in toc.iter().enumerate().take(end).skip(starts[page]) {
        let indent = 36 * e.level.min(4) as i32;
        s.fill_rect(Rect::new(g.tx, y, MEASURE as u32, 2), 0xB0);
        let w = if e.level == 0 {
            Weight::Bold
        } else {
            Weight::Medium
        };
        let t = fonts.ellipsize(w, &e.title, 30.0, MEASURE - indent);
        fonts.draw(&mut s, w, &t, 30.0, g.tx + indent, y + 48, 0);
        let row = if orientation == Orientation::Landscape {
            Rect::new(g.tx, y, MEASURE as u32, TOC_ROW_H as u32)
        } else {
            Rect::new(0, y, g.w as u32, TOC_ROW_H as u32)
        };
        rows.push((row, Target::TocEntry(k as u32)));
        y += TOC_ROW_H;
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

/// A footnote page: `note`'s blocks laid out like an item page, paged when long, with Back.
/// Convenience over [`ItemLayout::for_note`] + [`ItemLayout::note_frame`].
pub fn note_page<'a>(
    fonts: &Fonts,
    note: &Note,
    page: usize,
    orientation: Orientation,
    preset: u8,
    images: &dyn Fn(&str) -> Option<Gray<'a>>,
) -> Frame {
    ItemLayout::for_note(fonts, note, orientation, preset, images).note_frame(fonts, page)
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

#[cfg(test)]
mod offset_tests {
    use super::*;

    fn lines_of(blocks: &[Block]) -> Vec<(u32, u32, u32, String)> {
        let f = Fonts::embedded();
        let b = build_lines(&f, None, blocks, 1.0, &|_| None);
        b.lines
            .iter()
            .filter_map(|l| {
                l.src.map(|s| {
                    let t: String = l.pieces.iter().map(|(t, _, _)| t.as_str()).collect();
                    (s.block, s.start, s.end, t)
                })
            })
            .collect()
    }

    fn para(t: &str) -> Block {
        Block {
            kind: BlockKind::Paragraph,
            text: t.into(),
            ..Block::default()
        }
    }

    /// The source chars `[s, e)` of `text`.
    fn slice(text: &str, s: u32, e: u32) -> String {
        text.chars()
            .skip(s as usize)
            .take((e - s) as usize)
            .collect()
    }

    #[test]
    fn line_ranges_come_from_the_source_not_the_wrapped_text() {
        // collapsed spaces, a hard newline, multi-byte chars, leading/trailing space
        let text = "  Zoë   wandered\ncafé    after  naïve   tired — the end of the long line that wraps and wraps again and again here, and then some more words to be sure of it  ";
        let ls = lines_of(&[para(text)]);
        assert!(ls.len() >= 3, "{ls:?}");
        let mut prev_end = 0;
        for (b, s, e, shown) in &ls {
            assert_eq!(*b, 0);
            assert!(*s >= prev_end && s < e, "{s}..{e} after {prev_end}");
            prev_end = *e;
            // the source slice, with whitespace runs collapsed, is exactly what was drawn
            let collapsed = slice(text, *s, *e)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(&collapsed, shown, "{s}..{e}");
        }
        // starts at the first non-space char (offset 2), ends after the last (2 trailing spaces)
        assert_eq!(ls[0].1, 2);
        assert_eq!(ls.last().unwrap().2 as usize, text.chars().count() - 2);
    }

    #[test]
    fn span_crossing_a_wrap_keeps_tag_weight_and_offsets() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta";
        let mut b = para(text);
        b.notes = vec![(6, 120, "n".into())];
        b.italic = vec![(6, 120)];
        let f = Fonts::embedded();
        let built = build_lines(&f, None, std::slice::from_ref(&b), 1.0, &|_| None);
        assert_eq!(built.note_ids, ["n"]);
        let tagged: Vec<_> = built
            .lines
            .iter()
            .filter(|l| l.pieces.iter().any(|p| p.2 == 1))
            .collect();
        assert!(tagged.len() >= 2);
        let got: Vec<&str> = tagged
            .iter()
            .flat_map(|l| l.pieces.iter().filter(|p| p.2 == 1).map(|p| p.0.as_str()))
            .flat_map(str::split_whitespace)
            .collect();
        let want = slice(text, 6, 120);
        assert_eq!(got, want.split_whitespace().collect::<Vec<_>>());
        assert!(tagged.iter().all(|l| l
            .pieces
            .iter()
            .filter(|p| p.2 == 1)
            .all(|p| p.1 == Weight::Italic)));
    }
}
