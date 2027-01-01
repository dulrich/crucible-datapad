//! Verdict and report. The first six lines are a fixed contract for the intake script.

use crate::compare::{Comparison, Stretch};
use crate::layout::{ChapterSource, Facts, Why};
use crate::run::{sha256_hex, Outcome, Request};
use crate::{Book, Document, PageIssues, TextCount};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

/// A page of a prose book has about 2,000 letters; a scan with a few stamped words has almost none.
const MIN_CHARS_PER_PAGE: usize = 200;
/// Fewer characters than this is a page without text.
const EMPTY_PAGE: usize = 20;
/// Of 100 paragraphs, at most this many may start in lower case or end without an end mark
/// before a person has to look: a few follow a quotation or introduce a list.
const ODD_PERCENT: usize = 3;
/// Below this number odd paragraphs say nothing about the whole.
const ODD_FREE: usize = 5;
/// When this share (percent) of at least `SHAPE_MIN` paragraphs starts in lower case, lines
/// were not understood as paragraphs at all.
const SHAPELESS_PERCENT: usize = 50;
const SHAPE_MIN: usize = 40;
/// Entries of one list in the report.
const LIST: usize = 200;
/// Page numbers named in one reason.
const PAGES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Check,
    Refused,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Clean => "clean",
            Verdict::Check => "check",
            Verdict::Refused => "refused",
        })
    }
}

/// Counts for a one-line summary.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub chapters: usize,
    pub notes: usize,
    pub note_refs: usize,
    pub lost: usize,
    pub added: usize,
    pub moved: usize,
    pub guessed: usize,
    pub lower_starts: usize,
    pub open_ends: usize,
}

pub struct Head<'a> {
    pub stem: &'a str,
    pub pdf_sha256: &'a str,
    pub tool: &'a str,
}

/// Whether title and author came from the caller or the PDF.
#[derive(Clone, Copy)]
pub struct Named {
    pub title: bool,
    pub author: bool,
}

pub struct Findings<'a> {
    pub doc: &'a Document,
    pub book: &'a Book,
    pub facts: &'a Facts,
    pub comparison: &'a Comparison,
    pub request: &'a Request<'a>,
    pub named: Named,
}

fn head(h: &Head, verdict: Verdict, epub_sha256: &str) -> String {
    format!(
        "pdf-epub-report: 1\nverdict: {verdict}\nstem: {}\npdf-sha256: {}\nepub-sha256: {epub_sha256}\ntool: {}\n\n",
        h.stem, h.pdf_sha256, h.tool
    )
}

// ---- refusals

/// Why a document without enough visible text is refused.
pub fn scan_reason(counts: &[TextCount]) -> Option<String> {
    let pages = counts.len();
    let total: usize = counts.iter().map(|n| n.visible).sum();
    let hidden: usize = counts.iter().map(|n| n.hidden).sum();
    let empty = counts.iter().filter(|n| n.visible < EMPTY_PAGE).count();
    (pages == 0 || total < MIN_CHARS_PER_PAGE * pages || empty * 2 > pages).then(|| {
        let layer = if hidden >= MIN_CHARS_PER_PAGE * pages.max(1) {
            format!(
                " The invisible text layer behind the page pictures ({} characters per page) is not used.",
                hidden / pages.max(1)
            )
        } else {
            String::new()
        };
        format!(
            "The PDF is a scan or has too little text: {} characters per page, {empty} of {pages} pages without text. OCR is not supported.{layer}",
            total / pages.max(1)
        )
    })
}

/// Whether the first pages, `seen`, already have so much text that [`scan_reason`] has nothing to
/// say about a document of `pages` pages.
pub fn has_enough_text(seen: &[TextCount], pages: usize) -> bool {
    let total: usize = seen.iter().map(|n| n.visible).sum();
    let filled = seen.iter().filter(|n| n.visible >= EMPTY_PAGE).count();
    total >= MIN_CHARS_PER_PAGE * pages && filled * 2 >= pages
}

/// Why a converted document is too far from prose to be of use.
pub fn shape_reason(book: &Book, facts: &Facts) -> Option<String> {
    if book.chapters.is_empty() {
        return Some("Nothing is left after headers, contents and index were removed.".to_owned());
    }
    let (n, all) = (facts.lower_starts.len(), facts.paragraphs + facts.quotes);
    (all >= SHAPE_MIN && n * 100 > all * SHAPELESS_PERCENT).then(|| {
        format!(
            "The PDF is no plain prose: {n} of {all} paragraphs start in the middle of a sentence."
        )
    })
}

