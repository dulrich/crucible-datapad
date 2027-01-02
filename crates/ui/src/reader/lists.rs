use super::*;
use crate::strip::{strip_heading, top_strip, Slot, Strip, StripLeft};

/// One index row: a wrapped bold title, a meta line and the target a tap opens.
pub(super) struct IdxRow {
    pub(super) title: String,
    pub(super) meta: String,
    pub(super) target: Target,
    /// Drawn busy (filled black, `loading…`).
    pub(super) busy: bool,
}

/// What an empty page says.
pub(super) enum Blank<'a> {
    /// The feed itself is unavailable, with its reason.
    Unavailable(Option<&'a str>),
    /// Empty list, left-aligned note.
    Left(&'a str),
    /// Empty list, centred note.
    Centre(&'a str),
}

/// The header of a [`paged_list`]: the Back button and a title (the contents), or the shared top
/// strip (`home`, the title with page n / N, the magnifier and the light / rotate / Settings
/// cluster) with `light` the selected light segment.
#[derive(Clone, Copy)]
pub(super) enum ListHead {
    Back,
    /// `list`: the strip's left side is `home | list` (the local Bookshelf list).
    Strip {
        light: u8,
        list: bool,
    },
}

/// Draw rows `range` of `heights` from `y0`, one per `row(canvas, k, y)` call, each row's hit rect
/// spanning `x..x + w` and its height; returns the rects with the targets `row` gave. Shared by the
/// lists and the search results.
pub(crate) fn draw_rows(
    c: &mut Canvas,
    y0: i32,
    heights: &[i32],
    range: std::ops::Range<usize>,
    (x, w): (i32, i32),
    mut row: impl FnMut(&mut Canvas, usize, i32) -> Target,
) -> Vec<(Rect, Target)> {
    let mut y = y0;
    let mut hits = Vec::new();
    for k in range {
        let target = row(c, k, y);
        hits.push((Rect::new(x, y, w as u32, heights[k] as u32), target));
        y += heights[k];
    }
    hits
}

/// [`draw_rows`] for a list or an online list: from `g.top`, over the row span of the orientation (landscape: only the text column opens a row, so the margins page-turn).
pub(super) fn list_rows(
    c: &mut Canvas,
    g: Geo,
    heights: &[i32],
    range: std::ops::Range<usize>,
    row: impl FnMut(&mut Canvas, usize, i32) -> Target,
) -> Vec<(Rect, Target)> {
    let span = match g.o {
        Orientation::Landscape => (g.tx, MEASURE),
        Orientation::Portrait => (0, g.w),
    };
    draw_rows(c, g.top, heights, range, span, row)
}

/// Draw one index entry's row: the text column, busy or normal ink.
pub(super) fn draw_entry(
    c: &mut Canvas,
    g: Geo,
    (y, h): (i32, i32),
    lines: &[String],
    meta: &str,
    busy: bool,
) {
    let ink = if busy { RowInk::Busy } else { RowInk::Normal };
    draw_row(
        c,
        RowSpec {
            tx0: g.tx,
            y,
            h,
            lines,
            meta,
            ink,
        },
    );
}

/// The paginated list frame shared by the reading queues, the Bookshelf and the contents: the
/// header (`head`), the pager footer, the empty-list note and the row loop. `heights` is each
/// row's height; `row` draws row `k` at `y` and returns the target a tap on it opens.
#[allow(clippy::too_many_arguments)]
pub(super) fn paged_list(
    fonts: &Fonts,
    orientation: Orientation,
    header: &str,
    heights: &[i32],
    page: usize,
    head: ListHead,
    blank: Blank,
    mut row: impl FnMut(&mut Canvas, Geo, usize, i32) -> Target,
) -> Frame {
    let g = Geo::new(orientation);
    let mut c = Canvas::new(fonts, orientation);
    let starts = g.pages(heights);
    let count = starts.len();
    let page = page.min(count - 1);
    let end = starts.get(page + 1).copied().unwrap_or(heights.len());
    // The strip's controls win over the rows and the zones; Back is checked after the rows.
    let (mut front, mut back) = (Vec::new(), Vec::new());
    match head {
        ListHead::Back => back.push(back_header(&mut c, header)),
        ListHead::Strip { light, list } => {
            let strip = Strip {
                left: if list {
                    StripLeft::HomeList
                } else {
                    StripLeft::Home
                },
                slots: &[Slot::Search],
            };
            let d = top_strip(&mut c.s, fonts, orientation, light, strip);
            strip_heading(
                &mut c,
                &d,
                header,
                Some(&format!("page {} / {}", page + 1, count)),
            );
            front = d.targets;
            // The page label opens search too.
            let w = (d.text_end - d.text_x).max(0) as u32;
            front.push((Rect::new(d.text_x, 56, w, 40), Target::Search));
        }
    }
    let zones = pager_footer(&mut c, g, page, count);
    match blank {
        Blank::Unavailable(reason) => {
            c.center_in(Weight::Bold, "unavailable", 44.0, 0, g.w, 600, 0x50);
            if let Some(reason) = reason {
                let r = fonts.ellipsize(Weight::Regular, reason, 26.0, MEASURE);
                fonts.draw(&mut c.s, Weight::Regular, &r, 26.0, g.tx, 660, 0x70);
            }
        }
        Blank::Left(t) if heights.is_empty() => {
            fonts.draw(&mut c.s, Weight::Medium, t, 36.0, g.tx, 600, 0x50);
        }
        Blank::Centre(t) if heights.is_empty() => {
            let t = fonts.ellipsize(Weight::Medium, t, 36.0, MEASURE);
            c.center_in(Weight::Medium, &t, 36.0, 0, g.w, 600, 0x50);
        }
        _ => {}
    }
    let hits = list_rows(&mut c, g, heights, starts[page]..end, |c, k, y| {
        row(c, g, k, y)
    });
    front.extend(hits);
    front.extend(back);
    front.extend(zones);
    c.targets = front;
    c.finish(Vec::new(), count)
}

/// How a list row is inked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowInk {
    Normal,
    /// Filled black with inverted text and a `loading…` marker (text inset 16 px, so it stays
    /// inside the measure).
    Busy,
    /// Lighter greys; only the search results carry read rows.
    Read,
}

/// One list row to draw: at (`tx0`, `y`), `h` high (see [`row_height`]), its wrapped title
/// `lines` (up to two shown), the grey `meta` line and its `ink`.
pub(crate) struct RowSpec<'a> {
    pub(crate) tx0: i32,
    pub(crate) y: i32,
    pub(crate) h: i32,
    pub(crate) lines: &'a [String],
    pub(crate) meta: &'a str,
    pub(crate) ink: RowInk,
}

