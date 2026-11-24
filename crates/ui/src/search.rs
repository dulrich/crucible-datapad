//! The search view: the shared top strip (`home` and the title), a query line with a cursor and a
//! pager, a paged results list drawn with the list rows, and the on-screen keyboard (a-z, 0-9,
//! space, backspace, clear). Pure: the device filters its rows with [`search_match`], builds
//! [`SearchRow`]s and draws [`search_view`]; a keystroke redraws only [`search_rects`].

use crate::canvas::Canvas;
use crate::controls::{outline_button, top_strip, StripLeft};
use crate::reader::{draw_row, row_height, wrap_title, MEASURE, TITLE_W};
use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation, QueueId, Target};
use screen::Rect;

/// Side margin of the query line and the keyboard (the frame keeps 32 px of each side blank).
const SIDE: i32 = 36;
/// Query line: top, height.
const QUERY_Y: i32 = 124;
const QUERY_H: i32 = 80;
/// Gap between keys.
const KEY_GAP: i32 = 8;
/// Pager button width, and the label width between the two buttons.
const PAGER_BTN_W: i32 = 100;
const PAGER_LABEL_W: i32 = 110;
/// Results area top (under the query line) and its gap above the keyboard.
const RESULTS_Y: i32 = QUERY_Y + QUERY_H + 12;
const KB_GAP: i32 = 14;
/// Space under the keyboard (the bezel hides part of it).
const KB_FOOT: i32 = 36;
/// Key rows: the digits and the letters, in keyboard order.
const KEY_ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// One case-insensitive term match over the row's fields: the query is split on spaces and every
/// term must be a substring of at least one field (title, publication, author). An empty or
/// all-space query matches nothing.
pub fn search_match(query: &str, fields: &[&str]) -> bool {
    let haystack: Vec<String> = fields.iter().map(|f| f.to_lowercase()).collect();
    let mut terms = query.split(' ').filter(|t| !t.is_empty()).peekable();
    terms.peek().is_some()
        && terms.all(|t| {
            let t = t.to_lowercase();
            haystack.iter().any(|f| f.contains(&t))
        })
}

/// What a search result opens, and where it was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchHit {
    /// A reading-queue item: its id, and the queue the row is shown under.
    Reading { id: String, queue: QueueId },
    /// A converted book: the exporter book id (`Target::OpenBook`).
    OpenBook(String),
    /// A book for the stock reader: its absolute path (`Target::Book`).
    Book(String),
}

/// One search result the device fills: enough to draw the row and to name the target a tap on it
/// returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRow {
    pub title: String,
    /// The publication (a queue item) or the author (a book), if any: the row's second line starts
    /// with it, then the source.
    pub byline: Option<String>,
    pub hit: SearchHit,
    /// Drawn as read (lighter greys): a queue item marked read on the device.
    pub read: bool,
}

impl SearchRow {
    /// The target a tap on this row returns: `ReadingRow(id)`, `OpenBook(id)` or `Book(path)`.
    pub fn target(&self) -> Target {
        match &self.hit {
            SearchHit::Reading { id, .. } => Target::ReadingRow(id.clone()),
            SearchHit::OpenBook(id) => Target::OpenBook(id.clone()),
            SearchHit::Book(path) => Target::Book(path.clone()),
        }
    }

    /// The queue a reading row is shown under (`None` for a book).
    pub fn queue(&self) -> Option<QueueId> {
        match &self.hit {
            SearchHit::Reading { queue, .. } => Some(*queue),
            _ => None,
        }
    }

    /// The source named on the row's second line: the queue's name, or `Book`.
    pub fn source(&self) -> &'static str {
        match &self.hit {
            SearchHit::Reading { queue, .. } => queue.label(),
            _ => "Book",
        }
    }

    /// The second line: `byline · source`.
    fn meta(&self) -> String {
        match &self.byline {
            Some(b) if !b.is_empty() => format!("{b} · {}", self.source()),
            _ => self.source().to_string(),
        }
    }
}

/// The queue the tapped reading row is shown under: the first row of `rows` whose target is
/// `target` (a reading id appears at most once in a result list), `None` for any other target or
/// a book row.
pub fn search_row_queue(rows: &[SearchRow], target: &Target) -> Option<QueueId> {
    rows.iter().find(|r| &r.target() == target)?.queue()
}

