//! The guard against silent text loss: compares the letters and digits of the PDF with those of
//! the finished EPUB. It sees only the reader's characters and the EPUB's bytes, never the
//! layout's own view; what the layout declares is used only to explain a difference, and hides
//! no more than the declared text.
//!
//! Letters are compared without their case: only contents titles can differ from the print in
//! case, and no rule changes the case of text.

mod align;
mod epub_text;

use crate::{excerpt, Char, Document};
use std::collections::BTreeMap;

/// Text the layout says it removed, moved or added; page indices, both ends included.
#[derive(Debug, Clone)]
pub struct Declared {
    pub first: usize,
    pub last: usize,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Claims {
    pub removed: Vec<Declared>,
    pub moved: Vec<Declared>,
    /// Contents titles that are not printed at their place.
    pub added: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stretch {
    /// In the PDF; for added text the page of the text before it.
    pub page: usize,
    /// Letters and digits.
    pub letters: usize,
    pub excerpt: String,
}

/// Everything here is unexplained, except `hidden`.
#[derive(Debug, Clone, Default)]
pub struct Comparison {
    pub letters: usize,
    pub lost: Vec<Stretch>,
    pub added: Vec<Stretch>,
    pub moved: Vec<Stretch>,
    /// Invisible or turned text, which is never converted.
    pub hidden: Vec<Stretch>,
    /// Page, kind of mark, number of marks that are gone although the text around them is there.
    pub marks: Vec<(usize, &'static str, u32)>,
}

const EXCERPT: usize = 70;

/// Marks counted beside the letters.
const KINDS: [&str; 3] = ["sentence marks", "quotation marks", "unreadable characters"];

fn kind(c: char) -> Option<usize> {
    match c {
        '.' | '!' | '?' | '…' | ';' | ':' => Some(0),
        '“' | '”' | '"' | '„' | '«' | '»' => Some(1),
        '\u{fffd}' => Some(2),
        _ => None,
    }
}

/// Folded letters with, for each, its place in `raw` and the marks that belong to it.
#[derive(Default)]
struct Text {
    raw: Vec<char>,
    letters: Vec<char>,
    at: Vec<usize>,
    page: Vec<usize>,
    marks: Vec<[u32; 3]>,
}

impl Text {
    fn push(&mut self, c: char, page: usize) {
        self.raw.push(c);
        if c.is_alphanumeric() {
            for l in c.to_lowercase().filter(|l| l.is_alphanumeric()) {
                self.letters.push(l);
                self.at.push(self.raw.len() - 1);
                self.page.push(page);
            }
        }
    }

    /// Gives every mark to the letter before it, an opening mark to the letter after it.
    fn count_marks(&mut self) {
        self.marks = vec![[0; 3]; self.letters.len()];
        for (i, c) in self.raw.iter().enumerate() {
            let Some(k) = kind(*c) else {
                continue;
            };
            let after = self.at.partition_point(|a| *a < i);
            let next = self.raw.get(i + 1).is_some_and(|n| n.is_alphanumeric());
            let previous = i
                .checked_sub(1)
                .and_then(|p| self.raw.get(p))
                .is_some_and(|p| !p.is_whitespace());
            let owner = if k == 1 && next && !previous || matches!(c, '“' | '„' | '«') {
                after
            } else {
                match after.checked_sub(1) {
                    Some(o) => o,
                    None => continue,
                }
            };
            if let Some(m) = self.marks.get_mut(owner) {
                m[k] += 1;
            }
        }
    }

    fn stretch(&self, from: usize, to: usize) -> Stretch {
        let raw = match (
            self.at.get(from),
            to.checked_sub(1).and_then(|t| self.at.get(t)),
        ) {
            (Some(a), Some(b)) => self.raw.get(*a..=*b).unwrap_or(&[]),
            _ => &[],
        };
        let head: String = raw.iter().take(4 * EXCERPT).collect();
        Stretch {
            page: self.page.get(from).copied().unwrap_or(0),
            letters: to - from,
            excerpt: excerpt(&head, EXCERPT),
        }
    }
}

// ---- the PDF side

/// Characters drawn one after another on one line.
type Run<'a> = Vec<&'a Char>;

fn runs<'a>(chars: impl Iterator<Item = &'a Char>) -> Vec<Run<'a>> {
    let mut out: Vec<Run> = Vec::new();
    for c in chars {
        let same = out.last().and_then(|r| r.last()).is_some_and(|p| {
            let size = p.size.max(c.size).max(1.0);
            (p.y - c.y).abs() < 0.6 * size && c.x0 > p.x0 - 0.5 * size && c.x0 - p.x1 < 3.0 * size
        });
        match out.last_mut() {
            Some(r) if same => r.push(c),
            _ => out.push(vec![c]),
        }
    }
    out
}

fn folded(runs: &[&Run]) -> String {
    runs.iter()
        .flat_map(|r| r.iter())
        .filter(|c| c.c.is_alphanumeric())
        .flat_map(|c| c.c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// How many line changes of this order also occur in the EPUB.
fn agreement(order: &[&Run], epub: &BTreeMap<[char; JOINT], u32>) -> usize {
    let mut ends: Vec<usize> = Vec::new();
    let mut all: Vec<char> = Vec::new();
    for r in order {
        all.extend(folded(&[*r]).chars());
        ends.push(all.len());
    }
    ends.iter()
        .filter(|e| {
            let from = e.saturating_sub(JOINT / 2);
            all.get(from..from + JOINT)
                .and_then(|w| <[char; JOINT]>::try_from(w).ok())
                .is_some_and(|w| epub.contains_key(&w))
        })
        .count()
}
const JOINT: usize = 10;

/// A PDF may draw a page in any order, so the page is read as drawn or from top to bottom,
/// whichever the EPUB follows more closely.
fn pdf_text(doc: &Document, epub: &Text) -> (Text, Vec<Stretch>) {
    let mut joints: BTreeMap<[char; JOINT], u32> = BTreeMap::new();
    for w in epub.letters.windows(JOINT) {
        if let Ok(w) = <[char; JOINT]>::try_from(w) {
            *joints.entry(w).or_default() += 1;
        }
    }
    let (mut text, mut hidden) = (Text::default(), Vec::new());
    for (n, page) in doc.pages.iter().enumerate() {
        let (seen, unseen): (Vec<&Char>, Vec<&Char>) =
            page.chars.iter().partition(|c| c.upright && !c.hidden);
        let runs = runs(seen.into_iter());
        let drawn: Vec<&Run> = runs.iter().collect();
        let mut sorted = drawn.clone();
        sorted.sort_by(|a, b| {
            let (a, b) = (a[0], b[0]);
            (a.y.round(), a.x0)
                .partial_cmp(&(b.y.round(), b.x0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let better = agreement(&sorted, &joints) > agreement(&drawn, &joints);
        for r in if better { sorted } else { drawn } {
            for c in r {
                text.push(c.c, n);
            }
            text.raw.push(' ');
        }
        let t: String = unseen.iter().map(|c| c.c).collect();
        let letters = t.chars().filter(|c| c.is_alphanumeric()).count();
        if letters > 0 {
            hidden.push(Stretch {
                page: n,
                letters,
                excerpt: excerpt(&t, EXCERPT),
            });
        }
    }
    text.count_marks();
    (text, hidden)
}

// ---- explaining

/// Declared texts that are used up as they explain a difference.
struct Stock {
    texts: Vec<(usize, usize, Vec<char>)>,
}

fn find(hay: &[char], needle: &[char]) -> Option<usize> {
    (!needle.is_empty() && needle.len() <= hay.len())
        .then(|| hay.windows(needle.len()).position(|w| w == needle))?
}

/// Declared texts below this length explain only the start or the end of a stretch.
const SHORT: usize = 5;

impl Stock {
    fn new<'a>(texts: impl Iterator<Item = (usize, usize, &'a str)>) -> Self {
        let texts: Vec<(usize, usize, Vec<char>)> = texts
            .map(|(f, l, t)| {
                let t = t
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .filter(|c| c.is_alphanumeric())
                    .collect();
                (f, l, t)
            })
            .collect();
        Stock { texts }
    }

    fn of_pages(&self, first: usize, last: usize) -> Stock {
        let texts = self
            .texts
            .iter()
            .filter(|(f, l, t)| *f <= last && first <= *l && !t.is_empty());
        Stock {
            texts: texts.cloned().collect(),
        }
    }

    fn on_page(&self, page: usize) -> impl Iterator<Item = usize> + '_ {
        self.texts
            .iter()
            .enumerate()
            .filter(move |(_, (f, l, t))| *f <= page && page <= *l && !t.is_empty())
            .map(|(i, _)| i)
    }

    /// Uses up the part of a declared text that equals `s` as a whole.
    fn holds(&mut self, s: &[char], page: usize) -> bool {
        // The closest fit, so that a short stretch does not break up a longer declared line.
        let hit = self
            .on_page(page)
            .filter_map(|i| Some((i, find(&self.texts[i].2, s)?)))
            .min_by_key(|(i, _)| self.texts[*i].2.len());
        let Some((i, at)) = hit else {
            return false;
        };
        let (f, l, t) = self.texts[i].clone();
        self.texts[i].2 = t[..at].to_vec();
        self.texts.push((f, l, t[at + s.len()..].to_vec()));
        true
    }

    /// Marks the letters of `s` that declared texts account for.
    fn explain(&mut self, s: &[char], page: usize) -> Vec<bool> {
        let mut done = vec![false; s.len()];
        let mut from = 0;
        while from < s.len() {
            let n = s.len()
                - from
                - done[from..]
                    .iter()
                    .position(|d| *d)
                    .map_or(0, |p| s.len() - from - p);
            if n == 0 {
                from += 1;
                continue;
            }
            let part = &s[from..from + n];
            if self.holds(part, page) {
                done[from..from + n].fill(true);
                continue;
            }
            // A page number must not explain a digit in the middle of a lost sentence.
            let inside = self.on_page(page).filter_map(|i| {
                let t = &self.texts[i].2;
                if t.len() >= SHORT {
                    Some((i, find(part, t)?))
                } else if part.starts_with(t) {
                    Some((i, 0))
                } else {
                    part.ends_with(t).then(|| (i, part.len() - t.len()))
                }
            });
            // Whole lines from the start on, so that equal words across two lines are not taken
            // for a line of their own.
            let inside = inside
                .max_by_key(|(i, at)| (*at == 0, self.texts[*i].2.len(), std::cmp::Reverse(*i)));
            match inside {
                Some((i, at)) => {
                    let len = self.texts[i].2.len();
                    done[from + at..from + at + len].fill(true);
                    self.texts[i].2.clear();
                }
                None => from += n,
            }
        }
        done
    }
}

/// Splits a range where the page changes.
fn by_page(t: &Text, from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut a = from;
    while a < to {
        let n = t.page[a..to]
            .iter()
            .take_while(|p| **p == t.page[a])
            .count();
        out.push((a, a + n));
        a += n;
    }
    out
}

/// The same difference can be read a few letters earlier or later ("the| the" or "| the the").
/// Returns the reading of which declared text explains the most letters.
fn slide(
    t: &[char],
    (from, to): (usize, usize),
    limit: (usize, usize),
    explained: impl Fn(usize, usize) -> usize,
) -> (usize, usize) {
    let mut best = (explained(from, to), (from, to));
    let mut full = |a: usize, b: usize| {
        let n = explained(a, b);
        if n > best.0 {
            best = (n, (a, b));
        }
        best.0 == b - a
    };
    let (mut a, mut b) = (from, to);
    let mut done = full(a, b);
    while !done && a > limit.0 && t[a - 1] == t[b - 1] {
        (a, b) = (a - 1, b - 1);
        done = full(a, b);
    }
    let (mut a, mut b) = (from, to);
    while !done && b < limit.1 && t[a] == t[b] {
        (a, b) = (a + 1, b + 1);
        done = full(a, b);
    }
    best.1
}

/// Stretches of `free` that declared text does not explain.
fn unexplained(t: &Text, free: &[(usize, usize)], stock: &mut Stock) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (n, &(from, to)) in free.iter().enumerate() {
        let limit = (
            n.checked_sub(1).map_or(0, |p| free[p].1),
            free.get(n + 1).map_or(t.letters.len(), |f| f.0),
        );
        let explained = |a: usize, b: usize| {
            let mut trial = stock.of_pages(t.page[a], t.page[b - 1]);
            by_page(t, a, b)
                .into_iter()
                .flat_map(|(a, b)| trial.explain(&t.letters[a..b], t.page[a]))
                .filter(|d| *d)
                .count()
        };
        let (from, to) = slide(&t.letters, (from, to), limit, explained);
        for (a, b) in by_page(t, from, to) {
            let done = stock.explain(&t.letters[a..b], t.page[a]);
            let mut i = 0;
            while i < done.len() {
                let run = done[i..].iter().take_while(|d| !**d).count();
                if run > 0 {
                    out.push((a + i, a + i + run));
                }
                i += run.max(1);
            }
        }
    }
    out
}

/// Joins ranges that touch, so that one loss is one entry.
fn joined(ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(l) if l.1 == r.0 => l.1 = r.1,
            _ => out.push(r),
        }
    }
    out
}

/// Compares the document with the finished EPUB. An error means the EPUB could not be read.
pub fn compare(doc: &Document, epub: &[u8], claims: &Claims) -> Result<Comparison, String> {
    let mut book = Text::default();
    for c in epub_text::read(epub)?.chars() {
        book.push(c, 0);
    }
    book.count_marks();
    let (pdf, hidden) = pdf_text(doc, &book);
    let mut m = align::align(&pdf.letters, &book.letters);

    let declared =
        |d: &[Declared]| Stock::new(d.iter().map(|d| (d.first, d.last, d.text.as_str())));
    // Removed text first, so that it is not looked for elsewhere in the book.
    let mut open = vec![false; pdf.letters.len()];
    for (a, b) in unexplained(&pdf, &m.free_a(), &mut declared(&claims.removed)) {
        open[a..b].fill(true);
    }
    let skip: Vec<bool> = open.iter().map(|o| !o).collect();
    let moved = align::moved(&pdf.letters, &book.letters, &mut m, &skip);
    let moved = unexplained(&pdf, &moved, &mut declared(&claims.moved));
    let lost = align::open_a(&m, &skip);

    for j in 0..book.page.len() {
        // The page of an added stretch is that of the text before it.
        book.page[j] = match m.a_of(j) {
            Some(i) => pdf.page[i],
            None => j.checked_sub(1).map_or(0, |p| book.page[p]),
        };
    }
    let mut titles = Stock::new(claims.added.iter().map(|t| (0, usize::MAX, t.as_str())));
    let added = unexplained(&book, &m.free_b(), &mut titles);

    let mut gone: BTreeMap<(usize, usize), i64> = BTreeMap::new();
    for i in 0..pdf.letters.len() {
        if let Some(j) = m.b_of(i) {
            for k in 0..KINDS.len() {
                *gone.entry((pdf.page[i], k)).or_default() +=
                    i64::from(pdf.marks[i][k]) - i64::from(book.marks[j][k]);
            }
        }
    }
    let list = |t: &Text, r: Vec<(usize, usize)>| {
        joined(r)
            .into_iter()
            .map(|(a, b)| t.stretch(a, b))
            .collect()
    };
    Ok(Comparison {
        letters: pdf.letters.len(),
        lost: list(&pdf, lost),
        added: list(&book, added),
        moved: list(&pdf, moved),
        hidden,
        marks: gone
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .map(|((p, k), n)| (p, KINDS[k], u32::try_from(n).unwrap_or(u32::MAX)))
            .collect(),
    })
}
