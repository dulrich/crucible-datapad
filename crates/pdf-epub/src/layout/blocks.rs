//! Lines to blocks: columns, chunks, paragraphs, quotes, lists, headings and two-column rows.

use super::footnotes::{self, FootNotes};
use super::furniture::roman;
use super::hyphens::Hyphens;
use super::learn::INDENT;
use super::marker::leading_number;
use super::pictures::Placed;
use super::sections::{Role, Start};
use super::{
    ends_sentence, family, is_bullet, push_piece, text_of, Blk, Element, Facts, HyphenFacts, Kind,
    Learned, Line, Moved, Part, Piece,
};
use crate::Document;
use std::collections::BTreeSet;

/// Longer lines are text, whatever their style.
const LONGEST_HEADING: usize = 120;
/// More heading lines than this in a row, at text size, are emphasised text.
const MOST_HEADING_LINES: usize = 3;
/// Lines each column needs, and lines that may cross the gutter.
const COLUMN_LINES: usize = 6;
const CROSSING_LINES: usize = 2;
/// Lines set apart by more than this many usual line distances start a new chunk.
const CHUNK_GAP: f32 = 1.3;
/// A finished sentence that leaves this share of the line empty ends its paragraph.
const SHORT_LINE: f32 = 0.33;

pub(super) struct Built {
    pub parts: Vec<Part>,
    pub feet: FootNotes,
    pub hyphens: HyphenFacts,
}

struct Flow {
    left: f32,
    right: f32,
    columns: bool,
}

struct Builder<'a> {
    doc: &'a Document,
    learned: &'a Learned,
    hyphens: Hyphens,
    facts: &'a mut Facts,
    /// Finished parts.
    parts: Vec<Part>,
    /// The part being filled.
    part: Part,
    /// Nothing of the current column has been placed yet.
    fresh: bool,
    /// Lines that start a numbered list item: page, baseline, left edge.
    numbered: BTreeSet<(usize, i32, i32)>,
    last_text_page: Option<usize>,
    /// Of the section that is open.
    role: Role,
}

// ---- headings

fn is_bold(l: &Line, learned: &Learned) -> bool {
    !learned.body_bold
        && l.pieces
            .iter()
            .all(|p| p.bold || p.sup || p.text.trim().is_empty())
}

/// A line whose style sets it apart from the text. Style alone; the chunk has to agree.
pub(super) fn heading_line(l: &Line, learned: &Learned, doc: &Document) -> bool {
    let letters = l.text.chars().filter(|c| c.is_alphabetic()).count();
    // The number over a chapter title.
    let number =
        !l.text.is_empty() && l.text.len() <= 3 && l.text.chars().all(|c| c.is_ascii_digit());
    if number && l.size >= learned.very_large() {
        return true;
    }
    if letters == 0 || l.text.chars().count() > LONGEST_HEADING || l.text.starts_with(is_bullet) {
        return false;
    }
    if l.size >= learned.large() {
        return letters > 1 || roman(l.text.trim_end_matches('.')).is_some();
    }
    if l.size < 0.9 * learned.body || l.text.ends_with([',', ';']) {
        return false;
    }
    let fam = family(&doc.fonts, l.font);
    let capitals = letters >= 4
        && l.text
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(char::is_uppercase);
    let apart = is_bold(l, learned) || (fam != learned.family && learned.is_rare(fam)) || capitals;
    let (left, right) = learned.margins(l.page);
    let centred = ((l.x0 + l.x1) / 2.0 - (left + right) / 2.0).abs() < 12.0 && l.x0 > left + 15.0;
    apart && (centred || l.x1 < right - 20.0)
}

// ---- columns and rows

/// Splits a two-column page at a clean gutter, in reading order.
fn columns(lines: Vec<Line>, width: f32) -> Vec<Vec<Line>> {
    if lines.len() < 2 * COLUMN_LINES {
        return vec![lines];
    }
    let (mut g, end) = (width * 0.4, width * 0.6);
    while g < end {
        let left = lines.iter().filter(|l| l.x1 <= g + 1.0).count();
        let right: Vec<&Line> = lines.iter().filter(|l| l.x0 >= g - 1.0).collect();
        let crossing = lines.len().saturating_sub(left + right.len());
        let right_text: usize = right.iter().map(|l| l.text.chars().count()).sum();
        // Right sides that are only numbers belong to their rows.
        if crossing <= CROSSING_LINES
            && left >= COLUMN_LINES
            && right.len() >= COLUMN_LINES
            && right_text > 10 * right.len()
        {
            let top = lines
                .iter()
                .filter(|l| l.x1 <= g + 1.0 || l.x0 >= g - 1.0)
                .map(|l| l.y)
                .fold(f32::MAX, f32::min);
            let mut parts = vec![Vec::new(), Vec::new(), Vec::new(), Vec::new()];
            for l in lines {
                let part = if l.x1 <= g + 1.0 {
                    1
                } else if l.x0 >= g - 1.0 {
                    2
                } else if l.y <= top {
                    0
                } else {
                    3
                };
                parts[part].push(l);
            }
            parts.retain(|p| !p.is_empty());
            return parts;
        }
        g += 2.0;
    }
    vec![lines]
}

