use super::*;

/// Per-orientation page geometry.
#[derive(Clone, Copy)]
pub(super) struct Geo {
    pub(super) o: Orientation,
    pub(super) w: i32,
    pub(super) h: i32,
    /// Left edge of the text column (centred measure).
    pub(super) tx: i32,
    /// Top of the page body.
    pub(super) top: i32,
    /// The body bottom sits this far above the frame bottom.
    pub(super) foot: i32,
}

impl Geo {
    pub(super) fn new(o: Orientation) -> Geo {
        let (w, h) = size(o);
        let (w, h) = (w as i32, h as i32);
        Geo {
            o,
            w,
            h,
            tx: ((w - MEASURE) / 2).max(M),
            top: BODY_TOP,
            foot: BODY_FOOT,
        }
    }
    /// The immersive item and book page: the text body takes the space the header and bottom bar
    /// held (a slim info line, `INFO_H`, sits under it). Footnotes, lists and the TOC use
    /// [`Geo::new`].
    pub(super) fn immersive(o: Orientation) -> Geo {
        Geo {
            top: IMM_TOP,
            foot: IMM_FOOT,
            ..Geo::new(o)
        }
    }
    pub(super) fn row_h(self) -> i32 {
        match self.o {
            Orientation::Portrait => ROW_H,
            Orientation::Landscape => ROW_H_LANDSCAPE,
        }
    }
    pub(super) fn body_bottom(self) -> i32 {
        self.h - self.foot
    }
    /// The start index of each page of list rows of the given heights (at least one page).
    pub(super) fn pages(self, heights: &[i32]) -> Vec<usize> {
        pages_of(heights, self.body_bottom() - BODY_TOP)
    }
}

/// Pack rows of the given heights into pages of `avail` px: the start index of each page (at
/// least one page).
pub(crate) fn pages_of(heights: &[i32], avail: i32) -> Vec<usize> {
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

/// The mark-read button: framed `Mark read`, or filled with a procedural check and `Read` when marked.
pub(super) fn draw_mark(f: &Fonts, s: &mut Surface, r: Rect, marked: bool) -> Vec<(Rect, Target)> {
    let (fg, bg) = if marked { (255, 0) } else { (0, 255) };
    s.fill_rect(r, bg);
    frame_rect(s, r, 3, 0);
    let label = if marked { "Read" } else { "Mark read" };
    let tw = f.measure(Weight::Bold, label, 26.0);
    let icon_w = if marked { 36 } else { 0 };
    let x0 = r.x + (r.w as i32 - tw - icon_w) / 2;
    let cy = r.y + r.h as i32 / 2;
    if marked {
        crate::icons::thick_line(s, (x0, cy + 1), (x0 + 9, cy + 10), 5, fg);
        crate::icons::thick_line(s, (x0 + 9, cy + 10), (x0 + 26, cy - 10), 5, fg);
    }
    f.draw(s, Weight::Bold, label, 26.0, x0 + icon_w, cy + 9, fg);
    vec![(r, Target::MarkRead)]
}

/// Reader state the frames draw from, for an item or a book alike: which neighbours exist (items
/// in the queue, or sections of the book) and where the open one sits. The shown panel's buttons
/// emit `Target::PrevItem`/`NextItem` (and `Target::Toc` in a book, `Target::MarkRead` in a note),
/// a disabled end having no target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarNav {
    /// A previous item or section exists.
    pub prev: bool,
    /// A next item or section exists.
    pub next: bool,
    /// (1-based index, total): "item 3 of 98" (an item) or "section 3 of 12" (a book).
    pub position: Option<(usize, usize)>,
    /// Percent read, 0..=100, drawn in the info line and the panel; `None` draws nothing.
    pub progress: Option<u8>,
}

/// The Back button's rect (lists, the TOC, footnotes and Settings).
pub(crate) fn back_rect() -> Rect {
    Rect::new(M, 40, 200, 80)
}

/// Back button and the title beside it: the header of the TOC and footnote pages. Returns the
/// Back target.
pub(super) fn back_header(c: &mut Canvas, title: &str) -> (Rect, Target) {
    let back = back_rect();
    frame_rect(&mut c.s, back, 3, 0);
    c.text(Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    c.fit(Weight::Medium, title, 26.0, M + 230, 90, 600, 0x50);
    (back, Target::Back)
}

/// The two page-turn zones (left and right thirds) from `top` down, `h` tall, first match wins.
pub(super) fn page_zones(w: i32, top: i32, h: u32) -> [(Rect, Target); 2] {
    let third = (w / 3) as u32;
    [
        (Rect::new(0, top, third, h), Target::PrevPage),
        (Rect::new(w - third as i32, top, third, h), Target::NextPage),
    ]
}

/// The pager footer (`page` of `count` pages, the arrows) and the page zones under the header.
pub(super) fn pager_footer(
    c: &mut Canvas,
    g: Geo,
    page: usize,
    count: usize,
) -> [(Rect, Target); 2] {
    let label = format!("{} / {}", page + 1, count);
    c.center2(Weight::Medium, &label, 30.0, g.w, g.h - 38, 0x20);
    if page > 0 {
        c.text(Weight::Bold, "‹", 64.0, M, g.h - 32, 0x40);
    }
    if page + 1 < count {
        c.right(Weight::Bold, "›", 64.0, g.w - M, g.h - 32, 0x40);
    }
    page_zones(g.w, BODY_TOP, (g.h - BODY_TOP) as u32)
}
