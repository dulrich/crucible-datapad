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
}

/// Pack rows of the given heights into pages: the start index of each page (at least one page).
pub(super) fn row_pages(g: Geo, heights: &[i32]) -> Vec<usize> {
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

/// Thick line drawn as stepped squares (the check mark; the trimmed Inter lacks U+2713).
pub(super) fn thick_line(s: &mut Surface, a: (i32, i32), b: (i32, i32), t: i32, g: u8) {
    let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).max(1);
    for i in 0..=n {
        let x = a.0 + (b.0 - a.0) * i / n;
        let y = a.1 + (b.1 - a.1) * i / n;
        s.fill_rect(Rect::new(x - t / 2, y - t / 2, t as u32, t as u32), g);
    }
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
        thick_line(s, (x0, cy + 1), (x0 + 9, cy + 10), 5, fg);
        thick_line(s, (x0 + 9, cy + 10), (x0 + 26, cy - 10), 5, fg);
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

/// The header above a list or footnote page: the title.
pub(super) struct Head<'a> {
    pub(super) title: &'a str,
}

/// What the chrome drew: its controls (Back) and the two page-turn zones. A frame lists the
/// controls and the page zones after its own targets (rows, note spans), the zones last (first
/// match wins).
pub(super) struct Chrome {
    pub(super) controls: Vec<(Rect, Target)>,
    pub(super) zones: [(Rect, Target); 2],
}

impl Chrome {
    /// Append the controls then the zones to `c`'s targets.
    pub(super) fn push_into(self, c: &mut Canvas) {
        c.targets.extend(self.controls);
        c.targets.extend(self.zones);
    }
}

/// Back button, the header, the pager footer (`page` of `count` pages) and the page zones: the
/// chrome of lists, the TOC and footnote pages.
pub(super) fn chrome(c: &mut Canvas, g: Geo, page: usize, count: usize, head: Head) -> Chrome {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(&mut c.s, back, 3, 0);
    c.text(Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let t = c.f.ellipsize(Weight::Medium, head.title, 26.0, 600);
    c.text(Weight::Medium, &t, 26.0, M + 230, 90, 0x50);
    let label = format!("{} / {}", page + 1, count);
    c.center2(Weight::Medium, &label, 30.0, g.w, g.h - 38, 0x20);
    if page > 0 {
        c.text(Weight::Bold, "‹", 64.0, M, g.h - 32, 0x40);
    }
    if page + 1 < count {
        c.right(Weight::Bold, "›", 64.0, g.w - M, g.h - 32, 0x40);
    }
    let third = (g.w / 3) as u32;
    let body_h = (g.h - BODY_TOP) as u32;
    Chrome {
        controls: vec![(back, Target::Back)],
        zones: [
            (Rect::new(0, BODY_TOP, third, body_h), Target::PrevPage),
            (
                Rect::new(g.w - third as i32, BODY_TOP, third, body_h),
                Target::NextPage,
            ),
        ],
    }
}
