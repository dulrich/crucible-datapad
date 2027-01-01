//! Running headers, page numbers, blank-page notices and drawings made with a symbol font.

use super::{family, marker, Facts, Learned, Line, Removed, Style, Why};
use crate::Document;
use std::collections::{BTreeMap, BTreeSet};

/// Share of the page height at the top and the bottom where furniture stands.
const EDGE: f32 = 0.14;
/// Pages that must agree before a number, a text or a style counts as furniture.
const REPEATS: usize = 3;
/// Width, in type sizes, that no letter or digit reaches; an em dash has 1.
const WIDEST: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Number {
    Arabic(i64),
    Roman(i64),
}

pub(super) fn roman(t: &str) -> Option<i64> {
    let digit = |c: char| {
        Some(match c.to_ascii_lowercase() {
            'i' => 1,
            'v' => 5,
            'x' => 10,
            'l' => 50,
            'c' => 100,
            _ => return None,
        })
    };
    if t.is_empty() || t.len() > 8 {
        return None;
    }
    let v: Vec<i64> = t.chars().map(digit).collect::<Option<_>>()?;
    Some(
        v.iter()
            .enumerate()
            .map(|(i, x)| {
                if v.get(i + 1).is_some_and(|y| x < y) {
                    -x
                } else {
                    *x
                }
            })
            .sum(),
    )
}

/// A line that is only a page number: `12`, `- xii -`, `Page 3 of 20`.
fn number(text: &str) -> Option<Number> {
    let t = text
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let t = t.strip_prefix("page ").unwrap_or(&t);
    let t = t.split_once(" of ").map_or(t, |(n, _)| n);
    let t = t.split_once('/').map_or(t, |(n, _)| n).trim();
    if !t.is_empty() && t.len() <= 4 && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse().ok().map(Number::Arabic);
    }
    roman(t).map(Number::Roman)
}

