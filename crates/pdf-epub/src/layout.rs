//! Layout rules: [`Document`] to [`Book`]. Everything about the design of the book is learned
//! from the book; no rule names a book, a font or a page.
//!
//! Whatever a rule removes, moves or guesses goes into [`Facts`]. A rule that cannot decide
//! keeps the text.

mod assemble;
mod blocks;
mod footnotes;
mod furniture;
mod hyphens;
mod learn;
mod lines;
mod marker;
mod notes;
pub(crate) mod pictures;
mod sections;

pub use hyphens::{Guess, HyphenFacts};

use crate::{Book, Document};
use learn::{family, Learned, Style};
use std::collections::BTreeMap;

/// What the caller decides.
#[derive(Debug, Clone, Default)]
pub struct Options<'a> {
    pub title: String,
    pub author: Option<String>,
    pub identifier: String,
    pub keep_index: bool,
    /// One word per line; `None` when this machine has no word list.
    pub word_list: Option<&'a str>,
}

/// Why text of the PDF is not in the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Header,
    PageNumber,
    BlankNotice,
    Contents,
    Index,
    /// The title of a notes section whose notes all became links, or one of its group titles.
    NotesTitle,
    /// A printed title equal to the title the contents give, apart from its place.
    Title,
    /// A logo or ornament that a symbol font draws in the place of a letter or digit.
    Drawing,
}

#[derive(Debug, Clone)]
pub struct Removed {
    pub page: usize,
    pub text: String,
    pub why: Why,
}

/// Text that stands at another place in the book than in the PDF.
#[derive(Debug, Clone)]
pub struct Moved {
    pub first: usize,
    pub last: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChapterSource {
    Outline,
    PrintedContents,
    HeadingStyle,
    #[default]
    None,
}

/// Why a picture of the PDF is not in the book.
#[derive(Debug, Clone)]
pub enum PictureWhy {
    /// Content that could not be taken over, with the reason of the reader.
    Unread(String),
    Rule,
    /// Part of the page design, at one place on this many pages.
    Decoration(usize),
    /// Behind text, on more than one page.
    Background,
}

#[derive(Debug, Clone)]
pub struct LeftPicture {
    pub page: usize,
    pub why: PictureWhy,
}

/// What was wrong with the outline or the printed contents; numbers are pages.
#[derive(Debug, Clone)]
pub enum ContentsProblem {
    /// The outline is damaged or too large.
    Cut,
    /// A list without a heading was taken for the printed contents.
    NoHeading(usize),
    NoPage(String),
    NoTitle(usize),
    /// The title of a heading below the chapters is not on its page.
    NotPrinted(String, usize),
    /// A printed chapter title the outline leaves out.
    Added(String, usize),
    /// A title of the printed contents that the text does not have.
    NotInText(String),
}

#[derive(Debug, Clone)]
pub enum IndexProblem {
    /// A page left out with the index that does not have its form.
    OddPage(usize),
    /// A section with the name of an index but not its form, and its page.
    Kept(String, usize),
}

/// Superscript numbers of a chapter and numbers of its notes that do not match.
#[derive(Debug, Clone)]
pub struct Mismatch {
    pub no_note: Vec<u32>,
    pub no_reference: Vec<u32>,
    pub twice: Vec<u32>,
}

/// An `Option` is the title of a chapter; `None` is the text before the first one.
#[derive(Debug, Clone)]
pub enum NoteProblem {
    /// A note at the foot of this page has no mark in the text.
    NoMark(usize, String),
    /// Superscript numbers, and no notes for them.
    NoNotes(Option<String>, Vec<u32>),
    NotLinked(Option<String>, Mismatch),
    /// Linked, although the notes stand under this other title.
    OtherTitle(Option<String>, String),
    /// This many notes under this title, and no chapter refers to them.
    NoChapter(usize, String),
}

/// A contents title that the PDF does not print at the start of the chapter.
#[derive(Debug, Clone)]
pub struct TitleMismatch {
    pub page: usize,
    pub title: String,
    /// The headings that stand there.
    pub printed: Vec<String>,
}

/// What happened, as data; the report words it. Page indices count from 0.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub removed: Vec<Removed>,
    pub moved: Vec<Moved>,
    /// Contents titles that the PDF does not print at their place.
    pub added_titles: Vec<String>,
    pub source: ChapterSource,
    pub contents_problems: Vec<ContentsProblem>,
    pub index_problems: Vec<IndexProblem>,
    pub title_mismatches: Vec<TitleMismatch>,
    /// Page and excerpt, as in `lower_starts` and `open_ends`.
    pub headings: Vec<(usize, String)>,
    pub hyphens: HyphenFacts,
    pub pictures: Vec<LeftPicture>,
    pub note_problems: Vec<NoteProblem>,
    pub note_refs: usize,
    pub notes: usize,
    pub quotes: usize,
    pub items: usize,
    pub paragraphs: usize,
    pub lower_starts: Vec<(usize, String)>,
    pub open_ends: Vec<(usize, String)>,
    /// Pages read as two columns.
    pub column_pages: Vec<usize>,
}

