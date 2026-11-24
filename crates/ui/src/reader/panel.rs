//! The immersive reader page's chrome: the slim info line under a hidden page and the shown
//! controls panel (the WP-2a top strip plus the bottom panel), drawn over the same page text.

use super::*;
use crate::strip::{top_strip, Strip, StripLeft, TOP_STRIP_H};

/// Height of a panel button row.
const PANEL_BTN: i32 = 80;
/// Gap under the button row and between the buttons.
const PANEL_EDGE: i32 = 16;
const PANEL_GAP: i32 = 16;
/// Most title lines the panel shows.
const TITLE_LINES: usize = 3;
const TITLE_PX: f32 = 30.0;
const TITLE_PITCH: i32 = 38;
const INFO_PX: f32 = 26.0;
const INFO_PITCH: i32 = 34;

/// What the shown reader controls draw. `None` for a page frame is the hidden page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReaderControls<'a> {
    /// The selected light segment 0..=2 (the strip's cluster).
    pub light: u8,
    /// The full title (wrapped to three lines, then an ellipsis): a note's title, a book's title
    /// or section title, as the caller chooses.
    pub title: &'a str,
    /// A note's queue name ("Today"), first in the position line; absent leaves it out.
    pub queue: Option<&'a str>,
    /// A note's publication (source line); a book frame ignores it.
    pub publication: Option<&'a str>,
    /// A note's index date as text (source line, after the publication); a book frame ignores it.
    pub date: Option<&'a str>,
    /// A book's author (its whole source line); a note frame ignores it.
    pub author: Option<&'a str>,
}

/// Which reader page a frame is.
#[derive(Clone, Copy)]
pub(super) enum PageKind {
    /// A note, with its read mark.
    Note {
        marked: bool,
    },
    Book,
}

