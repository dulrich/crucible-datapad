//! Where chapters start, and which sections (printed contents, index) stay out of the book.

use super::blocks::heading_line;
use super::{
    ends_sentence, family, marker, norm, ChapterSource, Facts, Learned, Line, Removed, Style, Why,
};
use crate::Document;
use std::collections::BTreeMap;

/// What a section is, which decides how its lines are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Role {
    #[default]
    Prose,
    /// Notes of the whole book.
    Notes,
    Index,
    /// A bibliography and the like.
    OtherBackMatter,
}

impl Role {
    fn of(title: &str) -> Self {
        if is_index(title) {
            Role::Index
        } else if is_notes(title) {
            Role::Notes
        } else if is_back_matter(title) {
            Role::OtherBackMatter
        } else {
            Role::Prose
        }
    }
}

/// A planned chapter or, with `sub`, a heading that belongs into the contents.
#[derive(Debug, Clone)]
pub(super) struct Start {
    pub title: String,
    pub depth: u8,
    pub page: usize,
    /// Baseline of its first line; 0 = top of the page.
    pub y: f32,
    pub sub: bool,
    /// Settled at the end of [`plan`].
    pub role: Role,
}

impl Start {
    fn chapter(title: String, page: usize, y: f32) -> Self {
        Start {
            title,
            depth: 0,
            page,
            y,
            sub: false,
            role: Role::default(),
        }
    }
}

/// Entries a page needs before it is a printed contents page.
const MIN_ENTRIES: usize = 4;
/// Share of printed contents entries that must be found in the text to trust them.
const FOUND_SHARE: f32 = 0.6;
/// Share of lines ending in a number that makes a section titled "Index" an index.
const INDEX_SHARE: f32 = 0.3;

fn is_contents(title: &str) -> bool {
    matches!(norm(title).as_str(), "contents" | "tableofcontents")
}

fn is_index(title: &str) -> bool {
    let t = norm(title);
    matches!(
        t.as_str(),
        "index"
            | "subjectindex"
            | "nameindex"
            | "generalindex"
            | "indexofnames"
            | "indexofsubjects"
    )
}

fn is_notes(title: &str) -> bool {
    matches!(
        norm(title).as_str(),
        "notes" | "endnotes" | "notesandreferences" | "chapternotes" | "notesandsources"
    )
}

/// Sections whose small type is no foot note, by a whole word of the title.
fn is_back_matter(title: &str) -> bool {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .any(|w| {
            matches!(
                w,
                "notes"
                    | "endnotes"
                    | "footnotes"
                    | "index"
                    | "indexes"
                    | "reading"
                    | "readings"
                    | "references"
                    | "sources"
            ) || w.starts_with("bibliograph")
        })
}

fn trailing_number(text: &str) -> Option<i64> {
    let digits = text
        .trim_end()
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()?;
    (!digits.is_empty() && digits.len() <= 4).then(|| digits.parse().ok())?
}

// ---- printed contents

struct Entry {
    title: String,
    number: i64,
}

/// Lines on nearly the same baseline; a contents page often sets its numbers a little off.
fn visual_rows(lines: &[Line]) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        match out.last_mut() {
            Some(r)
                if r.first()
                    .is_some_and(|&f| (l.y - lines[f].y).abs() <= 0.3 * l.size) =>
            {
                r.push(i)
            }
            _ => out.push(vec![i]),
        }
    }
    for r in &mut out {
        r.sort_by(|&a, &b| lines[a].x0.total_cmp(&lines[b].x0));
    }
    out
}