/// Text in one style.
#[derive(Debug, Clone, Default, PartialEq)]
struct Piece {
    text: String,
    bold: bool,
    italic: bool,
    sup: bool,
    /// Index into the foot notes of the whole book.
    note: Option<usize>,
}

impl Piece {
    fn plain(text: &str) -> Self {
        Piece {
            text: text.to_owned(),
            ..Piece::default()
        }
    }
}

/// Appends a piece, joining it to the last one when the style is the same.
fn push_piece(pieces: &mut Vec<Piece>, p: Piece) {
    match pieces.last_mut() {
        Some(l) if (l.bold, l.italic, l.sup, l.note) == (p.bold, p.italic, p.sup, p.note) => {
            l.text.push_str(&p.text);
        }
        _ => pieces.push(p),
    }
}

fn text_of(pieces: &[Piece]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

/// One line of one column.
#[derive(Debug, Clone)]
struct Line {
    page: usize,
    x0: f32,
    x1: f32,
    y: f32,
    size: f32,
    font: usize,
    pieces: Vec<Piece>,
    text: String,
}

impl Line {
    fn style(&self) -> Style {
        Style::new(self.size, self.font)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Heading {
        level: u8,
        in_contents: bool,
    },
    Paragraph,
    Quote,
    Item,
    /// A term and its meaning from a two-column list.
    Row,
}

/// A block of text.
#[derive(Debug, Clone)]
struct Blk {
    kind: Kind,
    pieces: Vec<Piece>,
    first: usize,
    last: usize,
    size: f32,
    x0: f32,
    /// Left edge of the last line after the first.
    run_on: Option<f32>,
    /// The last line ends well before the right edge.
    short: bool,
}

impl Blk {
    fn text(&self) -> String {
        text_of(&self.pieces)
    }

    fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Paragraph | Kind::Quote | Kind::Item)
    }

    fn is_heading(&self) -> bool {
        matches!(self.kind, Kind::Heading { .. })
    }
}

/// What a chapter is made of.
#[derive(Debug, Clone)]
enum Element {
    Text(Blk),
    Image { image: usize, page: usize },
}

impl Element {
    fn text(&self) -> Option<&Blk> {
        match self {
            Element::Text(b) => Some(b),
            Element::Image { .. } => None,
        }
    }

    fn text_mut(&mut self) -> Option<&mut Blk> {
        match self {
            Element::Text(b) => Some(b),
            Element::Image { .. } => None,
        }
    }

    fn is_heading(&self) -> bool {
        self.text().is_some_and(Blk::is_heading)
    }

    fn last_page(&self) -> usize {
        match self {
            Element::Text(b) => b.last,
            Element::Image { page, .. } => *page,
        }
    }
}

/// A chapter before it becomes part of the book.
#[derive(Debug, Default)]
struct Part {
    /// Index of the planned start; `None` for the text before the first one.
    start: Option<usize>,
    elements: Vec<Element>,
    /// Notes by printed number, once references and notes match one to one.
    linked: BTreeMap<u32, Vec<Blk>>,
}

fn is_bullet(c: char) -> bool {
    matches!(
        c,
        '•' | '▪'
            | '■'
            | '●'
            | '◦'
            | '‣'
            | '∙'
            | '·'
            | '○'
            | '□'
            | '➢'
            | '✓'
            | '❖'
            | '\u{fffd}'
    ) || ('\u{e000}'..='\u{f8ff}').contains(&c)
}

/// Letters and digits only, in lower case.
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether the text ends like a finished sentence.
fn ends_sentence(s: &str) -> bool {
    s.trim_end()
        .ends_with(['.', '!', '?', ':', ';', '”', '"', '’', '\'', ')', ']', '…'])
}

/// A short piece of `s` for the report.
pub(crate) fn excerpt(s: &str, n: usize) -> String {
    let mut out: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((i, _)) = out.char_indices().nth(n) {
        out.truncate(i);
        out.push('…');
    }
    out
}

/// Converts a document. The book passes the writer unless there is no text at all.
pub fn convert(doc: &Document, options: &Options) -> (Book, Facts) {
    let mut facts = Facts::default();
    let mut pages = lines::read(doc);
    let learned = Learned::new(&pages, doc);
    furniture::remove(&mut pages, doc, &learned, &mut facts);
    let (cover, pictures) = pictures::place(doc, &pages, &mut facts);
    let starts = sections::plan(doc, &mut pages, &learned, options.keep_index, &mut facts);
    let hyphens = hyphens::Hyphens::new(&pages, options.word_list);
    let built = blocks::build(doc, pages, &learned, &starts, pictures, hyphens, &mut facts);
    let book = assemble::book(doc, options, cover, &starts, built, &mut facts);
    (book, facts)
}
