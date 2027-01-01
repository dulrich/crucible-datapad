//! Characters to lines: baselines, columns gaps and words, all decided by position.

use super::{text_of, Line, Piece, Style};
use crate::{Char, Document, Font};
use std::collections::BTreeMap;

/// A gap this much wider (in em) than the usual letter gap of its line separates two words.
/// Justified text goes down to about 0.18 em between words; kerning stays below 0.08 em.
const WORD_GAP: f32 = 0.12;
/// Enough letter gaps to learn the usual one from the line itself.
const MIN_GAPS: usize = 10;
/// Narrower gaps (in em) never separate columns.
const COLUMN_GAP_MIN: f32 = 0.9;
/// Wider gaps (in em) always do; no justified line is this loose.
const COLUMN_GAP_SURE: f32 = 3.0;
/// Lines that must start at the same x before a gap between the two limits is a column gap.
const COLUMN_REPEATS: usize = 3;
/// Two starts at the same x, in points.
const SAME_X: f32 = 1.5;
/// Neighbours whose sizes differ by this factor are not one line (drop caps, giant numerals).
const SIZE_BREAK: f32 = 1.8;
/// A superscript is smaller than this share of the type beside it.
const SMALLER: f32 = 0.85;
/// A raised run longer than this is small text beside large text, not a superscript.
const LONGEST_MARK: usize = 6;
/// Nor is type of nearly the size of the text.
const MARK_SIZE: f32 = 0.9;

/// A character of the page and what the layout knows about it.
#[derive(Clone, Copy)]
struct Glyph<'a> {
    char: &'a Char,
    superscript: bool,
}

impl std::ops::Deref for Glyph<'_> {
    type Target = Char;

    fn deref(&self) -> &Char {
        self.char
    }
}

type Row<'a> = Vec<Glyph<'a>>;

fn em_gap(a: &Char, b: &Char) -> f32 {
    (b.x0 - a.x1) / a.size.max(b.size).max(0.1)
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(v.len().saturating_sub(1) / 2).copied().unwrap_or(0.0)
}

fn style_of(c: &Char) -> Style {
    Style::new(c.size, c.font)
}

// ---- superscripts

/// Characters that are clearly smaller than a neighbour on their line and raised above its
/// baseline, and those that continue such a run.
fn raised(chars: &[Char]) -> Vec<bool> {
    let usable = |c: &Char| c.upright && !c.c.is_whitespace() && c.size > 0.0;
    let mut by_y: Vec<usize> = (0..chars.len()).filter(|&i| usable(&chars[i])).collect();
    by_y.sort_by(|&a, &b| chars[a].y.total_cmp(&chars[b].y));
    let largest = by_y.iter().map(|&i| chars[i].size).fold(0.0f32, f32::max);
    let gap = |a: &Char, b: &Char| (b.x0 - a.x1).max(a.x0 - b.x1).max(0.0);

    let mut found = Vec::new();
    for &i in &by_y {
        let c = &chars[i];
        let first = by_y.partition_point(|&j| chars[j].y <= c.y);
        let (mut beside, mut on_top) = (false, false);
        for &j in by_y[first..]
            .iter()
            .take_while(|&&j| chars[j].y - c.y < largest)
        {
            let n = &chars[j];
            let raise = n.y - c.y;
            if c.size >= SMALLER * n.size || raise <= 0.12 * n.size || raise >= n.size {
                continue;
            }
            let overlap = c.x1.min(n.x1) - c.x0.max(n.x0);
            if overlap > 0.3 * (c.x1 - c.x0) {
                // A small line above a large one, not a mark beside it.
                on_top = true;
                break;
            }
            beside |= gap(c, n) <= n.size;
        }
        if beside && !on_top {
            found.push(i);
        }
    }
    let mut raised = vec![false; chars.len()];
    for &i in &found {
        raised[i] = true;
    }

    // Later marks of a run ("123") are too far from the word; follow the run instead.
    while let Some(i) = found.pop() {
        let (y, size, x0, x1) = (chars[i].y, chars[i].size, chars[i].x0, chars[i].x1);
        let first = by_y.partition_point(|&j| chars[j].y < y - 0.05 * size);
        for &j in by_y[first..]
            .iter()
            .take_while(|&&j| chars[j].y <= y + 0.05 * size)
        {
            let n = &chars[j];
            if !raised[j]
                && (n.size - size).abs() <= 0.05 * size
                && (n.x0 - x1).max(x0 - n.x1) <= 0.3 * size
            {
                raised[j] = true;
                found.push(j);
            }
        }
    }
    raised
}