fn entry(lines: &[Line], row: &[usize], width: f32) -> Option<Entry> {
    let (&last, rest) = row.split_last()?;
    let end = &lines[last];
    let title: String = rest
        .iter()
        .map(|&i| lines[i].text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let clean = |t: &str| t.trim_end_matches(['.', '…', '·', '_', ' ']).to_owned();
    let bare = end.text.trim_matches(['.', ' ', '…']);
    if !rest.is_empty() && end.x0 > 0.4 * width {
        let number = bare
            .parse()
            .ok()
            .filter(|n| (1..10_000).contains(n))
            .or_else(|| super::furniture::roman(bare))?;
        return Some(Entry {
            title: clean(&title),
            number,
        });
    }
    let number = trailing_number(&end.text)?;
    let head = end
        .text
        .trim_end()
        .trim_end_matches(|c: char| c.is_ascii_digit());
    let leader = ["...", ". . .", "…", "___"]
        .iter()
        .any(|l| head.trim_end().ends_with(l));
    leader.then(|| Entry {
        title: clean(&format!("{title} {head}")).trim().to_owned(),
        number,
    })
}

/// Takes a printed contents list out of the pages and returns its entries. It is known by its
/// form: rows that end in page numbers which do not fall.
fn take_contents(doc: &Document, pages: &mut [Vec<Line>], facts: &mut Facts) -> Vec<Entry> {
    let mut found: Vec<Entry> = Vec::new();
    let front = (pages.len() / 4).max(20).min(pages.len());
    for (n, page) in pages.iter_mut().enumerate().take(front) {
        let width = doc.pages.get(n).map_or(0.0, |p| p.width);
        let rows = visual_rows(page);
        let entries: Vec<(usize, Entry)> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((i, entry(page, r, width)?)))
            .collect();
        let continued = !found.is_empty();
        let (Some(first), Some(last)) = (entries.first().map(|e| e.0), entries.last().map(|e| e.0))
        else {
            if continued {
                break;
            }
            continue;
        };
        let falls = entries
            .windows(2)
            .filter(|w| w[1].1.number < w[0].1.number)
            .count();
        let dense = entries.len() * 2 > last - first;
        let enough = if continued {
            first == 0
        } else {
            entries.len() >= MIN_ENTRIES
        };
        if !(enough && dense && falls * 5 <= entries.len()) {
            if continued {
                break;
            }
            continue;
        }
        let titled = first
            .checked_sub(1)
            .filter(|&r| rows[r].iter().all(|&i| is_contents(&page[i].text)));
        if !continued && titled.is_none() {
            facts.outline.push(format!(
                "a list of titles and numbers without a heading (page {}) was taken for the printed contents and left out",
                n + 1
            ));
        }
        let mut gone = vec![false; page.len()];
        for (r, row) in rows.iter().enumerate() {
            let inside = r >= titled.unwrap_or(first) && r <= last;
            // The second line of the last entry.
            let tail = r == last + 1
                && row.len() == 1
                && (lines_touch(page, rows[last].first().copied(), row[0])
                    // Or its number, set lower than the line.
                    || page[row[0]].x0 > 0.5 * width && page[row[0]].text.chars().all(|c| c.is_ascii_digit()));
            if inside || tail {
                row.iter().for_each(|&i| gone[i] = true);
            }
        }
        let mut titles: BTreeMap<usize, Entry> = entries.into_iter().collect();
        for (r, row) in rows.iter().enumerate().skip(first + 1) {
            if gone[row[0]] && !titles.contains_key(&r) {
                if let Some((_, e)) = titles.range_mut(..r).next_back() {
                    for &i in row {
                        e.title.push(' ');
                        e.title.push_str(&page[i].text);
                    }
                }
            }
        }
        found.extend(titles.into_values());
        take_lines(page, |i, _| gone[i], Why::Contents, facts);
    }
    found
}

fn lines_touch(lines: &[Line], a: Option<usize>, b: usize) -> bool {
    a.is_some_and(|a| {
        let (a, b) = (&lines[a], &lines[b]);
        b.y - a.y < 1.5 * a.size
            && (a.size - b.size).abs() < 0.1
            && (a.x0 - b.x0).abs() < 2.0 * a.size
    })
}

fn take_lines(
    page: &mut Vec<Line>,
    gone: impl Fn(usize, &Line) -> bool,
    why: Why,
    facts: &mut Facts,
) {
    let mut i = 0;
    page.retain(|l| {
        let g = gone(i, l);
        i += 1;
        if g {
            facts.removed.push(Removed {
                page: l.page,
                text: l.text.clone(),
                why,
            });
        }
        !g
    });
}

// ---- titles in the text

/// The first line of `title` on a page: up to four lines whose letters are the title's.
fn find_title(lines: &[Line], title: &str) -> Option<usize> {
    let want = norm(title);
    if want.is_empty() {
        return None;
    }
    (0..lines.len()).find(|&i| {
        let mut got = String::new();
        lines[i..].iter().take(4).any(|l| {
            got.push_str(&norm(&l.text));
            got == want
        })
    })
}