pub fn refused(h: &Head, why: String) -> Outcome {
    let report = format!("{}Reasons\n- {why}\n", head(h, Verdict::Refused, "-"));
    Outcome {
        verdict: Verdict::Refused,
        reasons: vec![why],
        epub: None,
        report,
        stats: Stats::default(),
    }
}

// ---- reasons

/// "page 3" or "pages 3, 5, 8 and 4 more"; indices count from 0, page numbers from 1.
fn pages(list: impl IntoIterator<Item = usize>) -> String {
    let mut p: Vec<usize> = list.into_iter().map(|n| n + 1).collect();
    p.sort_unstable();
    p.dedup();
    let named: Vec<String> = p.iter().take(PAGES).map(usize::to_string).collect();
    let more = p.len() - named.len();
    let word = if p.len() == 1 { "page" } else { "pages" };
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!("{word} {}{tail}", named.join(", "))
}

fn many(n: usize, one: &str, more: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { more })
}

fn stretches(reasons: &mut Vec<String>, list: &[Stretch], what: &str) {
    if !list.is_empty() {
        let letters: usize = list.iter().map(|s| s.letters).sum();
        reasons.push(format!(
            "{} {what} ({letters} letters), {}.",
            many(list.len(), "stretch of text", "stretches of text"),
            pages(list.iter().map(|s| s.page))
        ));
    }
}

fn reader_reasons(doc: &Document, reasons: &mut Vec<String>) {
    type Count = fn(&PageIssues) -> u32;
    let kinds: [(Count, &str); 5] = [
        (
            |i| i.broken_font_text,
            "pieces of text may be missing, because their font is broken or they could not be read",
        ),
        (|i| i.no_unicode, "characters have no readable value"),
        (
            |i| i.conflicting_font,
            "characters are in a font with conflicting facts, so their style is unknown",
        ),
        (
            |i| i.no_font_name,
            "characters are in a font without a name, so their style is unknown",
        ),
        (|i| i.annotations, "annotations were not read"),
    ];
    for (count, what) in kinds {
        let on: Vec<(usize, u32)> = doc
            .pages
            .iter()
            .enumerate()
            .map(|(n, p)| (n, count(&p.issues)))
            .filter(|(_, c)| *c > 0)
            .collect();
        if !on.is_empty() {
            let total: u32 = on.iter().map(|o| o.1).sum();
            reasons.push(format!(
                "{total} {what}, {}.",
                pages(on.iter().map(|o| o.0))
            ));
        }
    }
}

fn odd(n: usize, all: usize) -> bool {
    n > ODD_FREE && n * 100 > all * ODD_PERCENT
}

fn reasons(f: &Findings) -> Vec<String> {
    let (c, facts) = (f.comparison, f.facts);
    let mut out = Vec::new();
    stretches(
        &mut out,
        &c.lost,
        "of the PDF missing in the EPUB without an explanation",
    );
    stretches(&mut out, &c.added, "in the EPUB that the PDF does not have");
    stretches(
        &mut out,
        &c.moved,
        "at another place than in the PDF without an explanation",
    );
    stretches(
        &mut out,
        &c.hidden,
        "left out because it is invisible or turned",
    );
    reader_reasons(f.doc, &mut out);
    if !c.marks.is_empty() {
        let n: u32 = c.marks.iter().map(|m| m.2).sum();
        out.push(format!(
            "{n} sentence marks, quotation marks or unreadable characters are gone, {}.",
            pages(c.marks.iter().map(|m| m.0))
        ));
    }
    let pictures: Vec<usize> = facts
        .pictures
        .iter()
        .filter(|p| !p.harmless)
        .map(|p| p.page)
        .collect();
    if !pictures.is_empty() {
        out.push(format!(
            "{} left out, {}.",
            many(pictures.len(), "picture was", "pictures were"),
            pages(pictures)
        ));
    }
    let guessed = &facts.hyphens.guessed;
    if !guessed.is_empty() {
        out.push(format!(
            "{} divided at a line end, and the hyphen was guessed, {}.",
            many(guessed.len(), "word was", "words were"),
            pages(guessed.iter().map(|g| g.0))
        ));
    }
    if !facts.column_pages.is_empty() {
        out.push(format!(
            "Two columns were read one after the other and their order was not checked, {}.",
            pages(facts.column_pages.iter().copied())
        ));
    }
    if !facts.note_problems.is_empty() {
        out.push(format!(
            "{}, listed below.",
            many(
                facts.note_problems.len(),
                "note mismatch",
                "note mismatches"
            )
        ));
    }
    if !facts.title_mismatches.is_empty() {
        out.push(format!(
            "{} not printed at the start of the chapter, {}.",
            many(
                facts.title_mismatches.len(),
                "contents title is",
                "contents titles are"
            ),
            pages(facts.title_mismatches.iter().map(|t| t.0))
        ));
    }
    if !facts.outline.is_empty() {
        out.push(format!(
            "{} with the contents of the PDF, listed below.",
            many(facts.outline.len(), "problem", "problems")
        ));
    }
    match facts.source {
        ChapterSource::Outline => {}
        ChapterSource::PrintedContents => out.push(
            "The PDF has no outline; the chapters come from the printed contents.".to_owned(),
        ),
        ChapterSource::HeadingStyle => out.push(
            "The PDF has no outline; the chapters are guessed from the heading style.".to_owned(),
        ),
        ChapterSource::None => {
            out.push("The PDF has no outline and no chapters were found.".to_owned())
        }
    }
    if !f.named.title {
        out.push("The PDF names no title; the file name is used.".to_owned());
    }
    if !f.named.author {
        out.push("The PDF names no author.".to_owned());
    }
    let all = facts.paragraphs + facts.quotes;
    if odd(facts.lower_starts.len(), all) {
        out.push(format!(
            "{} of {all} paragraphs start in lower case, {}.",
            facts.lower_starts.len(),
            pages(facts.lower_starts.iter().map(|l| l.0))
        ));
    }
    if odd(facts.open_ends.len(), all) {
        out.push(format!(
            "{} of {all} paragraphs end without an end mark, {}.",
            facts.open_ends.len(),
            pages(facts.open_ends.iter().map(|l| l.0))
        ));
    }
    out
}