/// The characters of a page, each with the one decision whether it is a superscript: raised, in
/// a short run, and smaller than the text of the book.
fn classify(chars: &[Char], body: f32) -> Row<'_> {
    let raised = raised(chars);
    let mut out: Row = Vec::with_capacity(chars.len());
    while let Some(c) = chars.get(out.len()) {
        let i = out.len();
        // Words on one baseline, with their spaces, are one run.
        let mut j = i + 1;
        while raised[i]
            && j < chars.len()
            && (raised[j] || chars[j].c.is_whitespace())
            && (chars[j].y - c.y).abs() < 1.0
            && em_gap(&chars[j - 1], &chars[j]).abs() < 1.5
        {
            j += 1;
        }
        let letters = chars[i..j].iter().filter(|c| !c.c.is_whitespace()).count();
        let mark = letters <= LONGEST_MARK && c.size < MARK_SIZE * body;
        out.extend((i..j).map(|k| Glyph {
            char: &chars[k],
            superscript: mark && raised[k],
        }));
    }
    out
}

// ---- rows and words

/// Gaps between neighbouring letters that have no space glyph between them.
fn letter_gaps(row: &[Glyph]) -> Vec<f32> {
    row.windows(2)
        .filter(|w| !w[0].c.is_whitespace() && !w[1].c.is_whitespace() && !w[1].superscript)
        .map(|w| em_gap(&w[0], &w[1]))
        .filter(|g| *g < COLUMN_GAP_MIN)
        .collect()
}

/// Groups a page's visible upright characters by baseline, each group from left to right.
fn rows<'a>(chars: &[Glyph<'a>]) -> Vec<Row<'a>> {
    let usable = |c: &Char| c.upright && !c.hidden && c.size > 0.0;
    let mut flat: Row = chars
        .iter()
        .copied()
        .filter(|c| usable(c) && !c.superscript)
        .collect();
    flat.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut rows: Vec<(f32, Row)> = Vec::new();
    for c in flat {
        match rows.last_mut() {
            Some((y, row))
                if c.y - *y <= 0.15 * row.first().map_or(c.size, |f| f.size.min(c.size)) =>
            {
                row.push(c)
            }
            _ => rows.push((c.y, vec![c])),
        }
    }
    for c in chars.iter().copied().filter(|c| usable(c) && c.superscript) {
        // The neighbour whose line a raised mark belongs to: below it, and nearest sideways.
        let distance = |row: &Row| {
            row.iter()
                .map(|n| (c.x0 - n.x1).max(n.x0 - c.x1).max(0.0))
                .fold(f32::MAX, f32::min)
        };
        let home = rows
            .iter()
            .enumerate()
            .filter(|(_, (y, row))| {
                let size = row.iter().map(|n| n.size).fold(0.0, f32::max);
                *y > c.y && *y - c.y < size
            })
            .map(|(i, (_, row))| (i, distance(row)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match home {
            Some((i, _)) => rows[i].1.push(c),
            None => rows.push((c.y, vec![c])),
        }
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, row) in &mut rows {
        row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    rows.into_iter().map(|(_, r)| r).collect()
}

/// A run of characters without a column gap, with the gap in em before it.
struct Segment<'a> {
    chars: Row<'a>,
    gap: f32,
}

fn is_marker(chars: &[Glyph]) -> bool {
    let t: String = chars.iter().map(|c| c.c).collect();
    let t = t.trim();
    t.chars().count() <= 4
        && (t.chars().all(super::is_bullet)
            || (t.ends_with(['.', ')'])
                && t.trim_end_matches(['.', ')'])
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '(')))
}