/// Draw one list row: a rule, up to two bold title lines and the grey meta line, inked by
/// `row.ink`. Shared by the lists and the search results.
pub(crate) fn draw_row(c: &mut Canvas, row: RowSpec) {
    let RowSpec {
        tx0,
        y,
        h: row_h,
        lines,
        meta,
        ink: row_ink,
    } = row;
    let busy = row_ink == RowInk::Busy;
    let fonts = c.f;
    let (inset, ink, sub) = match row_ink {
        RowInk::Busy => (16, 255, 0xD0),
        RowInk::Read => (0, 0x78, 0x98),
        RowInk::Normal => (0, 0, 0x50),
    };
    if busy {
        c.s.fill_rect(Rect::new(tx0, y + 2, MEASURE as u32, row_h as u32 - 6), 0);
    } else {
        c.s.fill_rect(Rect::new(tx0, y, MEASURE as u32, 2), 0xB0);
    }
    let (tx, tw) = (tx0 + inset, MEASURE - 2 * inset);
    for (i, l) in lines.iter().take(2).enumerate() {
        let l = if i == 1 && lines.len() > 2 {
            fonts.ellipsize(Weight::Bold, &format!("{l} …"), 34.0, TITLE_W)
        } else {
            l.clone()
        };
        fonts.draw(
            &mut c.s,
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
    let meta = fonts.ellipsize(Weight::Regular, meta, 26.0, meta_w);
    fonts.draw(&mut c.s, Weight::Regular, &meta, 26.0, tx, meta_y, sub);
    if busy {
        fonts.draw_right(
            &mut c.s,
            Weight::Bold,
            "loading…",
            26.0,
            tx0 + MEASURE - inset,
            meta_y,
            255,
        );
    }
}

/// An index row title's wrapped lines (the row shows at most 2).
pub(crate) fn wrap_title(fonts: &Fonts, title: &str) -> Vec<String> {
    fonts.wrap_memo(Weight::Bold, title, 34.0, TITLE_W)
}

/// An index row's height from its wrapped title: one or two title lines.
fn title_row_h(g: Geo, lines: &[String]) -> i32 {
    row_height(g.o, lines.len())
}

/// A list row's height in `o` for `lines` wrapped title lines (one or two shown).
pub(crate) fn row_height(o: Orientation, lines: usize) -> i32 {
    Geo::new(o).row_h() - TITLE_LINE * (2 - lines.clamp(1, 2) as i32)
}

/// The paginated index frame shared by the reading queues and the Bookshelf.
pub(super) fn index_frame(
    fonts: &Fonts,
    orientation: Orientation,
    header: &str,
    rows_in: &[IdxRow],
    page: usize,
    head: ListHead,
    blank: Blank,
) -> Frame {
    let g = Geo::new(orientation);
    // Titles wrap once: their line count (1 or 2 shown) sets each row's height and the paging.
    let titles: Vec<Vec<String>> = rows_in
        .iter()
        .map(|e| wrap_title(fonts, &e.title))
        .collect();
    let heights: Vec<i32> = titles.iter().map(|l| title_row_h(g, l)).collect();
    paged_list(
        fonts,
        orientation,
        header,
        &heights,
        page,
        head,
        blank,
        |c, g, k, y| {
            let e = &rows_in[k];
            draw_entry(c, g, (y, heights[k]), &titles[k], &e.meta, e.busy);
            e.target.clone()
        },
    )
}

/// What the session knows about the reading items beyond the feed.
#[derive(Clone, Debug, Default)]
pub struct IndexMarks {
    /// Item ids marked read locally: omitted from the list, the count and the page count.
    pub read: HashSet<String>,
    /// The item whose open waits on a fetch: its row is drawn busy.
    pub pending: Option<String>,
    /// Item id to percent read: the row's meta line ends with `NN%`.
    pub progress: HashMap<String, u8>,
}

/// The entries [`reading_index`] lists, in order: the queue's (or every) entry minus `read`.
fn index_entries<'a>(
    feed: &'a Feed<ReadingIndex>,
    queue: Option<QueueId>,
    read: &HashSet<String>,
) -> Vec<&'a ReadingEntry> {
    let all: Vec<&ReadingEntry> = match (feed.value(), queue) {
        (None, _) | (Some(_), Some(QueueId::Bookshelf)) => Vec::new(),
        (Some(i), None) => i.items.iter().collect(),
        (Some(i), Some(q)) => queue_entries(i, q),
    };
    all.into_iter().filter(|e| !read.contains(&e.id)).collect()
}