fn known(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

/// The panel's source line: a note's publication and index date, a book's author, each only when
/// known, joined by ` · `; `None` when no field is known (the line is omitted).
pub(super) fn source_line(kind: PageKind, c: &ReaderControls) -> Option<String> {
    let parts: Vec<&str> = match kind {
        PageKind::Note { .. } => [known(c.publication), known(c.date)]
            .into_iter()
            .flatten()
            .collect(),
        PageKind::Book => known(c.author).into_iter().collect(),
    };
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// The panel's position line: a note `Today · item 3 of 7 · page 4 / 12 · 27%`, a book
/// `section 3 of 12 · page 4 / 12 · 27%`; an unknown part is left out.
pub(super) fn position_line(
    kind: PageKind,
    c: &ReaderControls,
    nav: &BarNav,
    page: usize,
    count: usize,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    match kind {
        PageKind::Note { .. } => {
            parts.extend(known(c.queue).map(str::to_string));
            parts.extend(nav.position.map(|(n, t)| format!("item {n} of {t}")));
        }
        PageKind::Book => parts.extend(nav.position.map(|(n, t)| format!("section {n} of {t}"))),
    }
    parts.push(format!("page {} / {}", page + 1, count));
    parts.extend(nav.progress.map(|p| format!("{p}%")));
    parts.join(" \u{b7} ")
}

/// The hidden page's info line: a rule, the (ellipsized) title at the left, `page n / N` and the
/// percent at the right. Returns its band (the show-controls target).
pub(super) fn draw_info(
    c: &mut Canvas,
    g: Geo,
    title: &str,
    page: usize,
    count: usize,
    progress: Option<u8>,
) -> Rect {
    let y = g.h - INFO_H;
    c.fill(M, y, g.w - 2 * M, 2, 0xB0);
    let base = y + INFO_H / 2 + 9;
    let mut right = format!("page {} / {}", page + 1, count);
    if let Some(p) = progress {
        right.push_str(&format!(" \u{b7} {p}%"));
    }
    let rw = c.f.measure(Weight::Medium, &right, 24.0);
    let left =
        c.f.ellipsize(Weight::Medium, title, 24.0, g.w - 2 * M - rw - 30);
    c.text(Weight::Medium, &left, 24.0, M, base, 0x60);
    c.right(Weight::Medium, &right, 24.0, g.w - M, base, 0x60);
    Rect::new(0, y, g.w as u32, INFO_H as u32)
}

/// The shown controls over an already drawn page: the bottom panel (title, source line, position
/// line, progress bar, three buttons) then the strip. Returns the control targets in hit order
/// (strip, then buttons); the caller appends the hide-controls target.
pub(super) fn draw_shown(
    c: &mut Canvas,
    g: Geo,
    kind: PageKind,
    ctl: &ReaderControls,
    nav: &BarNav,
    page: usize,
    count: usize,
) -> Vec<(Rect, Target)> {
    let (x0, iw) = (g.tx, MEASURE);
    let row_y = g.h - PANEL_EDGE - PANEL_BTN;
    let bar_y = row_y - 14 - 10;
    let pos_top = bar_y - 8 - INFO_PITCH;
    let src = source_line(kind, ctl);
    let src_top = pos_top - INFO_PITCH;
    let mut tl = c.f.wrap(Weight::Bold, ctl.title, TITLE_PX, iw);
    if tl.len() > TITLE_LINES {
        let rest = tl[TITLE_LINES - 1..].join(" ");
        tl.truncate(TITLE_LINES);
        tl[TITLE_LINES - 1] = c.f.ellipsize(Weight::Bold, &rest, TITLE_PX, iw);
    }
    let above = if src.is_some() { src_top } else { pos_top };
    let title_top = above - 8 - TITLE_PITCH * tl.len() as i32;
    let top = title_top - 14;
    c.fill(0, top, g.w, g.h - top, 255);
    c.fill(M, top, g.w - 2 * M, 4, 0);
    for (i, l) in tl.iter().enumerate() {
        c.text(
            Weight::Bold,
            l,
            TITLE_PX,
            x0,
            title_top + i as i32 * TITLE_PITCH + 28,
            0,
        );
    }
    if let Some(src) = src {
        let t = c.f.ellipsize(Weight::Regular, &src, INFO_PX, iw);
        c.text(Weight::Regular, &t, INFO_PX, x0, src_top + 26, 40);
    }
    let pos = position_line(kind, ctl, nav, page, count);
    let t = c.f.ellipsize(Weight::Medium, &pos, INFO_PX, iw);
    c.text(Weight::Medium, &t, INFO_PX, x0, pos_top + 26, 40);
    let bar = Rect::new(x0, bar_y, iw as u32, 10);
    c.s.fill_rect(bar, 255);
    frame_rect(&mut c.s, bar, 2, 0x80);
    let pct = i32::from(nav.progress.unwrap_or(0).min(100));
    c.fill(x0 + 2, bar_y + 2, (iw - 4) * pct / 100, 6, 0);

    let bw = (iw - 2 * PANEL_GAP) / 3;
    let btn = |i: i32| {
        Rect::new(
            x0 + i * (bw + PANEL_GAP),
            row_y,
            bw as u32,
            PANEL_BTN as u32,
        )
    };
    let (prev_l, next_l) = match kind {
        PageKind::Note { .. } => ("\u{2039} Prev item", "Next item \u{203a}"),
        PageKind::Book => ("\u{2039} Section", "Section \u{203a}"),
    };
    let strip = Strip {
        left: StripLeft::HomeList,
        slots: &[],
    };
    let mut t = top_strip(&mut c.s, c.f, g.o, ctl.light, strip).targets;
    t.extend(outline_button(
        &mut c.s,
        c.f,
        btn(0),
        prev_l,
        26.0,
        nav.prev.then_some(Target::PrevItem),
    ));
    match kind {
        PageKind::Note { marked } => t.extend(draw_mark(c.f, &mut c.s, btn(1), marked)),
        PageKind::Book => t.extend(outline_button(
            &mut c.s,
            c.f,
            btn(1),
            "Contents",
            26.0,
            Some(Target::Toc),
        )),
    }
    t.extend(outline_button(
        &mut c.s,
        c.f,
        btn(2),
        next_l,
        26.0,
        nav.next.then_some(Target::NextItem),
    ));
    t
}

/// The hidden page's show-controls bands: the top margin (strip height) and the info line.
pub(super) fn bands(g: Geo) -> [(Rect, Target); 2] {
    [
        (
            Rect::new(0, 0, g.w as u32, TOP_STRIP_H as u32),
            Target::ShowControls,
        ),
        (
            Rect::new(0, g.h - INFO_H, g.w as u32, INFO_H as u32),
            Target::ShowControls,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctl<'a>(p: Option<&'a str>, d: Option<&'a str>, a: Option<&'a str>) -> ReaderControls<'a> {
        ReaderControls {
            publication: p,
            date: d,
            author: a,
            ..ReaderControls::default()
        }
    }

    #[test]
    fn note_source_line_has_each_known_field_only() {
        let note = PageKind::Note { marked: false };
        let both = ctl(Some("Synthetic Weekly"), Some("Nov 18"), Some("ignored"));
        assert_eq!(
            source_line(note, &both).as_deref(),
            Some("Synthetic Weekly \u{b7} Nov 18")
        );
        assert_eq!(
            source_line(note, &ctl(Some("Synthetic Weekly"), None, None)).as_deref(),
            Some("Synthetic Weekly")
        );
        assert_eq!(
            source_line(note, &ctl(None, Some("Nov 18"), None)).as_deref(),
            Some("Nov 18")
        );
        // Absent or blank: the line is omitted, nothing is invented.
        assert_eq!(source_line(note, &ctl(None, None, Some("A"))), None);
        assert_eq!(source_line(note, &ctl(Some("  "), Some(""), None)), None);
    }

    #[test]
    fn book_source_line_is_the_author_and_never_a_date() {
        let c = ctl(Some("Pub"), Some("Nov 18"), Some("George Orwell"));
        assert_eq!(
            source_line(PageKind::Book, &c).as_deref(),
            Some("George Orwell")
        );
        assert_eq!(
            source_line(PageKind::Book, &ctl(Some("Pub"), Some("Nov 18"), None)),
            None
        );
    }

    #[test]
    fn position_line_leaves_out_what_is_unknown() {
        let nav = BarNav {
            position: Some((3, 7)),
            progress: Some(27),
            ..BarNav::default()
        };
        let c = ReaderControls {
            queue: Some("Today"),
            ..ReaderControls::default()
        };
        let note = PageKind::Note { marked: false };
        assert_eq!(
            position_line(note, &c, &nav, 3, 12),
            "Today \u{b7} item 3 of 7 \u{b7} page 4 / 12 \u{b7} 27%"
        );
        assert_eq!(
            position_line(PageKind::Book, &c, &nav, 3, 12),
            "section 3 of 7 \u{b7} page 4 / 12 \u{b7} 27%"
        );
        assert_eq!(
            position_line(note, &ReaderControls::default(), &BarNav::default(), 0, 1),
            "page 1 / 1"
        );
    }
}