/// A term and its meaning, each over one or more lines.
type Pair<'l> = (Vec<&'l Line>, Vec<&'l Line>);

/// Reads a chunk whose lines pair up on shared baselines as rows of two cells.
fn table(chunk: &[Line]) -> Option<Vec<Pair<'_>>> {
    let mut rows: Vec<Vec<&Line>> = Vec::new();
    for l in chunk {
        match rows.last_mut() {
            Some(r) if (r[0].y - l.y).abs() < 1.0 => r.push(l),
            _ => rows.push(vec![l]),
        }
    }
    let pairs: Vec<&Vec<&Line>> = rows.iter().filter(|r| r.len() == 2).collect();
    if pairs.len() < 3 || rows.iter().any(|r| r.len() > 2) {
        return None;
    }
    let mut count = std::collections::BTreeMap::new();
    for r in &pairs {
        *count.entry(r[1].x0.round() as i32).or_insert(0usize) += 1;
    }
    let right = super::learn::mode(&count)? as f32;
    let left = chunk.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
    let mut out: Vec<Pair> = Vec::new();
    for r in rows {
        let (a, b): (Vec<&Line>, Vec<&Line>) = r.into_iter().partition(|l| l.x0 < right - 4.0);
        let term_starts = a.first().is_some_and(|l| l.x0 < left + 4.0);
        let meaning_starts = !a.is_empty() && b.first().is_some_and(|l| l.x0 < right + 4.0);
        match out.last_mut() {
            Some(last) if !term_starts && !meaning_starts => {
                last.0.extend(a);
                last.1.extend(b);
            }
            // A term that runs on: the row before has no end yet and this one has no meaning.
            Some(last) if b.is_empty() && last.1.len() == 1 && ends_open(&last.0) => {
                last.0.extend(a)
            }
            _ => out.push((a, b)),
        }
    }
    Some(out)
}

fn ends_open(cell: &[&Line]) -> bool {
    cell.last().is_some_and(|l| {
        let t = l.text.trim_end();
        t.ends_with(['-', ',']) || t.matches('(').count() > t.matches(')').count()
    })
}

// ---- lists

/// The number of a line that starts like a list item: `1. `, `1) ` or `(1) `.
fn item_number(text: &str) -> Option<u32> {
    let n = leading_number(text)?;
    let set_off = n.rest.starts_with(". ") || n.rest.starts_with(") ");
    n.value().filter(|_| set_off)
}

fn place_key(l: &Line) -> (usize, i32, i32) {
    (l.page, l.y.round() as i32, l.x0.round() as i32)
}

/// Lines whose numbers run on from one another: a single `3.` in the text starts no list.
fn numbered_lines(pages: &[Vec<Line>]) -> BTreeSet<(usize, i32, i32)> {
    let mut out = BTreeSet::new();
    let mut open: Vec<(u32, &Line)> = Vec::new();
    for l in pages.iter().flatten() {
        let Some(n) = item_number(&l.text) else {
            continue;
        };
        open.retain(|(_, o)| l.page - o.page <= 1);
        let before = open.iter().rposition(|(m, o)| {
            m + 1 == n
                && (o.page != l.page
                    || (o.x1.min(l.x1) > o.x0.max(l.x0) && (o.x0 - l.x0).abs() < 1.5 * l.size))
        });
        if let Some(i) = before {
            out.insert(place_key(open[i].1));
            out.insert(place_key(l));
            open.remove(i);
        }
        open.push((n, l));
    }
    out
}

