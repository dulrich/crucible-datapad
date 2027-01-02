//! Verdict and report. The first six lines are a fixed contract for the intake script.

use crate::compare::{Comparison, Stretch};
use crate::layout::pictures::RULE_PX;
use crate::layout::{
    ChapterSource, ContentsProblem, Facts, IndexProblem, LeftPicture, NoteProblem, PictureWhy, Why,
};
use crate::run::{sha256_hex, Outcome, Request};
use crate::{excerpt, Book, Document, PageIssues, TextCount};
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
/// Numbers named in one reason or entry.
const NAMED: usize = 12;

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

/// A finished conversion, to report on.
pub struct Converted<'a> {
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

// ---- wording

/// "page 3" or "pages 3, 5, 8 and 4 more"; indices count from 0, page numbers from 1.
fn pages(list: impl IntoIterator<Item = usize>) -> String {
    let mut p: Vec<usize> = list.into_iter().map(|n| n + 1).collect();
    p.sort_unstable();
    p.dedup();
    let named: Vec<String> = p.iter().take(NAMED).map(usize::to_string).collect();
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

fn numbers(list: &[u32]) -> String {
    let mut v: Vec<String> = list.iter().take(NAMED).map(u32::to_string).collect();
    if list.len() > v.len() {
        v.push(format!("and {} more", list.len() - v.len()));
    }
    v.join(", ")
}

fn note_problem(p: &NoteProblem) -> String {
    let name = |chapter: &Option<String>| match chapter {
        Some(title) => format!("“{title}”"),
        None => "“the text before the first chapter”".to_owned(),
    };
    match p {
        NoteProblem::NoMark(page, text) => format!(
            "page {}: a note at the foot has no mark in the text and stands after its paragraph: “{}”",
            page + 1,
            excerpt(text, 50)
        ),
        NoteProblem::NoNotes(chapter, refs) => format!(
            "{}: {} superscript numbers, and no notes for them: {}",
            name(chapter),
            refs.len(),
            numbers(refs)
        ),
        NoteProblem::NotLinked(chapter, why) => {
            let parts = [
                ("references without a note", &why.no_note),
                ("notes without a reference", &why.no_reference),
                ("numbers used twice", &why.twice),
            ];
            let parts = parts.iter().filter(|(_, v)| !v.is_empty());
            let parts: Vec<String> = parts.map(|(k, v)| format!("{k}: {}", numbers(v))).collect();
            format!(
                "{}: its notes are not linked and stay in their own chapter ({})",
                name(chapter),
                parts.join("; ")
            )
        }
        NoteProblem::OtherTitle(chapter, head) => format!(
            "{}: its notes stand under “{}” and were matched by order and number only",
            name(chapter),
            excerpt(head, 60)
        ),
        NoteProblem::NoChapter(n, head) => format!(
            "{n} notes under “{}” belong to no chapter with references",
            excerpt(head, 60)
        ),
    }
}

fn contents_problem(p: &ContentsProblem) -> String {
    match p {
        ContentsProblem::Cut => "the outline is damaged or too large and was cut".to_owned(),
        ContentsProblem::NoHeading(p) => format!("a list of titles and numbers without a heading (page {}) was taken for the printed contents and left out", p + 1),
        ContentsProblem::NoPage(t) => format!("“{t}” has no page"),
        ContentsProblem::NoTitle(p) => format!("an entry without a title points to page {}", p + 1),
        ContentsProblem::NotPrinted(t, p) => format!("“{t}” (page {}) is not printed there, so it is not in the contents", p + 1),
        ContentsProblem::Added(t, p) => format!("“{t}” (page {}) is missing there and was added as a chapter", p + 1),
        ContentsProblem::NotInText(t) => format!("“{}” in the printed contents is not a title in the text", excerpt(t, 80)),
    }
}

fn index_problem(p: &IndexProblem) -> String {
    match p {
        IndexProblem::OddPage(p) => format!(
            "page {} was left out with the index but does not look like one",
            p + 1
        ),
        IndexProblem::Kept(t, p) => format!(
            "“{t}” (page {}) does not look like an index and was kept",
            p + 1
        ),
    }
}

fn left_picture(why: &PictureWhy) -> String {
    match why {
        PictureWhy::Unread(reason) => reason.clone(),
        PictureWhy::Rule => format!("a rule, {RULE_PX} pixels or less on one side"),
        PictureWhy::Decoration(n) => format!("page decoration, at the same place on {n} pages"),
        PictureWhy::Background => "background behind text, on more than one page".to_owned(),
    }
}

// ---- findings

/// Where a list stands in the report; lists of one place keep the order of [`findings`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Text,
    Notes,
    Contents,
    Titles,
    Layout,
}

