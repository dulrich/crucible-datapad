//! Blocks to the book the writer takes: chapters, titles, notes and the counts for the report.

use super::blocks::Built;
use super::notes;
use super::sections::{Role, Start};
use super::{
    ends_sentence, excerpt, norm, Blk, ChapterSource, Element, Facts, Kind, Options, Part, Piece,
    Removed, TitleMismatch, Why,
};
use crate::{Block, Book, Chapter, Document, Image, Note, Span};
use std::collections::BTreeMap;

/// Excerpts in the report.
const EXCERPT: usize = 60;

/// Takes the printed title off the chapter when its letters are those of the contents title.
fn settle_title(part: &mut Part, start: &Start, facts: &mut Facts) {
    // The headings that open the chapter.
    let lead: Vec<&Blk> = part
        .elements
        .iter()
        .map_while(Element::text)
        .take_while(|b| b.is_heading() && b.first == start.page)
        .collect();
    let want = norm(&start.title);
    for from in 0..lead.len() {
        let mut got = String::new();
        for to in from..lead.len() {
            got.push_str(&norm(&lead[to].text()));
            if got == want {
                if from > 0 {
                    // The title moves above the lines that were printed over it.
                    for b in &lead[from..=to] {
                        facts.removed.push(Removed {
                            page: b.first,
                            text: b.text(),
                            why: Why::Title,
                        });
                    }
                    facts.added_titles.push(start.title.clone());
                }
                part.elements.drain(from..=to);
                return;
            }
        }
    }
    let printed: Vec<String> = lead.iter().map(|b| b.text()).collect();
    // The title may be printed in the style of the text.
    if let Some(first) = part.elements.first().and_then(Element::text) {
        if first.is_text() && norm(&first.text()) == want {
            part.elements.remove(0);
            return;
        }
    }
    facts.added_titles.push(start.title.clone());
    facts.title_mismatches.push(TitleMismatch {
        page: start.page,
        title: start.title.clone(),
        printed,
    });
}

/// Numbers the notes of one chapter in the order of their references.
struct Notes<'a> {
    feet: &'a mut Vec<Vec<Blk>>,
    linked: BTreeMap<u32, Vec<Blk>>,
    out: Vec<Vec<Blk>>,
    /// Foot note index to place in `out`.
    placed: BTreeMap<usize, usize>,
    refs: usize,
}

impl Notes<'_> {
    fn target(&mut self, p: &Piece) -> Option<usize> {
        let note = if let Some(id) = p.note {
            if let Some(n) = self.placed.get(&id) {
                return Some(*n);
            }
            self.placed.insert(id, self.out.len());
            std::mem::take(self.feet.get_mut(id)?)
        } else if p.sup {
            self.linked.remove(&p.text.trim().parse().ok()?)?
        } else {
            return None;
        };
        self.out.push(note);
        Some(self.out.len() - 1)
    }

    fn spans(&mut self, pieces: &[Piece], heading: bool) -> Vec<Span> {
        let mut out: Vec<Span> = Vec::new();
        for p in pieces.iter().filter(|p| !p.text.is_empty()) {
            let note = self.target(p);
            self.refs += usize::from(note.is_some());
            let text = if note.is_some() {
                p.text.trim()
            } else {
                &p.text
            };
            out.push(Span {
                text: text.to_owned(),
                bold: p.bold && !heading,
                italic: p.italic,
                superscript: p.sup,
                note,
            });
            if note.is_some() && p.text.ends_with(' ') {
                out.push(Span {
                    text: " ".to_owned(),
                    ..Span::default()
                });
            }
        }
        if let Some(s) = out.last_mut().filter(|s| s.note.is_none()) {
            s.text.truncate(s.text.trim_end().len());
        }
        out.retain(|s| !s.text.is_empty());
        out
    }

    fn block(&mut self, b: &Blk) -> Option<Block> {
        let heading = b.is_heading();
        let text = self.spans(&b.pieces, heading);
        if text.iter().all(|s| s.text.trim().is_empty()) {
            return None;
        }
        Some(match b.kind {
            Kind::Heading { level, in_contents } => Block::Heading {
                level,
                text,
                in_contents,
            },
            Kind::Quote => Block::Quote(text),
            Kind::Item => Block::ListItem { depth: 0, text },
            Kind::Paragraph | Kind::Row => Block::Paragraph(text),
        })
    }

    fn element(&mut self, e: &Element) -> Option<Block> {
        match e {
            Element::Text(b) => self.block(b),
            Element::Image { image, .. } => Some(Block::Image {
                image: *image,
                alt: String::new(),
            }),
        }
    }
}