/// Takes a bullet and the space after it off the line.
fn without_bullet(l: &Line) -> Option<Line> {
    if !l.text.starts_with(is_bullet) || l.text.chars().all(|c| is_bullet(c) || c == ' ') {
        return None;
    }
    let mut l = l.clone();
    while let Some(p) = l.pieces.first_mut() {
        let rest = p.text.trim_start_matches(|c| is_bullet(c) || c == ' ');
        p.text = rest.to_owned();
        if p.text.is_empty() {
            l.pieces.remove(0);
        } else {
            break;
        }
    }
    l.text = text_of(&l.pieces);
    Some(l)
}

// ---- text

pub(super) fn new_block(l: &Line, kind: Kind) -> Blk {
    Blk {
        kind,
        pieces: l.pieces.clone(),
        first: l.page,
        last: l.page,
        size: l.size,
        x0: l.x0,
        run_on: None,
        short: false,
    }
}

/// Adds a line to a block.
pub(super) fn append(b: &mut Blk, l: &Line, hyphens: &mut Hyphens) {
    extend(b, l.page, l.x0, &l.pieces, hyphens);
}

/// Adds text that starts at `x0` to a block: a space or a settled hyphen between them.
pub(super) fn extend(b: &mut Blk, page: usize, x0: f32, pieces: &[Piece], hyphens: &mut Hyphens) {
    b.last = page;
    b.run_on = Some(x0);
    let text = b.text();
    if let Some(p) = b.pieces.last_mut() {
        if p.text.ends_with('\u{ad}') {
            p.text.pop();
        } else if p.text.ends_with('-') {
            if hyphens.keep(&text, &text_of(pieces), page) == Some(false) {
                p.text.pop();
            }
        } else if !p.text.ends_with(['—', '–', '\n', ' ']) {
            if p.sup || p.note.is_some() {
                push_piece(&mut b.pieces, Piece::plain(" "));
            } else {
                p.text.push(' ');
            }
        }
    }
    b.pieces.retain(|p| !p.text.is_empty());
    for p in pieces {
        push_piece(&mut b.pieces, p.clone());
    }
}

/// The text block that a new line could continue; pictures do not end it.
fn open_block(elements: &[Element]) -> Option<&Blk> {
    let b = elements.iter().rev().find_map(Element::text)?;
    b.is_text().then_some(b)
}

fn open_block_mut(elements: &mut [Element]) -> Option<&mut Blk> {
    let b = elements.iter_mut().rev().find_map(Element::text_mut)?;
    b.is_text().then_some(b)
}

/// The blocks that hold text of `page`, back to the last element that ends before it.
fn on_page<'a>(parts: &'a mut [Part], part: &'a mut Part, page: usize) -> Vec<&'a mut Blk> {
    let mut out: Vec<&mut Blk> = parts
        .iter_mut()
        .chain([part])
        .rev()
        .flat_map(|p| p.elements.iter_mut().rev())
        .take_while(|e| e.last_page() >= page)
        .filter_map(Element::text_mut)
        .collect();
    out.reverse();
    out
}