/// Where the chapter with this title line starts: above it when only other title lines are there.
fn chapter_top(lines: &[Line], at: usize, learned: &Learned) -> f32 {
    let above = &lines[..at];
    if above.len() <= 3 && above.iter().all(|l| l.size > 1.15 * learned.body) {
        return 0.0;
    }
    lines[at].y
}

fn without_number(title: &str) -> &str {
    let ends = ['.', ')', ' ', ':'];
    match marker::leading_number(title) {
        Some(n) if !n.opened && n.rest.starts_with(ends) => n.rest.trim_start_matches(ends),
        _ => title,
    }
}

// ---- sources of chapters

fn from_outline(
    doc: &Document,
    pages: &[Vec<Line>],
    learned: &Learned,
    facts: &mut Facts,
) -> Vec<Start> {
    let mut after_index = false;
    let mut usable = Vec::new();
    for e in &doc.outline {
        let title = e.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if after_index && title.chars().count() <= 2 {
            continue;
        }
        after_index = is_index(&title);
        match e.page.filter(|p| *p < pages.len()) {
            None => facts.outline.push(format!("“{title}” has no page")),
            Some(p) if norm(&title).is_empty() => facts
                .outline
                .push(format!("an entry without a title points to page {}", p + 1)),
            Some(p) => usable.push((e, title, p)),
        }
    }
    // A single top entry is the book itself; its children are the chapters.
    let Some(top) = usable.iter().map(|u| u.0.level).min() else {
        return Vec::new();
    };
    let chapter_level = (top..=u8::MAX)
        .find(|l| usable.iter().filter(|u| u.0.level <= *l).count() >= 2)
        .unwrap_or(top);
    let mut out: Vec<Start> = Vec::new();
    // The style of the printed chapter titles, to find chapters the outline leaves out.
    let mut title_styles: BTreeMap<Style, usize> = BTreeMap::new();
    for (e, title, page) in &usable {
        let lines = &pages[*page];
        let found = find_title(lines, title).or_else(|| find_title(lines, without_number(title)));
        let sub = e.level > chapter_level;
        if sub && found.is_none() {
            facts.outline.push(format!(
                "“{title}” (page {}) is not printed there, so it is not in the contents",
                page + 1
            ));
            continue;
        }
        if let Some(l) = found.filter(|_| !sub).map(|i| &lines[i]) {
            // The number over a title may be set larger than the title.
            let l = lines
                .iter()
                .find(|o| o.y > l.y && o.size > learned.large() && norm(&l.text).len() <= 3)
                .unwrap_or(l);
            *title_styles.entry(l.style()).or_default() += 1;
        }
        let shared = usable
            .iter()
            .filter(|u| u.2 == *page && u.0.level <= chapter_level)
            .count()
            > 1;
        let y = match found {
            Some(i) if sub => lines[i].y,
            Some(i) => chapter_top(lines, i, learned),
            None if shared => e.y.unwrap_or(0.0),
            None => 0.0,
        };
        out.push(Start {
            title: title.clone(),
            depth: e.level.saturating_sub(top),
            page: *page,
            y,
            sub,
            role: Role::default(),
        });
    }
    let style = super::learn::mode(&title_styles).filter(|s| title_styles[s] >= 3);
    for (n, page) in pages.iter().enumerate() {
        let taken = usable.iter().any(|u| u.2 == n);
        let of_style = |l: &&Line| Some(l.style()) == style && l.size > learned.large();
        let lines: Vec<&str> = page
            .iter()
            .take_while(of_style)
            .map(|l| l.text.as_str())
            .collect();
        let title = lines.join(" ");
        if !taken && !norm(&title).is_empty() && !is_contents(&title) {
            facts.outline.push(format!(
                "“{title}” (page {}) is missing there and was added as a chapter",
                n + 1
            ));
            out.push(Start::chapter(title, n, 0.0));
        }
    }
    out
}

