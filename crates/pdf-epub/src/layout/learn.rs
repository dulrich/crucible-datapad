//! Facts about the book's design, learned from the book.

use super::Line;
use crate::{Document, Font};
use std::collections::BTreeMap;

/// Type this much larger than the body is a heading or a title.
const LARGE: f32 = 1.18;
/// A line that starts further in than this, in em, is indented.
pub(super) const INDENT: f32 = 0.6;

/// Size and font of text. The size comes first: among styles, the larger type is the greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Style {
    /// In tenths of a point, so that sizes compare and count.
    pub tenths: i32,
    pub font: usize,
}

impl Style {
    pub fn new(size: f32, font: usize) -> Self {
        Style {
            tenths: tenths(size),
            font,
        }
    }

    pub fn size(self) -> f32 {
        self.tenths as f32 / 10.0
    }
}

pub(super) struct Learned {
    pub body: f32,
    pub family: String,
    pub body_bold: bool,
    /// Left and right text edge of even and odd page indices.
    margins: [(f32, f32); 2],
    leading: BTreeMap<i32, f32>,
    /// Paragraphs start with an indent rather than after a blank line.
    pub indented: bool,
    /// Characters per font family, and in total.
    family_chars: BTreeMap<String, usize>,
    total_chars: usize,
}

fn tenths(size: f32) -> i32 {
    (size * 10.0).round() as i32
}

/// The most frequent value; the smallest of equals.
pub(super) fn mode<K: Ord + Copy>(count: &BTreeMap<K, usize>) -> Option<K> {
    let top = count.values().max()?;
    count.iter().find(|(_, n)| *n == top).map(|(k, _)| *k)
}

/// The style of most of the text.
pub(super) fn body_style(pages: &[Vec<Line>]) -> Style {
    let mut n: BTreeMap<Style, usize> = BTreeMap::new();
    for l in pages.iter().flatten() {
        *n.entry(l.style()).or_default() += l.text.chars().count();
    }
    mode(&n).unwrap_or(Style::new(10.0, 0))
}

pub(super) fn family(fonts: &[Font], font: usize) -> &str {
    fonts
        .get(font)
        .map_or("", |f| f.name.split(['-', ',']).next().unwrap_or(""))
}

impl Learned {
    pub fn new(pages: &[Vec<Line>], doc: &Document) -> Self {
        let style = body_style(pages);
        let (body, font) = (style.size(), style.font);
        let mut family_chars: BTreeMap<String, usize> = BTreeMap::new();
        let mut leading: BTreeMap<i32, BTreeMap<i32, usize>> = BTreeMap::new();
        let mut edges = [
            (BTreeMap::new(), BTreeMap::new()),
            (BTreeMap::new(), BTreeMap::new()),
        ];
        for (i, page) in pages.iter().enumerate() {
            for l in page {
                *family_chars
                    .entry(family(&doc.fonts, l.font).to_owned())
                    .or_default() += l.text.chars().count();
                if tenths(l.size) == tenths(body) {
                    let (left, right) = &mut edges[i % 2];
                    *left.entry(l.x0.round() as i32).or_insert(0usize) += 1;
                    *right.entry(l.x1.round() as i32).or_insert(0usize) += 1;
                }
            }
            for w in page.windows(2) {
                let d = w[1].y - w[0].y;
                if tenths(w[0].size) == tenths(w[1].size)
                    && d > 0.5 * w[0].size
                    && d < 3.0 * w[0].size
                {
                    *leading
                        .entry(tenths(w[0].size))
                        .or_default()
                        .entry(tenths(d))
                        .or_insert(0) += 1;
                }
            }
        }
        let edge = |n: usize| {
            let (l, r) = &edges[n];
            Some((mode(l)? as f32, mode(r)? as f32))
        };
        let (even, odd) = (edge(0), edge(1));
        let any = even.or(odd).unwrap_or((0.0, 400.0));
        let mut learned = Learned {
            body,
            family: family(&doc.fonts, font).to_owned(),
            body_bold: doc.fonts.get(font).and_then(|f| f.bold) == Some(true),
            margins: [even.unwrap_or(any), odd.unwrap_or(any)],
            leading: leading
                .into_iter()
                .filter_map(|(s, n)| Some((s, mode(&n)? as f32 / 10.0)))
                .collect(),
            indented: false,
            total_chars: family_chars.values().sum(),
            family_chars,
        };
        let indents = pages
            .iter()
            .flatten()
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| {
                let (ml, _) = learned.margins(w[0].page);
                let step = w[0].x0 - ml;
                w[0].page == w[1].page
                    && tenths(w[0].size) == tenths(body)
                    && step > INDENT * body
                    && step < 4.0 * body
                    && (w[1].x0 - ml).abs() < 0.3 * body
                    && w[1].y - w[0].y < 1.3 * learned.leading(body)
            })
            .count();
        learned.indented = indents * 3 >= pages.len();
        learned
    }

    pub fn margins(&self, page: usize) -> (f32, f32) {
        self.margins[page % 2]
    }

    /// The size from which type is large beside the text.
    pub fn large(&self) -> f32 {
        LARGE * self.body
    }

    /// The same step once more: the number over a title.
    pub fn very_large(&self) -> f32 {
        LARGE * LARGE * self.body
    }

    /// Usual distance between two lines of this size.
    pub fn leading(&self, size: f32) -> f32 {
        self.leading
            .get(&tenths(size))
            .copied()
            .unwrap_or(size * 1.25)
    }

    /// Whether the family is used for little of the text, as a heading font is.
    pub fn is_rare(&self, family: &str) -> bool {
        self.family_chars.get(family).copied().unwrap_or(0) * 20 < self.total_chars
    }
}