/// A titled list, a reason to look at the book, or both. An empty one is not printed.
struct Finding {
    place: Place,
    title: &'static str,
    entries: Vec<String>,
    pages: Vec<usize>,
    reason: Option<String>,
}

impl Finding {
    fn new(place: Place, title: &'static str, entries: Vec<String>, pages: Vec<usize>) -> Self {
        Finding {
            place,
            title,
            entries,
            pages,
            reason: None,
        }
    }

    /// Gives what was found a reason, which ends with its pages; `text` gets their number.
    fn because(mut self, text: impl FnOnce(usize) -> String) -> Self {
        if !self.pages.is_empty() {
            let n = self.pages.len();
            self.reason = Some(format!(
                "{}, {}.",
                text(n),
                pages(self.pages.iter().copied())
            ));
        } else if !self.entries.is_empty() {
            self.reason = Some(format!("{}, listed below.", text(self.entries.len())));
        }
        self
    }
}

/// A list of texts with their pages.
fn paged(title: &'static str, list: impl IntoIterator<Item = (usize, String)>) -> Finding {
    let entry = |(p, t)| (format!("page {}: {t}", p + 1), p);
    let (entries, pages) = list.into_iter().map(entry).unzip();
    Finding::new(Place::Layout, title, entries, pages)
}

/// Pages without a list.
fn only_pages(pages: Vec<usize>, text: &str) -> Finding {
    Finding::new(Place::Text, "", Vec::new(), pages).because(|_| text.to_owned())
}

fn stretches(title: &'static str, list: &[Stretch], what: &str) -> Finding {
    let entry = |s: &Stretch| format!("page {}, {} letters: {}", s.page + 1, s.letters, s.excerpt);
    let (entries, pages) = list.iter().map(|s| (entry(s), s.page)).unzip();
    Finding::new(Place::Text, title, entries, pages).because(|n| {
        let letters: usize = list.iter().map(|s| s.letters).sum();
        let n = many(n, "stretch of text", "stretches of text");
        format!("{n} {what} ({letters} letters)")
    })
}

fn reader_reasons(doc: &Document) -> impl Iterator<Item = Finding> + '_ {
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
    kinds.into_iter().map(|(count, what)| {
        let counts = doc.pages.iter().map(|p| count(&p.issues)).enumerate();
        let (on, counts): (Vec<usize>, Vec<u32>) = counts.filter(|(_, c)| *c > 0).unzip();
        only_pages(on, &format!("{} {what}", counts.iter().sum::<u32>()))
    })
}

/// Paragraphs with an odd start or end; only many of them are a reason.
fn odd(title: &'static str, list: &[(usize, String)], all: usize, what: &str) -> Finding {
    let found = paged(title, list.to_vec());
    if list.len() > ODD_FREE && list.len() * 100 > all * ODD_PERCENT {
        return found.because(|n| format!("{n} of {all} paragraphs {what}"));
    }
    found
}