/// Layout numbers of one orientation.
struct Geo {
    w: i32,
    key_w: i32,
    key_h: i32,
    /// Left edge of the key grid.
    kx: i32,
    /// Keyboard top.
    kb_top: i32,
    /// Left edge of the results' text column.
    tx: i32,
}

impl Geo {
    fn new(o: Orientation) -> Geo {
        let (w, h) = size(o);
        let (w, h) = (w as i32, h as i32);
        let key_w = (w - 2 * SIDE - 9 * KEY_GAP) / 10;
        let key_h = match o {
            Orientation::Portrait => 88,
            Orientation::Landscape => 80,
        };
        let total = 10 * key_w + 9 * KEY_GAP;
        let kb_h = 5 * key_h + 4 * KEY_GAP;
        Geo {
            w,
            key_w,
            key_h,
            kx: (w - total) / 2,
            kb_top: h - KB_FOOT - kb_h,
            tx: ((w - MEASURE) / 2).max(SIDE),
        }
    }

    /// Bottom of the results area.
    fn results_bottom(&self) -> i32 {
        self.kb_top - KB_GAP
    }

    /// Left edge of key column `col` (a column is one key plus its gap, fractional for the offset
    /// rows: `col2` is in half columns).
    fn col_x(&self, col2: i32) -> i32 {
        self.kx + col2 * (self.key_w + KEY_GAP) / 2
    }

    /// Width of `n` key columns including the gaps between them.
    fn span(&self, n: i32) -> i32 {
        n * self.key_w + (n - 1) * KEY_GAP
    }

    fn pager_w(&self) -> i32 {
        2 * PAGER_BTN_W + PAGER_LABEL_W
    }

    /// The query field: the query row less the pager at its right.
    fn field(&self) -> Rect {
        let w = self.w - 2 * SIDE - self.pager_w() - 12;
        Rect::new(SIDE, QUERY_Y, w as u32, QUERY_H as u32)
    }
}

/// The rects of a search frame in `orientation` that change on a keystroke: `[query row (the field
/// and the pager), results area]`. A partial update of exactly these shows a typed or deleted
/// character; the results text is antialiased gray.
pub fn search_rects(orientation: Orientation) -> [Rect; 2] {
    let g = Geo::new(orientation);
    [
        Rect::new(
            SIDE - 4,
            QUERY_Y - 4,
            (g.w - 2 * SIDE + 8) as u32,
            (QUERY_H + 8) as u32,
        ),
        Rect::new(
            SIDE - 4,
            RESULTS_Y,
            (g.w - 2 * SIDE + 8) as u32,
            (g.results_bottom() - RESULTS_Y) as u32,
        ),
    ]
}

/// The keys of an orientation with their rects and targets, in drawing order: the digit and
/// letter rows, then `Clear`, the space bar and backspace.
fn keys(g: &Geo) -> Vec<(Rect, Target, String)> {
    let mut out = Vec::new();
    let mut y = g.kb_top;
    for (i, row) in KEY_ROWS.iter().enumerate() {
        // Rows 3 and 4 are indented by half and one and a half keys.
        let col2 = [0, 0, 1, 3][i];
        for (j, ch) in row.chars().enumerate() {
            let x = g.col_x(col2) + j as i32 * (g.key_w + KEY_GAP);
            out.push((
                Rect::new(x, y, g.key_w as u32, g.key_h as u32),
                Target::Key(ch),
                ch.to_string(),
            ));
        }
        y += g.key_h + KEY_GAP;
    }
    let cell = |c0: i32, n: i32| Rect::new(g.col_x(2 * c0), y, g.span(n) as u32, g.key_h as u32);
    out.push((cell(0, 2), Target::KeyClear, "clear".to_string()));
    out.push((cell(2, 6), Target::Key(' '), "space".to_string()));
    out.push((cell(8, 2), Target::KeyBackspace, "del".to_string()));
    out
}