/// Splits a row at every gap that could separate columns.
fn split(row: Row<'_>) -> Vec<Segment<'_>> {
    let mut out: Vec<Segment> = Vec::new();
    let mut last: Option<Glyph> = None;
    for c in row {
        let blank = c.c.is_whitespace();
        let gap = last.map_or(0.0, |l| em_gap(&l, &c));
        let resized = last.is_some_and(|l| {
            !c.superscript && !l.superscript && l.size.max(c.size) > SIZE_BREAK * l.size.min(c.size)
        });
        match out.last_mut() {
            Some(s) if blank || (!resized && gap < COLUMN_GAP_MIN) => s.chars.push(c),
            _ => out.push(Segment {
                chars: vec![c],
                gap: if resized { f32::MAX } else { gap },
            }),
        }
        if !blank {
            last = Some(c);
        }
    }
    out
}

/// Joins segments again where the gap was only a loose space: a column gap repeats at the
/// same x on several lines of the page.
fn join_loose<'a>(page: Vec<Vec<Segment<'a>>>) -> Vec<Vec<Row<'a>>> {
    let start = |s: &Segment| {
        s.chars
            .iter()
            .find(|c| !c.c.is_whitespace())
            .map_or(f32::MIN, |c| c.x0)
    };
    let starts: Vec<f32> = page.iter().flatten().map(start).collect();
    page.into_iter()
        .map(|row| {
            let mut out: Vec<Row> = Vec::new();
            for s in row {
                let x = start(&s);
                let repeats = starts.iter().filter(|o| (*o - x).abs() <= SAME_X).count();
                let column = s.gap > COLUMN_GAP_SURE
                    || (s.gap >= COLUMN_GAP_MIN && repeats >= COLUMN_REPEATS);
                match out.last_mut() {
                    Some(p) if !column || (s.gap < f32::MAX && is_marker(p)) => p.extend(s.chars),
                    _ => out.push(s.chars),
                }
            }
            out
        })
        .collect()
}

/// Invisible marks and characters XML cannot hold.
fn dropped(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200d}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}'
    ) || c.is_control()
}

fn line_of(
    page: usize,
    row: &[Glyph],
    usual: &BTreeMap<Style, f32>,
    fonts: &[Font],
) -> Option<Line> {
    let solid: Vec<&Glyph> = row.iter().filter(|c| !c.c.is_whitespace()).collect();
    let (first, last) = (solid.first()?, solid.last()?);
    let gaps = letter_gaps(row);
    let of_line = median(gaps.clone());
    let mut weight: BTreeMap<Style, (usize, f32)> = BTreeMap::new();
    for c in solid.iter().filter(|c| !c.superscript) {
        weight.entry(style_of(c)).or_insert((0, c.y)).0 += 1;
    }
    let (style, y) = weight
        .iter()
        .max_by_key(|(s, (n, _))| (*n, s.font, s.tenths))
        .map_or((style_of(first), first.y), |(s, (_, y))| (*s, *y));
    let of_style = usual.get(&style).copied();
    let letter = if gaps.len() >= MIN_GAPS {
        of_line
    } else {
        of_style.unwrap_or_else(|| of_line.min(0.0))
    };
    let mut pieces: Vec<Piece> = Vec::new();
    let mut prev: Option<&Glyph> = None;
    for c in row {
        if c.c.is_whitespace() || dropped(c.c) {
            if c.c.is_whitespace() {
                space(&mut pieces);
            }
            continue;
        }
        let wide = prev.is_some_and(|p| {
            // The dots of an ellipsis are set apart but stay together; the full stop before it
            // belongs to its word.
            if p.c == '.' && c.c == '.' && !ends_word_with_stop(&pieces) {
                return false;
            }
            let g = em_gap(p, c);
            // A note mark stands off a little from its word.
            g > letter
                + if c.superscript {
                    2.0 * WORD_GAP
                } else {
                    WORD_GAP
                }
        });
        // Some books set no gap between a note mark and the next word.
        let after_mark =
            prev.is_some_and(|p| p.superscript) && !c.superscript && c.c.is_alphanumeric();
        if wide || after_mark {
            space(&mut pieces);
        }
        let f = fonts.get(c.font);
        let piece = Piece {
            text: c.c.to_string(),
            bold: f.and_then(|f| f.bold) == Some(true),
            italic: f.and_then(|f| f.italic) == Some(true),
            sup: c.superscript,
            note: None,
        };
        super::push_piece(&mut pieces, piece);
        prev = Some(c);
    }
    if let Some(p) = pieces.last_mut() {
        p.text.truncate(p.text.trim_end().len());
    }
    let text = text_of(&pieces);
    if text.is_empty() {
        return None;
    }
    Some(Line {
        page,
        x0: first.x0,
        x1: last.x1,
        y,
        size: style.size(),
        font: style.font,
        pieces,
        text,
    })
}

fn ends_word_with_stop(pieces: &[Piece]) -> bool {
    let mut back = pieces.iter().rev().flat_map(|p| p.text.chars().rev());
    back.next() == Some('.')
        && back
            .next()
            .is_some_and(|c| !matches!(c, '.' | ' ' | '“' | '[' | '('))
}