/// Everything the report tells beside the counts, in the order of the reasons.
fn findings(f: &Converted) -> Vec<Finding> {
    let (c, facts) = (f.comparison, f.facts);
    let mut out = vec![
        stretches(
            "Missing text",
            &c.lost,
            "of the PDF missing in the EPUB without an explanation",
        ),
        stretches(
            "Added text",
            &c.added,
            "in the EPUB that the PDF does not have",
        ),
        stretches(
            "Moved text",
            &c.moved,
            "at another place than in the PDF without an explanation",
        ),
        stretches(
            "Invisible or turned text, left out",
            &c.hidden,
            "left out because it is invisible or turned",
        ),
    ];
    out.extend(reader_reasons(f.doc));
    let marks = c
        .marks
        .iter()
        .map(|(p, kind, n)| (*p, format!("{n} {kind}")));
    let mut marks = paged("Marks that are gone", marks).because(|_| {
        let n: u32 = c.marks.iter().map(|m| m.2).sum();
        format!("{n} sentence marks, quotation marks or unreadable characters are gone")
    });
    marks.place = Place::Text;
    let (left, harmless): (Vec<&LeftPicture>, Vec<_>) = facts
        .pictures
        .iter()
        .partition(|p| matches!(p.why, PictureWhy::Unread(_)));
    let picture = |p: &LeftPicture| (p.page, left_picture(&p.why));
    let guessed = facts.hyphens.guessed.iter().map(|g| {
        let done = if g.kept { "kept" } else { "joined" };
        (g.page, format!("{} ({done})", g.word))
    });
    let notes = facts.note_problems.iter().map(note_problem).collect();
    let titles = facts.title_mismatches.iter().map(|m| {
        let printed = Some(m.printed.join(" / ")).filter(|p| !p.is_empty());
        let printed = printed.as_deref().unwrap_or("no heading");
        (m.page, format!("“{}”, printed: {printed}", m.title))
    });
    let mut titles = paged("Contents titles that are not printed", titles).because(|n| {
        let titles = many(n, "contents title is", "contents titles are");
        format!("{titles} not printed at the start of the chapter")
    });
    titles.place = Place::Titles;
    let contents = facts.contents_problems.iter().map(contents_problem);
    let contents = contents
        .chain(facts.index_problems.iter().map(index_problem))
        .collect();
    out.extend([
        marks,
        paged("Pictures left out", left.into_iter().map(picture))
            .because(|n| many(n, "picture was", "pictures were") + " left out"),
        paged(
            "Rules and decoration left out",
            harmless.into_iter().map(picture),
        ),
        paged("Hyphens settled by guess", guessed).because(|n| {
            let words = many(n, "word was", "words were");
            format!("{words} divided at a line end, and the hyphen was guessed")
        }),
        paged("Hyphens kept", facts.hyphens.kept.clone()),
        only_pages(
            facts.column_pages.clone(),
            "Two columns were read one after the other and their order was not checked",
        ),
        Finding::new(Place::Notes, "Notes", notes, Vec::new())
            .because(|n| many(n, "note mismatch", "note mismatches")),
        titles,
        Finding::new(Place::Contents, "Contents of the PDF", contents, Vec::new())
            .because(|n| many(n, "problem", "problems") + " with the contents of the PDF"),
    ]);
    let source = match facts.source {
        ChapterSource::Outline => None,
        ChapterSource::PrintedContents => {
            Some("The PDF has no outline; the chapters come from the printed contents.")
        }
        ChapterSource::HeadingStyle => {
            Some("The PDF has no outline; the chapters are guessed from the heading style.")
        }
        ChapterSource::None => Some("The PDF has no outline and no chapters were found."),
    };
    let title = (!f.named.title).then_some("The PDF names no title; the file name is used.");
    let author = (!f.named.author).then_some("The PDF names no author.");
    out.extend(
        [source, title, author]
            .into_iter()
            .flatten()
            .map(|r| Finding {
                reason: Some(r.to_owned()),
                ..only_pages(Vec::new(), "")
            }),
    );
    let all = facts.paragraphs + facts.quotes;
    let (lower, open) = (&facts.lower_starts, &facts.open_ends);
    out.extend([
        odd(
            "Paragraphs that start in lower case",
            lower,
            all,
            "start in lower case",
        ),
        odd(
            "Paragraphs without an end mark",
            open,
            all,
            "end without an end mark",
        ),
        paged("Headings", facts.headings.clone()),
    ]);
    out.extend(removed(facts));
    out
}