impl Builder<'_> {
    fn heading(&self, l: &Line) -> bool {
        heading_line(l, self.learned, self.doc)
    }

    /// Splits a column where the size, the heading style or the line distance changes.
    fn chunks(&self, lines: Vec<Line>, starts: &[&Start]) -> Vec<Vec<Line>> {
        let mut out: Vec<Vec<Line>> = Vec::new();
        for l in lines {
            let same = out.last().and_then(|c| c.last()).is_some_and(|q| {
                (q.size - l.size).abs() < 0.05
                    && l.y - q.y < CHUNK_GAP * self.learned.leading(l.size)
                    && l.y >= q.y
                    && self.heading(q) == self.heading(&l)
                    && !starts.iter().any(|s| s.y > q.y + 0.5 && s.y <= l.y + 0.5)
            });
            match out.last_mut() {
                Some(c) if same => c.push(l),
                _ => out.push(vec![l]),
            }
        }
        out
    }

    fn push(&mut self, b: Blk) {
        self.part.elements.push(Element::Text(b));
    }

    /// Whether the first line of a page or column continues the last block.
    fn continues(&self, l: &Line, kind: Kind, indented: bool) -> bool {
        let Some(b) = open_block(&self.part.elements) else {
            return false;
        };
        let adjacent = b.last == l.page || Some(b.last) == self.last_text_page;
        let text = b.text();
        if !adjacent || (b.size - l.size).abs() > 0.05 {
            return false;
        }
        if self.role == Role::Index && !indented {
            // An entry of its own at the top of the column.
            return false;
        }
        let split_word = text.ends_with('-');
        let lower = l.text.chars().next().is_some_and(char::is_lowercase);
        if !ends_sentence(&text) && (split_word || lower) {
            return true;
        }
        let closed = ends_sentence(&text) && (b.short || !self.learned.indented);
        !indented && !closed && (b.kind == kind || b.kind == Kind::Item)
    }

    fn add_row(&mut self, pair: &Pair) {
        let mut b: Option<Blk> = None;
        for l in &pair.0 {
            match &mut b {
                Some(b) => append(b, l, &mut self.hyphens),
                None => b = Some(new_block(l, Kind::Row)),
            }
        }
        let has_term = b.is_some() && !pair.1.is_empty();
        if let Some(b) = b.as_mut().filter(|_| has_term) {
            b.pieces.iter_mut().for_each(|p| p.bold = true);
            let term_ends = b.text().ends_with(':');
            let p = Piece::plain(if term_ends { " " } else { ": " });
            push_piece(&mut b.pieces, p);
        }
        for l in &pair.1 {
            match &mut b {
                Some(b) => append(b, l, &mut self.hyphens),
                None => b = Some(new_block(l, Kind::Row)),
            }
        }
        if let Some(b) = b {
            self.facts.moved.push(Moved {
                first: b.first,
                last: b.last,
                text: b.text(),
            });
            self.push(b);
        }
    }

    fn add_heading(&mut self, chunk: &[Line], subs: &[&Start]) {
        let level = if chunk[0].size >= self.learned.large() {
            2
        } else {
            3
        };
        let in_contents = subs
            .iter()
            .any(|s| chunk.iter().any(|l| (l.y - s.y).abs() < 0.5));
        let mut b = new_block(&chunk[0], Kind::Heading { level, in_contents });
        for l in &chunk[1..] {
            append(&mut b, l, &mut self.hyphens);
        }
        self.push(b);
    }

    fn add_chunk(&mut self, chunk: Vec<Line>, flow: &Flow, subs: &[&Start]) {
        let size = chunk[0].size;
        let forced = subs.iter().any(|s| (s.y - chunk[0].y).abs() < 0.5);
        let large = size >= self.learned.large();
        if forced || (self.heading(&chunk[0]) && (large || chunk.len() <= MOST_HEADING_LINES)) {
            self.add_heading(&chunk, subs);
            return;
        }
        if let Some(rows) = table(&chunk) {
            rows.iter().for_each(|r| self.add_row(r));
            return;
        }
        let shape = Shape::new(&chunk, flow, self.learned, self.role);
        let mut prev: Option<&Line> = None;
        let mut opened = false;
        for l in &chunk {
            let bullet = without_bullet(l);
            let item = bullet.is_some()
                || (self.role != Role::Notes && self.numbered.contains(&place_key(l)));
            let kind = if item { Kind::Item } else { shape.kind };
            let new = item
                || match prev {
                    Some(p) => shape.starts(l, p, opened, self.listed(l, &shape)),
                    None => !(self.fresh && self.continues(l, kind, shape.indented(l))),
                };
            let line = bullet.as_ref().unwrap_or(l);
            if new {
                let mut b = new_block(line, kind);
                b.x0 = l.x0;
                self.push(b);
            } else if let Some(b) = open_block_mut(&mut self.part.elements) {
                if shape.layout == Layout::Centred && prev.is_some() {
                    push_piece(&mut b.pieces, Piece::plain("\n"));
                }
                append(b, line, &mut self.hyphens);
            }
            if let Some(b) = open_block_mut(&mut self.part.elements) {
                b.short = l.x1 < shape.end - 1.5 * size;
            }
            self.fresh = false;
            opened = new;
            prev = Some(l);
        }
    }

    /// Whether a line starts a paragraph, where a list decides it: a numbered note, or a line
    /// under a list item.
    fn listed(&self, l: &Line, shape: &Shape) -> Option<bool> {
        if self.role == Role::Notes && shape.indented(l) && item_number(&l.text).is_some() {
            return Some(true);
        }
        let above = self.part.elements.last().and_then(Element::text);
        let b = above.filter(|b| b.kind == Kind::Item)?;
        Some(match b.run_on {
            Some(x) => (l.x0 - x).abs() > INDENT * shape.size,
            None => b.short && l.x0 < b.x0 + 2.0,
        })
    }
}

