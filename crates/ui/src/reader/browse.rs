//! The Shelf (the Bookshelf's first page) and the online book list: rows, the order control, the
//! letter page and the notices.

use super::lists::{draw_row, index_frame, row_height, wrap_title, Blank, IdxRow, ListHead};
use super::lists::{RowInk, RowSpec};
use super::*;
use crate::controls::{outline_button, seg_control, Segment};
use crate::strip::{strip_heading, top_strip, Slot, Strip, StripLeft};
use crate::{QueueId, TOP_STRIP_H};
use feeds::models::{BookCollection, BookSort, Collection};

/// Side margin of the control row, the letter page and the notice target.
const SIDE: i32 = 36;
/// The control row under the strip: top, height.
const CTL_Y: i32 = TOP_STRIP_H + 10;
const CTL_H: i32 = 76;
/// Top of the rows.
const ROWS_TOP: i32 = CTL_Y + CTL_H + 12;
/// The orders, in segment order.
const SORTS: [(BookSort, &str); 2] = [(BookSort::Author, "Author"), (BookSort::Title, "Title")];
/// Letter page: button height and gap.
const LETTER_H: i32 = 100;
const LETTER_GAP: i32 = 12;

/// The shown name of a collection (an unknown one as it is).
pub fn collection_label(c: &Collection) -> &str {
    match c {
        Collection::StandardEbooks => "Standard Ebooks",
        Collection::Kindle => "Kindle",
        Collection::Classics => "Classics",
        Collection::Series => "Series",
        Collection::Biblioteca => "Biblioteca",
        Collection::Unsorted => "Unsorted",
        Collection::Other(name) => name,
    }
}

/// `n` with thousands separators.
fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The Bookshelf's first page: `On this Kindle` (`local` rows), `All books`, then `collections` in
/// order, each with its count. Targets: `LocalBooks`, `Collection(None | Some(name))`, and the
/// shared list strip and pager.
pub fn shelf_index(
    fonts: &Fonts,
    local: usize,
    collections: &[BookCollection],
    page: usize,
    orientation: Orientation,
    light: u8,
) -> Frame {
    let count = |n: u64| format!("{} {}", group(n), if n == 1 { "book" } else { "books" });
    let row = |title: &str, meta: String, target: Target| IdxRow {
        title: title.to_string(),
        meta,
        target,
        busy: false,
    };
    let mut rows = vec![
        row("On this Kindle", count(local as u64), Target::LocalBooks),
        row("All books", String::new(), Target::Collection(None)),
    ];
    rows.extend(collections.iter().map(|c| {
        row(
            collection_label(&c.name),
            count(u64::from(c.books)),
            Target::Collection(Some(c.name.clone())),
        )
    }));
    let head = ListHead::Strip { light, list: false };
    let header = QueueId::Bookshelf.label();
    index_frame(
        fonts,
        orientation,
        header,
        &rows,
        page,
        head,
        Blank::Centre(""),
    )
}

/// One row of an online list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowseRow {
    /// The exporter book id (`Target::OpenBook`).
    pub id: String,
    pub title: String,
    pub meta: String,
    /// Its open is waiting on a fetch.
    pub busy: bool,
}