/// The [`reading_index`] page that lists `id`, from layout alone (no frame is drawn): the same
/// filter and the same row heights, so it matches the rendered paging. `None` when `id` is not
/// listed (marked read, or refreshed away). Only the titles up to `id` are wrapped.
pub fn reading_index_page_of(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    queue: Option<QueueId>,
    orientation: Orientation,
    read: &HashSet<String>,
    id: &str,
) -> Option<usize> {
    let entries = index_entries(feed, queue, read);
    let k = entries.iter().position(|e| e.id == id)?;
    let g = Geo::new(orientation);
    let heights: Vec<i32> = entries[..=k]
        .iter()
        .map(|e| title_row_h(g, &wrap_title(fonts, &e.title)))
        .collect();
    // A page's start depends only on the rows before it, so the prefix pages exactly as the whole.
    Some(g.pages(&heights).len() - 1)
}

/// `page` clamped to the [`reading_index`] page count, from layout alone. Titles are wrapped only
/// until page `page` is known to exist.
pub fn reading_index_clamp_page(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    queue: Option<QueueId>,
    orientation: Orientation,
    read: &HashSet<String>,
    page: usize,
) -> usize {
    let g = Geo::new(orientation);
    let mut heights = Vec::new();
    for e in index_entries(feed, queue, read) {
        heights.push(title_row_h(g, &wrap_title(fonts, &e.title)));
        if g.pages(&heights).len() > page {
            return page;
        }
    }
    g.pages(&heights).len() - 1
}