/// How the lines of a chunk show where a paragraph starts.
#[derive(Debug, PartialEq)]
enum Layout {
    /// Centred lines are one paragraph with line breaks.
    Centred,
    /// Entries in a column, with their distinct left edges: run-on lines stand further in.
    Entries(Vec<f32>),
    /// Most lines stand further in than the first line of their paragraph.
    Hanging,
    /// An inset block: only an indent starts a paragraph.
    Quote,
    /// An indent, or a short last line above.
    Prose,
}

struct Shape {
    layout: Layout,
    /// Of the paragraphs.
    kind: Kind,
    size: f32,
    /// Left and right edge of the chunk itself.
    left: f32,
    right: f32,
    /// Left and right edge that its paragraphs are measured against.
    start: f32,
    end: f32,
    /// A finished sentence that ends before this ends its paragraph.
    short_end: f32,
}

impl Shape {
    fn new(chunk: &[Line], flow: &Flow, learned: &Learned, role: Role) -> Self {
        let size = chunk[0].size;
        let left = chunk.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
        let right = chunk.iter().map(|l| l.x1).fold(0.0, f32::max);
        let centred = is_centred(chunk, flow);
        let inset = left > flow.left + 0.8 * size;
        let small = size < learned.body - 0.05;
        let quote = inset && !flow.columns && (chunk.len() > 1 || small) && !centred;
        let further_in = chunk.iter().filter(|l| l.x0 > left + INDENT * size).count();
        let hanging =
            chunk.len() > 2 && (chunk[0].x0 - left).abs() < 1.0 && further_in * 2 > chunk.len();
        let levels = indent_levels(chunk);
        let layout = if centred {
            Layout::Centred
        } else if flow.columns && (hanging || levels.len() > 1 || role == Role::Index) {
            Layout::Entries(levels)
        } else if hanging {
            Layout::Hanging
        } else if quote {
            Layout::Quote
        } else {
            Layout::Prose
        };
        let (kind, start, end) = if quote {
            (Kind::Quote, left, right)
        } else {
            (Kind::Paragraph, flow.left, flow.right)
        };
        Shape {
            layout,
            kind,
            size,
            left,
            right,
            start,
            end,
            short_end: flow.right - SHORT_LINE * (flow.right - flow.left),
        }
    }

    fn indented(&self, l: &Line) -> bool {
        l.x0 > self.start + INDENT * self.size
    }

    /// Whether `l` starts a paragraph under the line `above`, which started one if `opened`.
    /// `listed` is what a list says about it.
    fn starts(&self, l: &Line, above: &Line, opened: bool, listed: Option<bool>) -> bool {
        let indent = INDENT * self.size;
        let stepped_in = l.x0 > above.x0 + indent;
        // Further in than the line above, or one more paragraph of a single line.
        let by_indent = || {
            let single =
                opened && (above.x0 - l.x0).abs() < 1.0 && above.x1 < self.right - 2.0 * self.size;
            self.indented(l) && (stepped_in || single)
        };
        match (&self.layout, listed) {
            (Layout::Centred, _) => false,
            (_, Some(new)) => new,
            (Layout::Entries(levels), _) => starts_hanging(l, self.left, levels, self.size),
            (Layout::Hanging, _) => l.x0 < self.left + indent || (!opened && stepped_in),
            (Layout::Quote, _) => by_indent(),
            (Layout::Prose, _) => {
                by_indent()
                    || (ends_sentence(&above.text)
                        && !l.text.starts_with(char::is_lowercase)
                        && above.x1 < self.short_end)
            }
        }
    }
}

fn is_centred(chunk: &[Line], flow: &Flow) -> bool {
    let middle = |l: &Line| (l.x0 + l.x1) / 2.0;
    let (lo, hi) = chunk
        .iter()
        .map(middle)
        .fold((f32::MAX, f32::MIN), |(a, b), m| (a.min(m), b.max(m)));
    let left = chunk.iter().map(|l| l.x0);
    let spread = left.clone().fold(f32::MIN, f32::max) - left.fold(f32::MAX, f32::min);
    chunk.len() > 1
        && hi - lo < 3.0
        && spread > 4.0
        && (lo - (flow.left + flow.right) / 2.0).abs() < 8.0
}

/// Distinct left edges of a chunk, from left to right.
fn indent_levels(chunk: &[Line]) -> Vec<f32> {
    let mut xs: Vec<f32> = chunk.iter().map(|l| l.x0).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup_by(|b, a| *b - *a < 3.0);
    xs
}