/// One space at the end of the text so far, never two and never at the start.
fn space(pieces: &mut Vec<Piece>) {
    match pieces.last_mut() {
        Some(p) if p.text.ends_with(' ') => {}
        Some(p) if p.sup => pieces.push(Piece::plain(" ")),
        Some(p) => p.text.push(' '),
        None => {}
    }
}

/// A drop cap belongs to the first of the lines beside it.
fn attach_drop_caps(lines: &mut Vec<Line>, body: f32) {
    let mut i = 0;
    while i < lines.len() {
        let cap = &lines[i];
        let is_cap = cap.size > SIZE_BREAK * body
            && cap.text.chars().count() == 1
            && cap.text.chars().all(char::is_uppercase);
        let target = is_cap
            .then(|| {
                lines.iter().position(|l| {
                    l.size < cap.size / SIZE_BREAK
                        && l.y > cap.y - cap.size
                        && l.y <= cap.y + 1.0
                        && l.x0 > cap.x0
                        && l.x0 - cap.x1 < l.size
                })
            })
            .flatten();
        let Some(t) = target else {
            i += 1;
            continue;
        };
        let cap = lines.remove(i);
        let t = if t > i { t - 1 } else { t };
        let line = &mut lines[t];
        if let Some(p) = line.pieces.first_mut() {
            p.text.insert_str(0, &cap.text);
        }
        line.text.insert_str(0, &cap.text);
        line.x0 = cap.x0;
    }
}

/// The lines of every page, top to bottom and left to right.
pub(super) fn read(doc: &Document) -> Vec<Vec<Line>> {
    let mut sizes: BTreeMap<i32, usize> = BTreeMap::new();
    for c in doc.pages.iter().flat_map(|p| &p.chars) {
        *sizes.entry(style_of(c).tenths).or_default() += 1;
    }
    let usual_size = super::learn::mode(&sizes).map_or(10.0, |s| s as f32 / 10.0);
    let pages: Vec<Vec<Vec<Row>>> = doc
        .pages
        .iter()
        .map(|p| {
            let glyphs = classify(&p.chars, usual_size);
            join_loose(rows(&glyphs).into_iter().map(split).collect())
        })
        .collect();
    let mut by_style: BTreeMap<Style, Vec<f32>> = BTreeMap::new();
    for row in pages.iter().flatten().flatten() {
        if let Some(c) = row.iter().find(|c| !c.c.is_whitespace()) {
            by_style
                .entry(style_of(c))
                .or_default()
                .extend(letter_gaps(row));
        }
    }
    let usual: BTreeMap<Style, f32> = by_style
        .into_iter()
        .filter(|(_, v)| v.len() >= MIN_GAPS)
        .map(|(k, v)| (k, median(v)))
        .collect();
    let mut out: Vec<Vec<Line>> = pages
        .iter()
        .enumerate()
        .map(|(n, rows)| {
            rows.iter()
                .flatten()
                .filter_map(|r| line_of(n, r, &usual, &doc.fonts))
                .collect()
        })
        .collect();
    let body = super::learn::body_style(&out).size();
    for p in &mut out {
        attach_drop_caps(p, body);
    }
    out
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::common::{one_font, HELV};
    use super::*;
    use crate::pdf::{open, read};

    #[test]
    fn superscripts_beside_a_word_at_line_start_and_in_runs() {
        let d = read(
            &open(one_font(
                HELV,
                b"BT /F1 12 Tf 72 700 Td (word) Tj /F1 7 Tf 5 Ts (123) Tj 0 Ts /F1 12 Tf ( next) Tj ET \
                  BT /F1 7 Tf 72 665 Td (2) Tj ET BT /F1 12 Tf 77 660 Td (Note text) Tj ET \
                  BT /F1 12 Tf 72 600 Td (Under) Tj /F1 7 Tf -3 Ts (9) Tj ET \
                  BT /F1 7 Tf 72 534 Td (a small line of its own) Tj ET \
                  BT /F1 12 Tf 72 520 Td (a large line under it) Tj ET",
            ))
            .expect("readable PDF"),
        );
        let sup: String = classify(&d.pages[0].chars, 12.0)
            .iter()
            .filter(|c| c.superscript)
            .map(|c| c.c)
            .collect();
        assert_eq!(sup, "1232");
    }
}
