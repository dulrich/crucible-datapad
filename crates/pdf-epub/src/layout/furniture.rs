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

/// The baseline in whole points.
fn row(l: &Line) -> i32 {
    l.y.round() as i32
}

/// A style at its baseline: headers keep both.
fn place(l: &Line) -> (Style, i32) {
    (l.style(), row(l))
}

/// The pattern of a text in its font.
fn wording(l: &Line) -> (String, usize) {
    (pattern(&l.text), l.font)
}

/// What a page number keeps from page to page: its distance to the page index. Section numerals
/// do not keep it.
fn offset(l: &Line) -> Option<Number> {
    number(&l.text).map(|n| match n {
        Number::Arabic(v) => Number::Arabic(l.page as i64 - v),
        Number::Roman(v) => Number::Roman(l.page as i64 - v),
    })
}

/// Where furniture can stand on one page: on the two outermost rows at the top and the bottom,
/// inside the zones at the edge.
struct Edge {
    rows: BTreeSet<i32>,
    top: f32,
    bottom: f32,
}

impl Edge {
    fn holds(&self, l: &Line) -> bool {
        self.rows.contains(&row(l)) && (l.y < self.top || l.y > self.bottom)
    }
}

/// The edges of every page. A zone ends at the edge of the paper, or at the edge of the text when
/// the book has wide margins.
fn edges(pages: &[Vec<Line>], doc: &Document, body: f32) -> Vec<Edge> {
    let sorted = |line: fn(&[Line]) -> Option<&Line>| {
        let mut ys: Vec<f32> = pages.iter().filter_map(|p| line(p)).map(|l| l.y).collect();
        ys.sort_by(f32::total_cmp);
        ys
    };
    let (first, last) = (sorted(<[Line]>::first), sorted(<[Line]>::last));
    let text_top = first.get(first.len() / 10).copied().unwrap_or(0.0);
    let text_bottom = last.get(last.len() * 9 / 10).copied();
    pages
        .iter()
        .zip(&doc.pages)
        .map(|(page, d)| {
            let rows: BTreeSet<i32> = page.iter().map(row).collect();
            let outer = rows.iter().take(2).chain(rows.iter().rev().take(2));
            Edge {
                rows: outer.copied().collect(),
                top: (EDGE * d.height).max(text_top + body),
                bottom: ((1.0 - EDGE) * d.height).min(text_bottom.unwrap_or(d.height) - body),
            }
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

/// What the lines at the page edges have in common over the whole book.
struct Stats<'a> {
    doc: &'a Document,
    learned: &'a Learned,
    edges: Vec<Edge>,
    /// Numbers at the edges by their offset.
    offsets: BTreeMap<Number, usize>,
    /// Styles of the numbers that agree often enough.
    number_styles: BTreeSet<Style>,
    /// Texts at the edges by their pattern.
    patterns: BTreeMap<String, usize>,
    /// How often a wording stands at the edges, and inside the pages.
    places: BTreeMap<(String, usize), (usize, usize)>,
    /// Places of the numbers and the repeated texts.
    headers: BTreeMap<(Style, i32), usize>,
}

impl<'a> Stats<'a> {
    fn new(pages: &[Vec<Line>], doc: &'a Document, learned: &'a Learned) -> Self {
        let mut s = Stats {
            doc,
            learned,
            edges: edges(pages, doc, learned.body),
            offsets: BTreeMap::new(),
            number_styles: BTreeSet::new(),
            patterns: BTreeMap::new(),
            places: BTreeMap::new(),
            headers: BTreeMap::new(),
        };
        let (outer, inner): (Vec<&Line>, Vec<&Line>) =
            pages.iter().flatten().partition(|l| s.at_edge(l));
        for l in &outer {
            *s.patterns.entry(pattern(&l.text)).or_default() += 1;
            s.places.entry(wording(l)).or_default().0 += 1;
            if let Some(o) = offset(l) {
                *s.offsets.entry(o).or_default() += 1;
            }
        }
        for l in inner {
            s.places.entry(wording(l)).or_default().1 += 1;
        }
        // Each step builds on the one before.
        s.number_styles = outer
            .iter()
            .filter(|l| s.agreeing(l) >= REPEATS)
            .map(|l| l.style())
            .collect();
        let mut headers = BTreeMap::new();
        for l in outer
            .iter()
            .filter(|l| s.is_page_number(l) || s.is_repeated(l))
        {
            *headers.entry(place(l)).or_default() += 1;
        }
        s.headers = headers;
        s
    }

    fn at_edge(&self, l: &Line) -> bool {
        self.edges.get(l.page).is_some_and(|e| e.holds(l))
    }

    /// Numbers at the edges that count on with this one.
    fn agreeing(&self, l: &Line) -> usize {
        offset(l).map_or(0, |o| self.offsets.get(&o).copied().unwrap_or(0))
    }

    /// The few roman numbers of a preface count when they look like the other page numbers.
    fn is_page_number(&self, l: &Line) -> bool {
        let n = self.agreeing(l);
        n >= REPEATS || (n + 1 == REPEATS && self.number_styles.contains(&l.style()))
    }

    /// A line that stands inside the pages as often as at their edges, in the same font, is text
    /// that happens to open or close some pages: the dates of a diary, a heading of every chapter.
    fn is_text(&self, l: &Line) -> bool {
        let inside = || {
            let place = self.places.get(&wording(l));
            place.is_some_and(|(outer, inner)| inner >= outer)
        };
        is_note(&l.text) || (l.text.contains(char::is_alphanumeric) && inside())
    }

    fn is_repeated(&self, l: &Line) -> bool {
        let times = || self.patterns.get(&pattern(&l.text)).copied();
        number(&l.text).is_none() && times().unwrap_or(0) >= REPEATS && !self.is_text(l)
    }

    /// A header that changes too often to repeat, in the style and at the height of the others.
    fn is_styled_as_header(&self, l: &Line) -> bool {
        let (body, needed) = (self.learned.body, REPEATS.max(self.edges.len() / 50));
        number(&l.text).is_none()
            && self.headers.get(&place(l)).copied().unwrap_or(0) >= needed
            && l.size < 1.3 * body
            && ((l.size - body).abs() > 0.05
                || family(&self.doc.fonts, l.font) != self.learned.family)
    }

    fn why(&self, l: &Line) -> Option<Why> {
        let at_edge = self.at_edge(l);
        RULES
            .iter()
            .find(|r| (at_edge || r.place == Place::Anywhere) && (r.holds)(self, l))
            .map(|r| r.why)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Edge,
    Anywhere,
}

struct Rule {
    place: Place,
    why: Why,
    holds: fn(&Stats, &Line) -> bool,
}

/// What furniture is. The first rule that holds gives the reason.
const RULES: [Rule; 4] = [
    Rule {
        place: Place::Edge,
        why: Why::PageNumber,
        holds: |s, l| s.is_page_number(l),
    },
    Rule {
        place: Place::Edge,
        why: Why::Header,
        holds: |s, l| s.is_repeated(l),
    },
    Rule {
        place: Place::Edge,
        why: Why::Header,
        holds: |s, l| s.is_styled_as_header(l),
    },
    Rule {
        place: Place::Anywhere,
        why: Why::BlankNotice,
        holds: |_, l| is_blank_notice(&l.text),
    },
];

/// Takes the lines out for which `why` has a reason, and lists them in `facts`.
fn take(pages: &mut [Vec<Line>], facts: &mut Facts, why: impl Fn(&Line) -> Option<Why>) {
    for page in pages {
        page.retain(|l| {
            let why = why(l);
            facts.removed.extend(why.map(|why| Removed {
                page: l.page,
                text: l.text.clone(),
                why,
            }));
            why.is_none()
        });
    }
}

/// Takes the drawings and the furniture out of `pages` and lists them in `facts`.
pub(super) fn remove(
    pages: &mut [Vec<Line>],
    doc: &Document,
    learned: &Learned,
    facts: &mut Facts,
) {
    // The edges are those of the page as printed, with its drawings.
    let stats = Stats::new(pages, doc, learned);
    take(pages, facts, |l| is_drawing(l).then_some(Why::Drawing));
    take(pages, facts, |l| stats.why(l));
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