/// In a list with hanging lines the deepest edge is a run-on; with three edges the middle one
/// is a sub-entry.
fn starts_hanging(l: &Line, left: f32, levels: &[f32], size: f32) -> bool {
    match levels {
        [_, .., deepest] if levels.len() > 2 => l.x0 < deepest - 1.5,
        _ => l.x0 < left + INDENT * size,
    }
}

// ---- pages

pub(super) fn build(
    doc: &Document,
    mut pages: Vec<Vec<Line>>,
    learned: &Learned,
    starts: &[Start],
    pictures: Vec<Vec<Placed>>,
    hyphens: Hyphens,
    facts: &mut Facts,
) -> Built {
    let numbered = numbered_lines(&pages);
    let mut b = Builder {
        doc,
        learned,
        hyphens,
        facts,
        parts: Vec::new(),
        part: Part::default(),
        fresh: true,
        numbered,
        last_text_page: None,
        role: Role::default(),
    };
    let mut feet = FootNotes::default();
    let mut next = 0;
    for (n, pictures) in pictures.into_iter().enumerate() {
        let mut lines = std::mem::take(&mut pages[n]);
        let here: Vec<&Start> = starts.iter().filter(|s| s.page == n).collect();
        let (subs, tops): (Vec<&Start>, Vec<&Start>) = here.iter().partition(|s| s.sub);
        let (width, height) = (doc.pages[n].width, doc.pages[n].height);
        // The small type of back matter is no foot note.
        let foot = if tops.first().map_or(b.role, |s| s.role) == Role::Prose {
            footnotes::take(&mut lines, learned, height)
        } else {
            Vec::new()
        };
        let any = !lines.is_empty();
        let parts = columns(lines, width);
        if parts.len() > 1 {
            b.facts.column_pages.push(n);
            // Columns are read one after the other, whatever order the PDF draws them in.
            let lines = parts.iter().flatten();
            b.facts.moved.extend(lines.map(|l| Moved {
                first: n,
                last: n,
                text: l.text.clone(),
            }));
        }
        let mut pictures = pictures.into_iter().peekable();
        let several = parts.len() > 1;
        for part in parts.into_iter().filter(|p| !p.is_empty()) {
            b.fresh = true;
            let (left, right) = if several {
                (
                    part.iter().map(|l| l.x0).fold(f32::MAX, f32::min),
                    part.iter().map(|l| l.x1).fold(0.0, f32::max),
                )
            } else {
                learned.margins(n)
            };
            let flow = Flow {
                left,
                right,
                columns: several,
            };
            for chunk in b.chunks(part, &here) {
                let y = chunk[0].y;
                while starts
                    .get(next)
                    .is_some_and(|s| s.page < n || (s.page == n && s.y <= y + 0.5))
                {
                    b.open_start(next, &starts[next], &mut feet);
                    next += 1;
                }
                while let Some((_, image)) = pictures.next_if(|p| p.0 < y) {
                    b.add_picture(image, n);
                }
                let before = b.part.elements.len();
                b.add_chunk(chunk, &flow, &subs);
                if b.part.elements.len() > before {
                    feet.flush(&mut b.part.elements, before);
                }
            }
        }
        for (_, image) in pictures {
            b.add_picture(image, n);
        }
        let mut text = on_page(&mut b.parts, &mut b.part, n);
        feet.place(foot, &mut text, n, &mut b.hyphens, b.facts);
        if any {
            b.last_text_page = Some(n);
        }
    }
    for (i, s) in starts.iter().enumerate().skip(next) {
        b.open_start(i, s, &mut feet);
    }
    b.end_part(None, &mut feet);
    Built {
        parts: b.parts,
        feet,
        hyphens: b.hyphens.facts,
    }
}

impl Builder<'_> {
    /// Closes the part with the notes that wait for its end; `next` is the start it gives way to.
    fn end_part(&mut self, next: Option<usize>, feet: &mut FootNotes) {
        let end = self.part.elements.len();
        feet.flush(&mut self.part.elements, end);
        let part = Part {
            start: next,
            ..Part::default()
        };
        self.parts.push(std::mem::replace(&mut self.part, part));
    }

    fn open_start(&mut self, i: usize, s: &Start, feet: &mut FootNotes) {
        if !s.sub {
            self.end_part(Some(i), feet);
            self.role = s.role;
        }
    }

    fn add_picture(&mut self, image: usize, page: usize) {
        self.part.elements.push(Element::Image { image, page });
    }
}