/// Counts for the report; an `index` has no sentences to check.
fn count(elements: &[Element], index: bool, facts: &mut Facts) {
    for b in elements.iter().filter_map(Element::text) {
        let text = b.text();
        match b.kind {
            Kind::Heading { .. } => facts.headings.push((b.first, excerpt(&text, 100))),
            Kind::Quote => facts.quotes += 1,
            Kind::Item => facts.items += 1,
            Kind::Paragraph => facts.paragraphs += 1,
            Kind::Row => {}
        }
        if index || !matches!(b.kind, Kind::Paragraph | Kind::Quote) {
            continue;
        }
        if text.chars().next().is_some_and(char::is_lowercase) {
            facts.lower_starts.push((b.first, excerpt(&text, EXCERPT)));
        }
        // A note mark after the full stop does not count.
        let body: String = b
            .pieces
            .iter()
            .filter(|p| !p.sup)
            .map(|p| p.text.as_str())
            .collect();
        if !ends_sentence(&body) && !body.trim_end().ends_with(['—', '*']) {
            let t: Vec<char> = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .collect();
            let tail: String = t[t.len().saturating_sub(EXCERPT)..].iter().collect();
            facts.open_ends.push((b.last, tail));
        }
    }
}

/// Only the pictures the book shows, renumbered in order of use.
fn used_images(
    doc: &Document,
    chapters: &mut [Chapter],
    cover: Option<usize>,
) -> (Vec<Image>, Option<usize>) {
    let mut order: Vec<usize> = cover.into_iter().collect();
    let mut number = |i: usize| {
        order.iter().position(|o| *o == i).unwrap_or_else(|| {
            order.push(i);
            order.len() - 1
        })
    };
    for b in chapters.iter_mut().flat_map(|c| &mut c.blocks) {
        if let Block::Image { image, .. } = b {
            *image = number(*image);
        }
    }
    let images = order
        .iter()
        .filter_map(|i| doc.images.get(*i).cloned())
        .collect();
    (images, cover.map(|_| 0))
}

pub(super) fn book(
    doc: &Document,
    options: &Options,
    cover: Option<usize>,
    starts: &[Start],
    built: Built,
    facts: &mut Facts,
) -> Book {
    facts.hyphens = built.hyphens;
    let mut feet = built.feet.notes;
    let mut parts = built.parts;
    notes::attach(&mut parts, starts, facts);
    let mut chapters = Vec::new();
    for mut part in parts {
        let start = part.start.and_then(|i| starts.get(i));
        if let Some(s) = start {
            settle_title(&mut part, s, facts);
        }
        if start.is_none() && part.elements.is_empty() {
            continue;
        }
        count(
            &part.elements,
            start.is_some_and(|s| s.role == Role::Index),
            facts,
        );
        let mut n = Notes {
            feet: &mut feet,
            linked: part.linked,
            out: Vec::new(),
            placed: BTreeMap::new(),
            refs: 0,
        };
        let blocks: Vec<Block> = part.elements.iter().filter_map(|e| n.element(e)).collect();
        let mut notes = Vec::new();
        // Notes may refer to further notes, which then join the end of the list.
        while notes.len() < n.out.len() {
            let note = std::mem::take(&mut n.out[notes.len()]);
            notes.push(Note {
                blocks: note.iter().filter_map(|b| n.block(b)).collect(),
            });
        }
        facts.note_refs += n.refs;
        facts.notes += notes.len();
        if start.is_none() && blocks.is_empty() {
            continue;
        }
        chapters.push(Chapter {
            title: start.map(|s| s.title.clone()),
            depth: start.map_or(0, |s| s.depth),
            blocks,
            notes,
        });
    }
    if facts.source == ChapterSource::None && chapters.len() > 1 {
        facts.source = ChapterSource::HeadingStyle;
    }
    let (images, cover) = used_images(doc, &mut chapters, cover);
    Book {
        title: options.title.clone(),
        author: options.author.clone(),
        language: "en".to_owned(),
        identifier: options.identifier.clone(),
        cover,
        images,
        chapters,
    }
}