// ---- lists

/// A titled list; nothing when it is empty.
fn section(out: &mut String, title: &str, entries: &[String]) {
    if entries.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n{title} ({})", entries.len());
    for e in entries.iter().take(LIST) {
        let _ = writeln!(out, "- {e}");
    }
    if entries.len() > LIST {
        let _ = writeln!(out, "- {} more entries are not shown", entries.len() - LIST);
    }
}

fn on_page(list: &[(usize, String)]) -> Vec<String> {
    list.iter()
        .map(|(p, t)| format!("page {}: {t}", p + 1))
        .collect()
}

fn shown(list: &[Stretch]) -> Vec<String> {
    list.iter()
        .map(|s| format!("page {}, {} letters: {}", s.page + 1, s.letters, s.excerpt))
        .collect()
}

fn page_range(mut p: Vec<usize>) -> Option<String> {
    p.sort_unstable();
    let (a, b) = (p.first()? + 1, p.last()? + 1);
    Some(if a == b {
        format!("page {a}")
    } else {
        format!("pages {a} to {b}")
    })
}

fn removed_lists(facts: &Facts, out: &mut String) {
    let of = |why: Why| facts.removed.iter().filter(move |r| r.why == why);
    let mut sections = Vec::new();
    for (why, name) in [(Why::Contents, "Contents"), (Why::Index, "Index")] {
        if let Some(range) = page_range(of(why).map(|r| r.page).collect()) {
            sections.push(format!("{name}, {range}, {} lines", of(why).count()));
        }
    }
    section(out, "Printed sections left out", &sections);
    let titles: Vec<String> = of(Why::NotesTitle)
        .chain(of(Why::Title))
        .map(|r| format!("page {}: {}", r.page + 1, r.text))
        .collect();
    section(
        out,
        "Titles left out because they are shown elsewhere",
        &titles,
    );
    let drawings: Vec<String> = of(Why::Drawing)
        .map(|r| format!("page {}: stored as “{}”", r.page + 1, r.text.trim()))
        .collect();
    section(
        out,
        "Drawings left out, stored in the PDF as a letter or digit",
        &drawings,
    );
    let mut headers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for r in of(Why::Header).chain(of(Why::BlankNotice)) {
        headers.entry(&r.text).or_default().push(r.page);
    }
    let headers: Vec<String> = headers
        .into_iter()
        .map(|(t, p)| format!("{t} ({})", pages(p)))
        .collect();
    section(out, "Headers and notices left out", &headers);
    let numbers: Vec<String> = of(Why::PageNumber)
        .map(|r| format!("page {}: {}", r.page + 1, r.text))
        .collect();
    section(out, "Page numbers left out", &numbers);
}