fn from_contents(
    entries: &[Entry],
    pages: &[Vec<Line>],
    learned: &Learned,
    facts: &mut Facts,
) -> Vec<Start> {
    let mut missed: Vec<String> = Vec::new();
    let mut out: Vec<Start> = Vec::new();
    let mut from = (0, 0.0);
    for e in entries {
        let hit = pages
            .iter()
            .enumerate()
            .skip(from.0)
            .find_map(|(n, lines)| {
                let rest = lines
                    .iter()
                    .take_while(|l| n == from.0 && l.y <= from.1)
                    .count();
                let lines = &lines[rest..];
                find_title(lines, &e.title)
                    .or_else(|| find_title(lines, without_number(&e.title)))
                    .map(|i| (n, rest + i))
            });
        if let Some((page, i)) = hit {
            from = (page, pages[page][i].y);
            out.push(Start::chapter(
                without_number(&e.title).to_owned(),
                page,
                chapter_top(&pages[page], i, learned),
            ));
        } else {
            missed.push(format!(
                "“{}” in the printed contents is not a title in the text",
                super::excerpt(&e.title, 80)
            ));
        }
    }
    if (out.len() as f32) < FOUND_SHARE * entries.len() as f32 || out.len() < 2 {
        out.clear();
    } else {
        facts.outline.extend(missed);
    }
    out
}

/// The largest heading style that usually opens a page.
fn from_style(doc: &Document, pages: &[Vec<Line>], learned: &Learned) -> Vec<Start> {
    let mut seen: BTreeMap<Style, (usize, usize)> = BTreeMap::new();
    for page in pages {
        let mut last: Option<Style> = None;
        for (i, l) in page.iter().enumerate() {
            let s = l.style();
            if heading_line(l, learned, doc) && last != Some(s) {
                let n = seen.entry(s).or_default();
                n.0 += 1;
                n.1 += usize::from(i <= 1);
            }
            last = Some(s);
        }
    }
    let best = seen
        .iter()
        .rev()
        .find(|(_, (all, top))| *top >= 2 && top * 10 >= all * 6)
        .map(|(s, _)| *s);
    let Some(best) = best else {
        return Vec::new();
    };
    // A heading that comes again and again names a part of a list, not a chapter.
    let mut times: BTreeMap<String, usize> = BTreeMap::new();
    for l in pages.iter().flatten().filter(|l| l.style() == best) {
        *times.entry(norm(&l.text)).or_default() += 1;
    }
    let mut out: Vec<Start> = Vec::new();
    for (n, page) in pages.iter().enumerate() {
        let mut i = 0;
        while i < page.len() {
            let run = page[i..]
                .iter()
                .take(4)
                .take_while(|l| l.style() == best && heading_line(l, learned, doc))
                .count();
            if run > 0 {
                let mut title: Vec<&str> =
                    page[i..i + run].iter().map(|l| l.text.as_str()).collect();
                if title.concat().chars().all(|c| c.is_ascii_digit()) {
                    // Only the number; the words follow in another size.
                    let words = page[i + run..]
                        .iter()
                        .take(3)
                        .take_while(|l| l.size >= learned.large());
                    title.extend(words.map(|l| l.text.as_str()));
                }
                let title = title.join(" ");
                let common = times.get(&norm(&title)).is_some_and(|n| *n >= MIN_ENTRIES);
                if !norm(&title).is_empty() && !common {
                    out.push(Start::chapter(title, n, chapter_top(page, i, learned)));
                }
            }
            i += run.max(1);
        }
    }
    out
}

/// Notes and index sections have a fixed name, so their heading is enough.
fn add_named_sections(
    pages: &[Vec<Line>],
    doc: &Document,
    learned: &Learned,
    starts: &mut Vec<Start>,
) {
    for (n, page) in pages.iter().enumerate().skip(pages.len() / 2) {
        for (i, l) in page.iter().enumerate().take(2) {
            let named = is_index(&l.text) || is_notes(&l.text);
            let known = starts
                .iter()
                .any(|s| s.page == n && norm(&s.title) == norm(&l.text));
            let other_style =
                l.size > 1.1 * learned.body || family(&doc.fonts, l.font) != learned.family;
            if named && !known && !ends_sentence(&l.text) && (other_style || i == 0) {
                starts.push(Start::chapter(
                    l.text.clone(),
                    n,
                    chapter_top(page, i, learned),
                ));
            }
        }
    }
}

// ---- the plan

/// Page and baseline where the section of start `i` begins, and where the next chapter does.
fn bounds(starts: &[Start], i: usize) -> ((usize, f32), (usize, f32)) {
    let to = starts[i + 1..]
        .iter()
        .find(|s| !s.sub)
        .map_or((usize::MAX, 0.0), |s| (s.page, s.y - 1.0));
    ((starts[i].page, starts[i].y - 1.0), to)
}

