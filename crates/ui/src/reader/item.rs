use super::panel::*;
use super::*;
use crate::controls::TOP_STRIP_H;

/// An item laid out once for one orientation: wrapped lines, page breaks and decoded images.
/// Draw any page from it with [`ItemLayout::page_frame`]; a different item or orientation needs
/// a new layout. Every text line knows its source range, so a position survives a re-layout at
/// another size or orientation as an anchor (`block`, `char`): see [`ItemLayout::anchor_of`] and
/// [`ItemLayout::page_of`].
pub struct ItemLayout {
    pub(super) g: Geo,
    pub(super) preset: u8,
    pub(super) title: String,
    pub(super) lines: Vec<Line>,
    pub(super) pages: Vec<Vec<(usize, i32)>>,
    pub(super) note_ids: Vec<String>,
    /// Source chars of each block laid out; `prefix[i]` = sum over blocks before `i`.
    pub(super) prefix: Vec<u32>,
    pub(super) total_chars: u32,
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

    /// Lay out `blocks` (a book section, an item body) for the immersive page. `header` is the chrome title;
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
        ItemLayout::build(
            fonts,
            header,
            lead,
            blocks,
            Geo::immersive(orientation),
            preset,
            images,
        )
    }

    fn build<'a>(
        fonts: &Fonts,
        header: &str,
        lead: Option<(&str, Option<&str>)>,
        blocks: &[Block],
        g: Geo,
        preset: u8,
        images: &dyn Fn(&str) -> Option<Gray<'a>>,
    ) -> ItemLayout {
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
        ItemLayout::build(
            fonts,
            "Note",
            None,
            &note.blocks,
            Geo::new(orientation),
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

    /// One note page (clamped to the last; title first on page 1), laid out for the immersive
    /// geometry ([`ItemLayout::new`], not [`ItemLayout::for_note`]). `controls` `None` is the hidden
    /// page: text plus the slim info line (title, `page n / N`, percent from `nav.progress`).
    /// `Some` is the same page with the top strip (`home | list`, light, rotate, Settings) and the
    /// bottom panel drawn over it: `Mark read` (`marked` shows `Read`), `‹ Prev item` / `Next item ›`
    /// from `nav` (a disabled end has no target). Targets hidden, in hit order: the top band and
    /// the info line (`ShowControls`), note references, the page-turn thirds (the middle third has
    /// none). Shown: the strip and panel controls, then `HideControls` over everything else. The
    /// pagination is the hidden body's in both states.
    pub fn page_frame(
        &self,
        fonts: &Fonts,
        page: usize,
        marked: bool,
        nav: &BarNav,
        controls: Option<&ReaderControls>,
    ) -> Frame {
        self.render_page(fonts, page, PageKind::Note { marked }, nav, controls)
    }

    /// A book page: like [`ItemLayout::page_frame`] with no read mark; the panel's middle button is
    /// `Contents` (`Target::Toc`), the ends `‹ Section` / `Section ›` (`PrevItem` / `NextItem`),
    /// `nav.position` the section "n of N". The info line's title is the layout's header.
    pub fn book_frame(
        &self,
        fonts: &Fonts,
        page: usize,
        nav: &BarNav,
        controls: Option<&ReaderControls>,
    ) -> Frame {
        self.render_page(fonts, page, PageKind::Book, nav, controls)
    }

    /// A footnote page: the pager footer (`n / N`, arrows) and Back; note spans inside it are
    /// targets too. Keeps the classic geometry ([`ItemLayout::for_note`] layouts).
    pub fn note_frame(&self, fonts: &Fonts, page: usize) -> Frame {
        let g = self.g;
        let count = self.pages.len();
        let page = page.min(count - 1);
        let mut c = Canvas::new(fonts, g.o);
        let chrome = chrome(&mut c, g, page, count, Head { title: &self.title });
        let notes = self.draw_lines(&mut c, page);
        // Controls first, then note targets, then the page zones (first match wins).
        c.targets.extend(chrome.controls);
        c.targets.extend(notes);
        c.targets.extend(chrome.zones);
        c.finish(Vec::new(), count)
    }

    fn render_page(
        &self,
        fonts: &Fonts,
        page: usize,
        kind: PageKind,
        nav: &BarNav,
        controls: Option<&ReaderControls>,
    ) -> Frame {
        let g = self.g;
        let count = self.pages.len();
        let page = page.min(count - 1);
        let mut c = Canvas::new(fonts, g.o);
        let notes = self.draw_lines(&mut c, page);
        match controls {
            None => {
                draw_info(&mut c, g, &self.title, page, count, nav.progress);
                let [top, bottom] = bands(g);
                c.targets.extend([top, bottom]);
                c.targets.extend(notes);
                let third = (g.w / 3) as u32;
                let zone_top = TOP_STRIP_H;
                let zone_h = (g.h - INFO_H - zone_top) as u32;
                c.targets.extend([
                    (Rect::new(0, zone_top, third, zone_h), Target::PrevPage),
                    (
                        Rect::new(g.w - third as i32, zone_top, third, zone_h),
                        Target::NextPage,
                    ),
                ]);
            }
            Some(ctl) => {
                let t = draw_shown(&mut c, g, kind, ctl, nav, page, count);
                c.targets.extend(t);
                c.targets.push((
                    Rect::new(0, 0, g.w as u32, g.h as u32),
                    Target::HideControls,
                ));
            }
        }
        c.finish(Vec::new(), count)
    }

    /// Draw `page`'s lines; the note-reference hit rects (underlined spans, widened to a fingertip).
    fn draw_lines(&self, c: &mut Canvas, page: usize) -> Vec<(Rect, Target)> {
        let g = self.g;
        let fonts = c.f;
        let mut notes: Vec<(Rect, Target)> = Vec::new();
        for &(i, y) in &self.pages[page] {
            let l = &self.lines[i];
            if let Some(img) = &l.img {
                draw_image(g, fonts, &mut c.s, img, y, l.h);
                continue;
            }
            let x = g.tx + l.indent;
            let baseline = y + ((l.h as f32 - l.px) / 2.0 + l.px * 0.8).round() as i32;
            if let Some(lvl) = l.bullet {
                draw_bullet(&mut c.s, fonts, lvl, g.tx + l.indent - 32, y, l, baseline);
            }
            if l.bar {
                c.s.fill_rect(Rect::new(g.tx + 6, y, 5, l.h as u32), 0x70);
            }
            let mut pen = x;
            for (t, w, tag) in &l.pieces {
                let dw = fonts.draw(&mut c.s, *w, t, l.px, pen, baseline, l.gray);
                if let Some(id) = (*tag as usize)
                    .checked_sub(1)
                    .and_then(|n| self.note_ids.get(n))
                {
                    c.s.fill_rect(Rect::new(pen, baseline + 4, dw.max(1) as u32, 2), l.gray);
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
        notes
    }
}

/// Minimum width of a note-reference hit rect.
pub(super) const NOTE_MIN_W: i32 = 64;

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