/// What an online list shows under its control row.
#[derive(Clone, Copy, Debug)]
pub enum BrowseBody<'a> {
    /// At most [`browse_rows`] rows.
    Rows(&'a [BrowseRow]),
    /// One button per letter the list has.
    Letters(&'a [char]),
    /// One centred line; `retry` adds `Tap to try again` and the `Retry` target.
    Notice { text: &'a str, retry: bool },
}

/// The online list frame's content.
#[derive(Clone, Copy, Debug)]
pub struct BrowseInput<'a> {
    /// Collection name, `All books` or the quoted query.
    pub title: &'a str,
    pub sort: BookSort,
    /// The list has letters: the `A–Z` button is drawn.
    pub letters: bool,
    /// `(list offset of the top row, list total)`, when the total is known.
    pub range: Option<(u32, u32)>,
    pub body: BrowseBody<'a>,
    /// The selected light segment.
    pub light: u8,
}

/// Rows a page of an online list holds: rows are two title lines high, so it depends on the
/// orientation only.
pub fn browse_rows(orientation: Orientation) -> u32 {
    let g = Geo::new(orientation);
    ((g.h - BODY_FOOT - ROWS_TOP) / row_height(orientation, 2)) as u32
}

/// The online list in `orientation`: the strip (`home | list`, magnifier; the title and
/// `first–last of total`), the `Author | Title` control and the `A–Z` button, then the body. The
/// pager footer and page zones show when the total is known (never on the letter page). Targets:
/// the strip's, `Sort`, `Letters`, the rows' `OpenBook`, `Letter`, `Retry`, `PrevPage` /
/// `NextPage`.
pub fn browse(fonts: &Fonts, input: &BrowseInput, orientation: Orientation) -> Frame {
    let g = Geo::new(orientation);
    let mut c = Canvas::new(fonts, orientation);
    let n = browse_rows(orientation);
    let strip = Strip {
        left: StripLeft::HomeList,
        slots: &[Slot::Search],
    };
    let d = top_strip(&mut c.s, fonts, orientation, input.light, strip);
    let sub = match (input.body, input.range) {
        (BrowseBody::Rows(rows), Some((offset, total))) if !rows.is_empty() => Some(format!(
            "{}\u{2013}{} of {}",
            group(u64::from(offset) + 1),
            group(u64::from(offset) + rows.len() as u64),
            group(u64::from(total))
        )),
        _ => None,
    };
    strip_heading(&mut c, &d, input.title, sub.as_deref());
    let mut targets = d.targets;
    targets.extend(seg_control(
        &mut c.s,
        fonts,
        Rect::new(SIDE, CTL_Y, 400, CTL_H as u32),
        &SORTS.map(|(sort, label)| Segment::new(label, 30.0, Target::Sort(sort))),
        SORTS.iter().position(|(sort, _)| *sort == input.sort),
    ));
    if input.letters {
        targets.extend(outline_button(
            &mut c.s,
            fonts,
            Rect::new(g.w - SIDE - 180, CTL_Y, 180, CTL_H as u32),
            "A\u{2013}Z",
            30.0,
            Some(Target::Letters),
        ));
    }
    let mut zones = Vec::new();
    match input.body {
        BrowseBody::Rows(rows) => {
            let h = row_height(orientation, 2);
            let shown = rows.len().min(n as usize);
            let heights = vec![h; shown];
            // Landscape: only the text column opens a row; the margins page-turn.
            let span = match orientation {
                Orientation::Landscape => (g.tx, MEASURE),
                Orientation::Portrait => (0, g.w),
            };
            targets.extend(super::lists::draw_rows(
                &mut c,
                ROWS_TOP,
                &heights,
                0..shown,
                span,
                |c, k, y| {
                    let r = &rows[k];
                    let lines = wrap_title(c.f, &r.title);
                    let ink = if r.busy { RowInk::Busy } else { RowInk::Normal };
                    draw_row(
                        c,
                        RowSpec {
                            tx0: g.tx,
                            y,
                            h,
                            lines: &lines,
                            meta: &r.meta,
                            ink,
                        },
                    );
                    Target::OpenBook(r.id.clone())
                },
            ));
        }
        BrowseBody::Letters(letters) => {
            let cols: i32 = match orientation {
                Orientation::Portrait => 6,
                Orientation::Landscape => 9,
            };
            let w = (g.w - 2 * SIDE - (cols - 1) * LETTER_GAP) / cols;
            for (i, ch) in letters.iter().enumerate() {
                let (col, row) = (i as i32 % cols, i as i32 / cols);
                let r = Rect::new(
                    SIDE + col * (w + LETTER_GAP),
                    ROWS_TOP + row * (LETTER_H + LETTER_GAP),
                    w as u32,
                    LETTER_H as u32,
                );
                targets.extend(outline_button(
                    &mut c.s,
                    fonts,
                    r,
                    &ch.to_string(),
                    40.0,
                    Some(Target::Letter(*ch)),
                ));
            }
        }
        BrowseBody::Notice { text, retry } => {
            let y = ROWS_TOP + (g.h - ROWS_TOP) / 3;
            c.center_in(Weight::Medium, text, 36.0, 0, g.w, y, 0x50);
            if retry {
                c.center_in(
                    Weight::Regular,
                    "Tap to try again",
                    30.0,
                    0,
                    g.w,
                    y + 60,
                    0x70,
                );
                let h = g.h - BODY_FOOT - ROWS_TOP;
                let r = Rect::new(SIDE, ROWS_TOP, (g.w - 2 * SIDE) as u32, h as u32);
                targets.push((r, Target::Retry));
            }
        }
    }
    if let (false, Some((offset, total))) = (
        matches!(input.body, BrowseBody::Letters(_)),
        input.range.filter(|(_, total)| *total > 0),
    ) {
        // Offsets need not be page-aligned (a letter jump): count the pages from the top row.
        let page = offset.div_ceil(n) as usize;
        let count = page + (total.saturating_sub(offset).div_ceil(n) as usize).max(1);
        // Its zones start at the shared body top; this frame's start under the control row.
        let _ = pager_footer(&mut c, g, page, count);
        zones.extend(page_zones(g.w, ROWS_TOP, (g.h - ROWS_TOP) as u32));
    }
    targets.extend(zones);
    c.targets = targets;
    c.finish(Vec::new(), 1)
}
