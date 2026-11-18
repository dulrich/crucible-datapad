use super::*;

/// Per-orientation page geometry.
#[derive(Clone, Copy)]
pub(super) struct Geo {
    pub(super) o: Orientation,
    pub(super) w: i32,
    pub(super) h: i32,
    /// Left edge of the text column (centred measure).
    pub(super) tx: i32,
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
        }
    }
    pub(super) fn row_h(self) -> i32 {
        match self.o {
            Orientation::Portrait => ROW_H,
            Orientation::Landscape => ROW_H_LANDSCAPE,
        }
    }
    pub(super) fn body_bottom(self) -> i32 {
        self.h - BODY_FOOT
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

/// Mark-read button: sits left of the exit corner on every item page.
pub(super) fn mark_rect(g: Geo) -> Rect {
    Rect::new(g.w - crate::EXIT_SIZE as i32 - 16 - 220, 40, 220, 80)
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
pub(super) fn draw_mark(f: &Fonts, s: &mut Surface, r: Rect, marked: bool) {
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
pub(super) enum Footer<'a> {
    /// The index footer: "n / N" and page arrows.
    Pager,
    /// The control bar inside the same `BODY_FOOT` band: item buttons, or with `book` the section
    /// buttons and Contents.
    Bar { nav: &'a BarNav, book: bool },
}

/// Reader control bar state, for an item or a book alike: which neighbours exist (items in the
/// queue, or sections of the book) and where the open one sits. The page-zone taps stay
/// `Target::PrevPage`/`NextPage`; the bar's buttons emit `Target::PrevItem`/`NextItem` (and
/// `Target::Toc` in a book), a disabled end having no target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarNav {
    /// A previous item or section exists.
    pub prev: bool,
    /// A next item or section exists.
    pub next: bool,
    /// (1-based index, total), shown as "item 3 of 98" (an item) or "section 3/12" (a book)
    /// beside the title.
    pub position: Option<(usize, usize)>,
    /// Percent read, 0..=100, drawn after the position in the chrome header; `None` draws nothing.
    pub progress: Option<u8>,
}

impl BarNav {
    /// The header's second line: `place` (when there is one) and the percent read.
    pub(super) fn sub(&self, place: Option<String>) -> Option<String> {
        let parts: Vec<String> = place
            .into_iter()
            .chain(self.progress.map(|p| format!("{p}%")))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// Bar geometry: buttons are 76 px tall, 16 px below the band's top edge.
pub(super) const BAR_BTN_H: i32 = 76;
pub(super) const BAR_SETTINGS_W: i32 = 200;
pub(super) const BAR_CONTENTS_W: i32 = 160;

/// The control bar: Previous, (Contents,) Settings, the page label, Next.
pub(super) fn draw_bar(
    c: &mut Canvas,
    g: Geo,
    nav: &BarNav,
    book: bool,
    label: &str,
) -> Vec<(Rect, Target)> {
    let by = g.h - BODY_FOOT;
    c.s.fill_rect(Rect::new(M, by, (g.w - 2 * M) as u32, 2), 0xB0);
    let y = by + 16;
    let (end_w, gap, prev_l, next_l) = if book {
        (170, 10, "‹ Section", "Section ›")
    } else {
        (230, 20, "‹ Prev item", "Next item ›")
    };
    let btn = |x: i32, w: i32| Rect::new(x, y, w as u32, BAR_BTN_H as u32);
    let mut t = outline_button(
        &mut c.s,
        c.f,
        btn(M, end_w),
        prev_l,
        26.0,
        nav.prev.then_some(Target::PrevItem),
    );
    let mut x = M + end_w + gap;
    if book {
        t.extend(outline_button(
            &mut c.s,
            c.f,
            btn(x, BAR_CONTENTS_W),
            "Contents",
            26.0,
            Some(Target::Toc),
        ));
        x += BAR_CONTENTS_W + gap;
    }
    t.extend(settings_button_sized(
        &mut c.s,
        c.f,
        x,
        y,
        BAR_SETTINGS_W,
        BAR_BTN_H,
    ));
    let (left, right) = (x + BAR_SETTINGS_W + gap, g.w - M - end_w);
    // The item bar's label sits right of centre; the book bar's centres between its buttons.
    let mid = if book {
        (left + right) / 2
    } else {
        g.w / 2 + 60
    };
    c.center(Weight::Medium, label, 30.0, mid, y + BAR_BTN_H / 2 + 10, 0);
    t.extend(outline_button(
        &mut c.s,
        c.f,
        btn(right, end_w),
        next_l,
        26.0,
        nav.next.then_some(Target::NextItem),
    ));
    t
}

/// The header above a page: the title, an optional second line, an optional mark-read button
/// (`mark` is its marked state).
pub(super) struct Head<'a> {
    pub(super) title: &'a str,
    pub(super) sub: Option<&'a str>,
    pub(super) mark: Option<bool>,
}

/// What the chrome drew: its controls (Back, mark-read, the bar's buttons) and the two page-turn
/// zones. A frame lists the controls and the page zones after its own targets (rows, note spans),
/// the zones last (first match wins).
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

/// Back button, the header, the footer (`page` of `count` pages) and the page zones.
pub(super) fn chrome(
    c: &mut Canvas,
    g: Geo,
    page: usize,
    count: usize,
    head: Head,
    footer: Footer,
) -> Chrome {
    let back = Rect::new(M, 40, 200, 80);
    frame_rect(&mut c.s, back, 3, 0);
    c.text(Weight::Bold, "‹ Back", 32.0, M + 28, 94, 0);
    let hdr_w = match head.mark {
        Some(_) => (mark_rect(g).x - 16 - (M + 230)).min(600),
        None => 600,
    };
    let t = c.f.ellipsize(Weight::Medium, head.title, 26.0, hdr_w);
    if let Some(pos) = head.sub {
        c.text(Weight::Medium, &t, 26.0, M + 230, 76, 0x50);
        c.text(Weight::Regular, pos, 22.0, M + 230, 108, 0x70);
    } else {
        c.text(Weight::Medium, &t, 26.0, M + 230, 90, 0x50);
    }
    let label = format!("{} / {}", page + 1, count);
    let mut bar_targets = Vec::new();
    match footer {
        Footer::Pager => {
            c.center2(Weight::Medium, &label, 30.0, g.w, g.h - 38, 0x20);
            if page > 0 {
                c.text(Weight::Bold, "‹", 64.0, M, g.h - 32, 0x40);
            }
            if page + 1 < count {
                c.right(Weight::Bold, "›", 64.0, g.w - M, g.h - 32, 0x40);
            }
        }
        Footer::Bar { nav, book } => bar_targets = draw_bar(c, g, nav, book, &label),
    }
    let third = (g.w / 3) as u32;
    let body_h = (g.h - BODY_TOP) as u32;
    let mut controls = vec![(back, Target::Back)];
    if let Some(m) = head.mark {
        let r = mark_rect(g);
        draw_mark(c.f, &mut c.s, r, m);
        controls.push((r, Target::MarkRead));
    }
    controls.append(&mut bar_targets);
    Chrome {
        controls,
        zones: [
            (Rect::new(0, BODY_TOP, third, body_h), Target::PrevPage),
            (
                Rect::new(g.w - third as i32, BODY_TOP, third, body_h),
                Target::NextPage,
            ),
        ],
    }
}