/// What the layout left out on purpose; none of it is a reason.
fn removed(facts: &Facts) -> [Finding; 5] {
    let of = |why: Why| {
        let of = facts.removed.iter().filter(move |r| r.why == why);
        of.map(|r| (r.page, r.text.clone()))
    };
    let sections = [(Why::Contents, "Contents"), (Why::Index, "Index")];
    let sections = sections.into_iter().filter_map(|(why, name)| {
        let on = || of(why).map(|r| r.0 + 1);
        let range = match (on().min()?, on().max()?) {
            (a, b) if a == b => format!("page {a}"),
            (a, b) => format!("pages {a} to {b}"),
        };
        Some(format!("{name}, {range}, {} lines", on().count()))
    });
    let titles = of(Why::NotesTitle).chain(of(Why::Title));
    let drawings = of(Why::Drawing).map(|(p, t)| (p, format!("stored as “{}”", t.trim())));
    let mut headers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (page, text) in of(Why::Header).chain(of(Why::BlankNotice)) {
        headers.entry(text).or_default().push(page);
    }
    let headers = headers
        .into_iter()
        .map(|(t, p)| format!("{t} ({})", pages(p)));
    let plain = |title, entries| Finding::new(Place::Layout, title, entries, Vec::new());
    [
        plain("Printed sections left out", sections.collect()),
        paged("Titles left out because they are shown elsewhere", titles),
        paged(
            "Drawings left out, stored in the PDF as a letter or digit",
            drawings,
        ),
        plain("Headers and notices left out", headers.collect()),
        paged("Page numbers left out", of(Why::PageNumber)),
    ]
}

// ---- the report

fn body(f: &Converted, reasons: &[String], lists: &[Finding]) -> String {
    let (facts, c, book) = (f.facts, f.comparison, f.book);
    let mut out = String::from("Reasons\n");
    if reasons.is_empty() {
        out.push_str("- None: nothing needs a look.\n");
    }
    for r in reasons {
        let _ = writeln!(out, "- {r}");
    }
    let yes = |b: bool| if b { "yes" } else { "no" };
    let _ = writeln!(
        out,
        "\nTitle: {}\nAuthor: {}\nOptions: title given {}, author given {}, index kept {}\nWord list: {}\nCover: {}",
        book.title,
        book.author.as_deref().unwrap_or("-"),
        yes(f.request.title.is_some()),
        yes(f.request.author.is_some()),
        yes(f.request.keep_index),
        f.request.word_list.map_or("absent", |_| "used"),
        book.cover.map_or("none", |_| "picture of page 1"),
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
    for l in lists.iter().filter(|l| !l.entries.is_empty()) {
        let n = l.entries.len();
        let _ = writeln!(out, "\n{} ({n})", l.title);
        for e in l.entries.iter().take(LIST) {
            let _ = writeln!(out, "- {e}");
        }
        if n > LIST {
            let _ = writeln!(out, "- {} more entries are not shown", n - LIST);
        }
    }
    out
}

pub fn finished(h: &Head, f: &Converted, epub: Vec<u8>) -> Outcome {
    let mut findings = findings(f);
    let reasons: Vec<String> = findings
        .iter_mut()
        .filter_map(|f| f.reason.take())
        .collect();
    findings.sort_by_key(|f| f.place);
    let verdict = if reasons.is_empty() {
        Verdict::Clean
    } else {
        Verdict::Check
    };
    let report = head(h, verdict, &sha256_hex(&epub)) + &body(f, &reasons, &findings);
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