/// The text with every number replaced, so that `Page 7` and `Page 8` are the same.
fn pattern(text: &str) -> String {
    let mut out = String::new();
    for c in text.trim().to_lowercase().chars() {
        match c {
            c if c.is_ascii_digit() => {
                if !out.ends_with('#') {
                    out.push('#');
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn is_blank_notice(text: &str) -> bool {
    let t = text.to_lowercase();
    t.len() < 70 && t.contains("page") && t.contains("blank") && t.contains("intentionally")
}

/// A style at its baseline: headers keep both.
fn place(l: &Line) -> (Style, i32) {
    (l.style(), l.y.round() as i32)
}

/// The zones at the top and the bottom of the page where furniture stands: the edge of the
/// paper, or the edge of the text when the book has wide margins.
fn zones(pages: &[Vec<Line>], height: f32, body: f32) -> (f32, f32) {
    let edge = |last: bool| {
        let mut ys: Vec<f32> = pages
            .iter()
            .filter_map(|p| if last { p.last() } else { p.first() })
            .map(|l| l.y)
            .collect();
        ys.sort_by(f32::total_cmp);
        let at = if last {
            ys.len() * 9 / 10
        } else {
            ys.len() / 10
        };
        ys.get(at).copied()
    };
    (
        (EDGE * height).max(edge(false).unwrap_or(0.0) + body),
        ((1.0 - EDGE) * height).min(edge(true).unwrap_or(height) - body),
    )
}

/// Indices of the two outermost rows at the top and the bottom of a page.
fn edge_lines(page: &[Line], (top, bottom): (f32, f32)) -> Vec<usize> {
    let rows: BTreeSet<i32> = page.iter().map(|l| l.y.round() as i32).collect();
    let outer: BTreeSet<i32> = rows
        .iter()
        .take(2)
        .chain(rows.iter().rev().take(2))
        .copied()
        .collect();
    (0..page.len())
        .filter(|&i| {
            let y = page[i].y;
            outer.contains(&(y.round() as i32)) && (y < top || y > bottom)
        })
        .collect()
}

/// A footnote with its mark: `*This letter was not sent.`
fn is_note(text: &str) -> bool {
    // The asterisk operator marks no note here.
    let rest = text.trim_start_matches(|c| c != '∗' && marker::symbol(c).is_some());
    rest.len() < text.len() && rest.starts_with(char::is_alphabetic)
}

/// Only a character alone on its line: the width of a longer line includes its spacing.
fn is_drawing(l: &Line) -> bool {
    let mut chars = l.text.trim().chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphanumeric())
        && l.x1 - l.x0 > WIDEST * l.size
}

/// Takes the furniture out of `pages` and lists it in `facts`.
pub(super) fn remove(
    pages: &mut [Vec<Line>],
    doc: &Document,
    learned: &Learned,
    facts: &mut Facts,
) {
    let all: &[Vec<Line>] = pages;
    let edges: Vec<Vec<usize>> = pages
        .iter()
        .zip(&doc.pages)
        .map(|(p, d)| edge_lines(p, zones(all, d.height, learned.body)))
        .collect();
    let at_edge = || {
        edges
            .iter()
            .zip(pages.iter())
            .flat_map(|(e, p)| e.iter().map(move |&i| &p[i]))
    };
    // Page numbers keep their distance to the page index; section numerals do not.
    let offset = |l: &Line| {
        number(&l.text).map(|n| match n {
            Number::Arabic(v) => Number::Arabic(l.page as i64 - v),
            Number::Roman(v) => Number::Roman(l.page as i64 - v),
        })
    };
    let mut offsets: BTreeMap<Number, usize> = BTreeMap::new();
    let mut patterns: BTreeMap<String, usize> = BTreeMap::new();
    for l in at_edge() {
        *patterns.entry(pattern(&l.text)).or_default() += 1;
        if let Some(o) = offset(l) {
            *offsets.entry(o).or_default() += 1;
        }
    }
    let agree = |l: &Line| offset(l).map_or(0, |o| offsets.get(&o).copied().unwrap_or(0));
    let sure: BTreeSet<Style> = at_edge()
        .filter(|l| agree(l) >= REPEATS)
        .map(Line::style)
        .collect();
    // The few roman numbers of a preface count when they look like the other page numbers.
    let is_number =
        |l: &Line| agree(l) >= REPEATS || (agree(l) + 1 == REPEATS && sure.contains(&l.style()));
    // A line that stands inside the pages as often as at their edges, in the same font, is text
    // that happens to open or close some pages: the dates of a diary, a heading of every chapter.
    let kind = |l: &Line| (pattern(&l.text), l.font);
    let mut places: BTreeMap<_, (usize, usize)> = BTreeMap::new();
    for (page, edge) in pages.iter().zip(&edges) {
        for (i, l) in page.iter().enumerate() {
            let (outer, inner) = places.entry(kind(l)).or_default();
            *(if edge.contains(&i) { outer } else { inner }) += 1;
        }
    }
    let is_text = |l: &Line| {
        is_note(&l.text)
            || places
                .get(&kind(l))
                .is_some_and(|(outer, inner)| inner >= outer)
                && l.text.contains(char::is_alphanumeric)
    };
    let repeats = |l: &Line| {
        number(&l.text).is_none()
            && patterns.get(&pattern(&l.text)).copied().unwrap_or(0) >= REPEATS
            && !is_text(l)
    };
    let mut styles: BTreeMap<(Style, i32), usize> = BTreeMap::new();
    for l in at_edge().filter(|l| is_number(l) || repeats(l)) {
        *styles.entry(place(l)).or_default() += 1;
    }
    let needed = REPEATS.max(pages.len() / 50);
    let in_header_style = |l: &Line| {
        styles.get(&place(l)).copied().unwrap_or(0) >= needed
            && l.size < 1.3 * learned.body
            && ((l.size - learned.body).abs() > 0.05
                || family(&doc.fonts, l.font) != learned.family)
    };
    let mut out: Vec<BTreeMap<usize, Why>> = Vec::new();
    for (page, edge) in pages.iter().zip(&edges) {
        let mut gone: BTreeMap<usize, Why> = BTreeMap::new();
        for (i, l) in page.iter().enumerate() {
            if is_blank_notice(&l.text) {
                gone.insert(i, Why::BlankNotice);
            } else if is_drawing(l) {
                gone.insert(i, Why::Drawing);
            }
        }
        for &i in edge {
            let l = &page[i];
            if gone.get(&i) == Some(&Why::Drawing) {
                continue;
            }
            if is_number(l) {
                gone.insert(i, Why::PageNumber);
            } else if repeats(l) || (number(&l.text).is_none() && in_header_style(l)) {
                gone.insert(i, Why::Header);
            }
        }
        out.push(gone);
    }
    for (page, gone) in pages.iter_mut().zip(out) {
        let mut i = 0;
        page.retain(|l| {
            let why = gone.get(&i).copied();
            i += 1;
            if let Some(why) = why {
                facts.removed.push(Removed {
                    page: l.page,
                    text: l.text.clone(),
                    why,
                });
            }
            why.is_none()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_patterns() {
        assert!(number("- xii -") == Some(Number::Roman(12)));
        assert!(number("Page 3 of 20") == Some(Number::Arabic(3)));
        assert!(number("Chapter 3").is_none());
        assert_eq!(pattern("Page 12 of 30"), "page # of #");
        assert_eq!(roman("xiv"), Some(14));
        assert!(is_note("*This letter was not sent."));
        assert!(!is_note("* 12 *") && !is_note("* * *") && !is_note("A Header"));
    }
}