/// Row start index of each page for rows of the given heights in `avail` px (at least one page).
fn pages_of(heights: &[i32], avail: i32) -> Vec<usize> {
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

/// The tail of `q` that fits `max_w` at 40 px bold (a long query scrolls under the cursor).
fn visible_query(fonts: &Fonts, q: &str, max_w: i32) -> String {
    let mut s = q;
    while fonts.measure(Weight::Bold, s, 40.0) > max_w {
        match s.char_indices().nth(1) {
            Some((i, _)) => s = &s[i..],
            None => return String::new(),
        }
    }
    s.to_string()
}

/// The search view in `orientation`: the strip (`home`, "Search", the match count; `light` is the
/// selected light segment), the query line with a cursor and a pager, the page `page` of `rows`,
/// and the keyboard. An empty (or all-space) query draws a hint and no rows, whatever `rows` holds;
/// a query with no rows says `no matches`. Targets: the strip's, every key (`Key(char)` for a-z,
/// 0-9 and space; `KeyBackspace`, `KeyClear`), `PrevPage` / `NextPage` where a page exists, and
/// one row target per shown result (`SearchRow::target`). `Frame::pages` is the page count and
/// `Frame::dynamic` is [`search_rects`].
pub fn search_view(
    fonts: &Fonts,
    query: &str,
    rows: &[SearchRow],
    page: usize,
    orientation: Orientation,
    light: u8,
) -> Frame {
    let g = Geo::new(orientation);
    let mut c = Canvas::new(fonts, orientation);
    let rows: &[SearchRow] = if query.trim().is_empty() { &[] } else { rows };

    // The strip and its title.
    let d = top_strip(&mut c.s, g.w, light, StripLeft::Home);
    let tw = d.text_end - d.text_x;
    c.fit(Weight::Bold, "Search", 28.0, d.text_x, 42, tw, 0);
    if !rows.is_empty() {
        let n = rows.len();
        let t = format!("{n} {}", if n == 1 { "match" } else { "matches" });
        c.fit(Weight::Regular, &t, 24.0, d.text_x, 76, tw, 0x50);
    }
    let mut targets = d.targets;

    // Results, paged. Landscape rows are one title line (cut with an ellipsis), so three always
    // fit above the keyboard; portrait rows are one or two lines. Only the shown page is wrapped:
    // the paging takes each row's line count from one width measure (wrapping every match on each
    // key cost over a second on the device).
    let one_line = orientation == Orientation::Landscape;
    let pair = [String::new(), String::new()];
    let heights: Vec<i32> = rows
        .iter()
        .map(|r| {
            let two = !one_line && fonts.measure(Weight::Bold, &r.title, 34.0) > TITLE_W;
            row_height(orientation, &pair[..1 + usize::from(two)])
        })
        .collect();
    let starts = pages_of(&heights, g.results_bottom() - RESULTS_Y);
    let count = starts.len();
    let page = page.min(count - 1);
    let end = starts.get(page + 1).copied().unwrap_or(rows.len());
    let mut y = RESULTS_Y;
    let mut row_targets = Vec::new();
    for k in starts[page]..end {
        let r = &rows[k];
        let lines = if one_line {
            vec![fonts.ellipsize(Weight::Bold, &r.title, 34.0, TITLE_W)]
        } else {
            wrap_title(fonts, &r.title)
        };
        draw_row(
            &mut c,
            g.tx,
            y,
            heights[k],
            &lines,
            &r.meta(),
            false,
            r.read,
        );
        row_targets.push((
            Rect::new(g.tx, y, MEASURE as u32, heights[k] as u32),
            r.target(),
        ));
        y += heights[k];
    }
    if rows.is_empty() {
        let (t, ink) = if query.trim().is_empty() {
            ("Type to search titles", 0x70)
        } else {
            ("no matches", 0x50)
        };
        let w = fonts.measure(Weight::Medium, t, 36.0);
        fonts.draw(
            &mut c.s,
            Weight::Medium,
            t,
            36.0,
            (g.w - w) / 2,
            RESULTS_Y + 70,
            ink,
        );
    }

    // The query line: the field, the cursor, the pager.
    let field = g.field();
    c.frame(field.x, field.y, field.w as i32, field.h as i32, 3, 0);
    let inner = field.w as i32 - 40;
    let shown = visible_query(fonts, query, inner);
    let qx = field.x + 20;
    let adv = c.text(Weight::Bold, &shown, 40.0, qx, field.y + 54, 0);
    c.fill(qx + adv + 3, field.y + 18, 3, 44, 0);
    let px = field.x + field.w as i32 + 12;
    let btn = |x: i32| Rect::new(x, QUERY_Y, PAGER_BTN_W as u32, QUERY_H as u32);
    let (prev, next) = (btn(px), btn(px + PAGER_BTN_W + PAGER_LABEL_W));
    targets.extend(outline_button(
        &mut c.s,
        fonts,
        prev,
        "‹",
        56.0,
        (page > 0).then_some(Target::PrevPage),
    ));
    targets.extend(outline_button(
        &mut c.s,
        fonts,
        next,
        "›",
        56.0,
        (page + 1 < count).then_some(Target::NextPage),
    ));
    if count > 1 {
        let label = format!("{} / {}", page + 1, count);
        let mid2 = 2 * (px + PAGER_BTN_W) + PAGER_LABEL_W;
        c.center2(Weight::Medium, &label, 28.0, mid2, QUERY_Y + 50, 0x20);
    }

    // The keyboard.
    for (r, t, label) in keys(&g) {
        let px = if label.len() == 1 { 40.0 } else { 30.0 };
        targets.extend(outline_button(&mut c.s, fonts, r, &label, px, Some(t)));
    }

    targets.extend(row_targets);
    c.targets = targets;
    c.finish(search_rects(orientation).to_vec(), count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_is_case_insensitive_and_needs_every_term() {
        let f = ["The Dispossessed", "Orbit", "Ursula K. Le Guin"];
        assert!(search_match("dispo", &f));
        assert!(search_match("DISPO", &f));
        assert!(search_match("le guin dispossessed", &f));
        assert!(search_match("orbit ursula", &f));
        assert!(!search_match("dispo missing", &f));
        assert!(!search_match("zzz", &f));
        // a term matches any field, and extra spaces are ignored
        assert!(search_match("  le   orbit ", &f));
        // case folding beyond ASCII
        assert!(search_match("éclair", &["Un Éclair"]));
    }

    #[test]
    fn empty_or_blank_query_matches_nothing() {
        let f = ["Anything", "at all"];
        assert!(!search_match("", &f));
        assert!(!search_match("   ", &f));
        assert!(!search_match("a", &[]));
        assert!(!search_match("", &[]));
    }

    #[test]
    fn keys_cover_the_set_at_touch_size_inside_the_margins() {
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let g = Geo::new(o);
            let ks = keys(&g);
            let chars: String = ks
                .iter()
                .filter_map(|(_, t, _)| match t {
                    Target::Key(c) => Some(*c),
                    _ => None,
                })
                .collect();
            let mut want: Vec<char> = ('a'..='z').chain('0'..='9').chain([' ']).collect();
            let mut got: Vec<char> = chars.chars().collect();
            want.sort_unstable();
            got.sort_unstable();
            assert_eq!(got, want);
            assert!(ks.iter().any(|(_, t, _)| *t == Target::KeyBackspace));
            assert!(ks.iter().any(|(_, t, _)| *t == Target::KeyClear));
            let (w, h) = size(o);
            for (r, _, label) in &ks {
                assert!(r.w >= 80 && r.h >= 80, "{label}: {r:?}");
                assert!(r.x >= 32 && r.x + r.w as i32 <= w as i32 - 32, "{label}");
                assert!(r.y + r.h as i32 <= h as i32, "{label}");
            }
            for (i, (a, _, la)) in ks.iter().enumerate() {
                for (b, _, lb) in &ks[i + 1..] {
                    let apart = a.x + a.w as i32 <= b.x
                        || b.x + b.w as i32 <= a.x
                        || a.y + a.h as i32 <= b.y
                        || b.y + b.h as i32 <= a.y;
                    assert!(apart, "keys {la} and {lb} overlap");
                }
            }
        }
    }

    #[test]
    fn row_queue_reads_back_for_the_tapped_row() {
        let rows = vec![
            SearchRow {
                title: "A".into(),
                byline: None,
                hit: SearchHit::Reading {
                    id: "i1".into(),
                    queue: QueueId::Works,
                },
                read: false,
            },
            SearchRow {
                title: "B".into(),
                byline: Some("Author".into()),
                hit: SearchHit::OpenBook("b1".into()),
                read: false,
            },
        ];
        assert_eq!(
            search_row_queue(&rows, &Target::ReadingRow("i1".into())),
            Some(QueueId::Works)
        );
        assert_eq!(
            search_row_queue(&rows, &Target::OpenBook("b1".into())),
            None
        );
        assert_eq!(
            search_row_queue(&rows, &Target::ReadingRow("x".into())),
            None
        );
        assert_eq!(rows[0].meta(), "Works");
        assert_eq!(rows[1].meta(), "Author · Book");
    }
}