fn body(f: &Findings, reasons: &[String]) -> String {
    let (facts, c, book) = (f.facts, f.comparison, f.book);
    let mut out = String::from("Reasons\n");
    if reasons.is_empty() {
        out.push_str("- None: nothing needs a look.\n");
    }
    for r in reasons {
        let _ = writeln!(out, "- {r}");
    }
    let yes = |b: bool| if b { "yes" } else { "no" };
    let _ = writeln!(out, "\nTitle: {}", book.title);
    let _ = writeln!(out, "Author: {}", book.author.as_deref().unwrap_or("-"));
    let _ = writeln!(
        out,
        "Options: title given {}, author given {}, index kept {}",
        yes(f.request.title.is_some()),
        yes(f.request.author.is_some()),
        yes(f.request.keep_index)
    );
    let _ = writeln!(
        out,
        "Word list: {}",
        if f.request.word_list.is_some() {
            "used"
        } else {
            "absent"
        }
    );
    let _ = writeln!(
        out,
        "Cover: {}",
        if book.cover.is_some() {
            "picture of page 1"
        } else {
            "none"
        }
    );
    let drawn = |get: fn(&PageIssues) -> u32| {
        f.doc
            .pages
            .iter()
            .map(|p| u64::from(get(&p.issues)))
            .sum::<u64>()
    };
    let _ = writeln!(
        out,
        "\nCounts\n- pages: {} ({} read as two columns)\n- letters and digits: {}\n- chapters: {}\n- headings: {}\n- paragraphs: {}\n- quotes: {}\n- list items: {}\n- notes: {}, references: {}\n- pictures: {}\n- hyphens at line ends: {} joined, {} kept, {} guessed\n- characters printed twice at one place: {}, outside the page: {}",
        f.doc.pages.len(),
        facts.column_pages.len(),
        c.letters,
        book.chapters.iter().filter(|c| c.title.is_some()).count(),
        facts.headings.len(),
        facts.paragraphs,
        facts.quotes,
        facts.items,
        facts.notes,
        facts.note_refs,
        book.images.len(),
        facts.hyphens.joined,
        facts.hyphens.kept.len(),
        facts.hyphens.guessed.len(),
        drawn(|i| i.overprinted),
        drawn(|i| i.off_page),
    );
    section(&mut out, "Missing text", &shown(&c.lost));
    section(&mut out, "Added text", &shown(&c.added));
    section(&mut out, "Moved text", &shown(&c.moved));
    section(
        &mut out,
        "Invisible or turned text, left out",
        &shown(&c.hidden),
    );
    let marks: Vec<String> = c
        .marks
        .iter()
        .map(|(p, k, n)| format!("page {}: {n} {k}", p + 1))
        .collect();
    section(&mut out, "Marks that are gone", &marks);
    section(&mut out, "Notes", &facts.note_problems);
    section(&mut out, "Contents of the PDF", &facts.outline);
    let titles: Vec<String> = facts
        .title_mismatches
        .iter()
        .map(|(p, t, got)| {
            format!(
                "page {}: “{t}”, printed: {}",
                p + 1,
                if got.is_empty() { "no heading" } else { got }
            )
        })
        .collect();
    section(&mut out, "Contents titles that are not printed", &titles);
    let (harmless, left): (Vec<_>, Vec<_>) = facts.pictures.iter().partition(|p| p.harmless);
    let picture = |p: &&crate::layout::LeftPicture| format!("page {}: {}", p.page + 1, p.reason);
    section(
        &mut out,
        "Pictures left out",
        &left.iter().map(picture).collect::<Vec<_>>(),
    );
    section(
        &mut out,
        "Rules and decoration left out",
        &harmless.iter().map(picture).collect::<Vec<_>>(),
    );
    section(
        &mut out,
        "Hyphens settled by guess",
        &on_page(&facts.hyphens.guessed),
    );
    section(&mut out, "Hyphens kept", &on_page(&facts.hyphens.kept));
    section(
        &mut out,
        "Paragraphs that start in lower case",
        &on_page(&facts.lower_starts),
    );
    section(
        &mut out,
        "Paragraphs without an end mark",
        &on_page(&facts.open_ends),
    );
    section(&mut out, "Headings", &on_page(&facts.headings));
    removed_lists(facts, &mut out);
    out
}

pub fn finished(h: &Head, f: &Findings, epub: Vec<u8>) -> Outcome {
    let reasons = reasons(f);
    let verdict = if reasons.is_empty() {
        Verdict::Clean
    } else {
        Verdict::Check
    };
    let report = head(h, verdict, &sha256_hex(&epub)) + &body(f, &reasons);
    Outcome {
        verdict,
        report,
        epub: Some(epub),
        stats: Stats {
            chapters: f.book.chapters.iter().filter(|c| c.title.is_some()).count(),
            notes: f.facts.notes,
            note_refs: f.facts.note_refs,
            lost: f.comparison.lost.len(),
            added: f.comparison.added.len(),
            moved: f.comparison.moved.len(),
            guessed: f.facts.hyphens.guessed.len(),
            lower_starts: f.facts.lower_starts.len(),
            open_ends: f.facts.open_ends.len(),
        },
        reasons,
    }
}