/// The reading index: one paginated list of items (title, publication, minutes).
/// `queue` `None` lists every entry under "Reading queue"; `Some(q)` lists that queue's entries
/// ([`queue_entries`]) under "<Queue> · N" (the Bookshelf has no index entries, so it renders an
/// empty list). Items whose id is in `marks.read` (locally marked read) are omitted from the list, the
/// count and the page count.
/// The row of `marks.pending` (an open waiting on a fetch) is drawn busy: filled black with inverted text
/// and a `loading…` marker on its meta line. A row whose id is in `marks.progress` (item id → percent)
/// ends its meta line with `NN%`. `light` is the selected light segment of the top strip.
pub fn reading_index(
    fonts: &Fonts,
    feed: &Feed<ReadingIndex>,
    queue: Option<QueueId>,
    page: usize,
    orientation: Orientation,
    marks: &IndexMarks,
    light: u8,
) -> Frame {
    let rows: Vec<IdxRow> = index_entries(feed, queue, &marks.read)
        .into_iter()
        .map(|e| {
            let mut meta = index_meta(e.publication.as_deref(), e.minutes, e.date.as_deref());
            if let Some(p) = marks.progress.get(&e.id) {
                if !meta.is_empty() {
                    meta.push_str(" · ");
                }
                meta.push_str(&format!("{p}%"));
            }
            IdxRow {
                title: e.title.clone(),
                meta,
                target: Target::ReadingRow(e.id.clone()),
                busy: marks.pending.as_deref() == Some(e.id.as_str()),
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
        Feed::Missing(_) => Blank::Unavailable(feed.reason()),
        _ => Blank::Left("queue empty"),
    };
    let head = ListHead::Strip { light, list: false };
    index_frame(fonts, orientation, &header, &rows, page, head, blank)
}

/// The [`bookshelf_index`] page that lists the book with converted-book id `id`, from layout
/// alone (no frame is drawn): the same row heights as the rendered paging, so it agrees with it.
/// `None` when no row carries `id`. Only the titles up to the row are wrapped.
pub fn bookshelf_index_page_of(
    fonts: &Fonts,
    books: &[BookEntry],
    orientation: Orientation,
    id: &str,
) -> Option<usize> {
    let k = books.iter().position(|b| b.book.as_deref() == Some(id))?;
    let g = Geo::new(orientation);
    let heights: Vec<i32> = books[..=k]
        .iter()
        .map(|b| title_row_h(g, &wrap_title(fonts, &b.title)))
        .collect();
    Some(g.pages(&heights).len() - 1)
}

/// The Bookshelf list: one paginated list of books (title, "author · NN%"), each row a
/// `Target::OpenBook(id)` when the entry has a converted-book id, else `Target::Book(path)`. An empty list draws `note` (default "No books found") centred. `light` is the selected light segment of the top strip.
pub fn bookshelf_index(
    fonts: &Fonts,
    books: &[BookEntry],
    page: usize,
    orientation: Orientation,
    note: Option<&str>,
    light: u8,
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
        ListHead::Strip { light, list: true },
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

/// A book's table of contents: a paged list of `toc` entries, each row `Target::TocEntry(n)` (its
/// index in `toc`), indented by `level`, with Back. An empty list says `No contents`.
pub fn toc_index(fonts: &Fonts, toc: &[TocEntry], page: usize, orientation: Orientation) -> Frame {
    const TOC_ROW_H: i32 = 76;
    let heights = vec![TOC_ROW_H; toc.len()];
    let header = format!("Contents · {}", toc.len());
    paged_list(
        fonts,
        orientation,
        &header,
        &heights,
        page,
        ListHead::Back,
        Blank::Centre("No contents"),
        |c, g, k, y| {
            let e = &toc[k];
            let indent = 36 * e.level.min(4) as i32;
            c.s.fill_rect(Rect::new(g.tx, y, MEASURE as u32, 2), 0xB0);
            let w = if e.level == 0 {
                Weight::Bold
            } else {
                Weight::Medium
            };
            let t = fonts.ellipsize(w, &e.title, 30.0, MEASURE - indent);
            fonts.draw(&mut c.s, w, &t, 30.0, g.tx + indent, y + 48, 0);
            Target::TocEntry(k as u32)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