/// Takes the lines from start `i` up to the next chapter out of the book.
fn take_section(pages: &mut [Vec<Line>], starts: &[Start], i: usize, why: Why, facts: &mut Facts) {
    let (from, to) = bounds(starts, i);
    for (n, page) in pages.iter_mut().enumerate() {
        take_lines(page, |_, l| (n, l.y) >= from && (n, l.y) < to, why, facts);
    }
}

fn many_numbers(lines: &[&Line]) -> bool {
    let hits = lines
        .iter()
        .filter(|l| trailing_number(&l.text).is_some())
        .count();
    hits as f32 >= INDEX_SHARE * lines.len() as f32
}

/// Whether the section looks like an index, and its pages that do not.
fn index_form(pages: &[Vec<Line>], starts: &[Start], i: usize) -> (bool, Vec<usize>) {
    let (from, to) = bounds(starts, i);
    let of_page = |n: usize| -> Vec<&Line> {
        pages[n]
            .iter()
            .filter(|l| (n, l.y) >= from && (n, l.y) < to)
            .collect()
    };
    let all: Vec<&Line> = (0..pages.len()).flat_map(of_page).collect();
    let odd = (0..pages.len())
        .filter(|&n| !many_numbers(&of_page(n)))
        .collect();
    (many_numbers(&all), odd)
}

pub(super) fn plan(
    doc: &Document,
    pages: &mut [Vec<Line>],
    learned: &Learned,
    keep_index: bool,
    facts: &mut Facts,
) -> Vec<Start> {
    if doc.outline_cut {
        facts
            .outline
            .push("the outline is damaged or too large and was cut".to_owned());
    }
    let entries = take_contents(doc, pages, facts);
    let mut starts = from_outline(doc, pages, learned, facts);
    facts.source = ChapterSource::Outline;
    if starts.is_empty() {
        starts = from_contents(&entries, pages, learned, facts);
        facts.source = ChapterSource::PrintedContents;
    }
    if starts.is_empty() {
        starts = from_style(doc, pages, learned);
        facts.source = ChapterSource::HeadingStyle;
    }
    if facts.source != ChapterSource::Outline {
        add_named_sections(pages, doc, learned, &mut starts);
        if starts.is_empty() {
            facts.source = ChapterSource::None;
        }
    }
    starts.sort_by(|a, b| {
        (a.page, a.y)
            .partial_cmp(&(b.page, b.y))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut keep = vec![true; starts.len()];
    for i in 0..starts.len() {
        if starts[i].sub {
            continue;
        }
        if is_contents(&starts[i].title) {
            take_section(pages, &starts, i, Why::Contents, facts);
            keep[i] = false;
            continue;
        }
        let mut role = Role::of(&starts[i].title);
        if role == Role::Index && !keep_index {
            let (is_one, odd) = index_form(pages, &starts, i);
            if is_one {
                for n in odd {
                    facts.outline.push(format!(
                        "page {} was left out with the index but does not look like one",
                        n + 1
                    ));
                }
                take_section(pages, &starts, i, Why::Index, facts);
                keep[i] = false;
            } else {
                facts.outline.push(format!(
                    "“{}” (page {}) does not look like an index and was kept",
                    starts[i].title,
                    starts[i].page + 1
                ));
                role = Role::Prose;
            }
        }
        starts[i].role = role;
    }
    let mut i = 0;
    starts.retain(|_| {
        i += 1;
        keep[i - 1]
    });
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_follow_whole_words_of_the_title() {
        for title in [
            "Sources",
            "Bibliography",
            "Select Bibliographies",
            "REFERENCES",
            "Notes to Chapter 1",
            "Footnotes",
            "Cross-References",
            "Further Reading",
            "Index of Places",
        ] {
            assert_eq!(Role::of(title), Role::OtherBackMatter, "{title}");
        }
        for title in ["Human Resources", "Preferences", "Spreading Out", "One"] {
            assert_eq!(Role::of(title), Role::Prose, "{title}");
        }
        assert_eq!(Role::of("Notes and Sources"), Role::Notes);
        assert_eq!(Role::of("Subject Index"), Role::Index);
    }

    #[test]
    fn title_numbers_need_a_delimiter() {
        assert_eq!(without_number("12: The End"), "The End");
        assert_eq!(without_number("1984. A Year"), "A Year");
        for title in ["3rd Street", "(1) One", "12", "* One"] {
            assert_eq!(without_number(title), title);
        }
    }
}
