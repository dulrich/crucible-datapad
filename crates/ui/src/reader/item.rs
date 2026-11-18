use super::*;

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
    pub fn page_frame(&self, fonts: &Fonts, page: usize, marked: bool, nav: &BarNav) -> Frame {
        let place = nav
            .position
            .map(|(n, total)| format!("item {n} of {total}"));
        let sub = nav.sub(place);
        let footer = Footer::Bar { nav, book: false };
        self.render(fonts, page, Some(marked), footer, sub.as_deref())
    }

    /// A book page: like [`ItemLayout::page_frame`] with no read mark and the book bar (`nav`:
    /// section flags, `position` the section "n/N", progress; the Contents button is `Target::Toc`).
    pub fn book_frame(&self, fonts: &Fonts, page: usize, nav: &BarNav) -> Frame {
        let place = match nav.position {
            Some((n, total)) => format!("section {n}/{total}"),
            None => "section".to_string(),
        };
        let sub = nav.sub(Some(place));
        let footer = Footer::Bar { nav, book: true };
        self.render(fonts, page, None, footer, sub.as_deref())
    }

    /// A footnote page: the pager footer (`n / N`, arrows) and Back; note spans inside it are
    /// targets too.
    pub fn note_frame(&self, fonts: &Fonts, page: usize) -> Frame {
        self.render(fonts, page, None, Footer::Pager, None)
    }

    pub(super) fn render(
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
        let mut c = Canvas::new(fonts, g.o);
        let chrome = chrome(
            &mut c,
            g,
            page,
            count,
            Head {
                title: &self.title,
                sub,
                mark,
            },
            footer,
        );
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
                    // Underline the reference and widen its hit rect to a fingertip.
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
        // Controls first, then note targets, then the page zones (first match wins).
        c.targets.extend(chrome.controls);
        c.targets.extend(notes);
        c.targets.extend(chrome.zones);
        c.finish(Vec::new(), count)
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
