//! PDF to EPUB for plain prose books.
//!
//! [`pdf::read`] turns a PDF into a [`Document`] (characters with their place and font facts,
//! pictures, outline). [`layout::convert`] learns the design of the book and turns the document
//! into a [`Book`] plus the facts for the report. [`epub::write`] turns the book into EPUB 3
//! bytes. [`compare::compare`] then holds the finished EPUB against the PDF, and [`report`]
//! gives the verdict. [`run::convert`] is the whole way in memory; only [`cli`] touches files.
//!
//! Nothing is lost silently and nothing uncertain is quiet: whatever the reader leaves out or
//! cannot vouch for shows in [`PageIssues`] or as `page: None` in the outline, whatever the
//! layout removes, moves or guesses shows in [`layout::Facts`], and the comparison trusts
//! neither.

#![forbid(unsafe_code)]

pub mod cli;
pub mod compare;
pub mod epub;
pub mod layout;
pub mod pdf;
pub mod report;
pub mod run;

pub(crate) use layout::excerpt;

use std::fmt;

/// A PDF as the reader sees it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    /// From the document information dictionary; blank is `None`.
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: Vec<Page>,
    /// [`Char::font`] indexes this.
    pub fonts: Vec<Font>,
    /// [`Picture::image`] indexes this; equal pictures are stored once.
    pub images: Vec<Image>,
    /// Depth-first order.
    pub outline: Vec<OutlineEntry>,
    /// A depth, count or loop bound cut the outline.
    pub outline_cut: bool,
}

impl Document {
    /// Whether any page has a visible, usable, non-white-space character. A scan has none.
    pub fn has_text(&self) -> bool {
        self.pages
            .iter()
            .flat_map(|p| &p.chars)
            .any(|c| !c.hidden && TextCount::counts(c.c))
    }
}

/// Usable, non-white-space characters of one page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextCount {
    pub visible: usize,
    /// Drawn in the invisible text mode or, from [`pdf::count_text`], under a picture of the
    /// whole page: the text layer of a scan.
    pub hidden: usize,
}

impl TextCount {
    pub(crate) fn counts(c: char) -> bool {
        !c.is_whitespace() && c != '\u{fffd}'
    }
}

impl From<&Page> for TextCount {
    fn from(page: &Page) -> Self {
        let mut n = TextCount::default();
        for c in page.chars.iter().filter(|c| TextCount::counts(c.c)) {
            *if c.hidden {
                &mut n.hidden
            } else {
                &mut n.visible
            } += 1;
        }
        n
    }
}

/// One page. Coordinates are points, origin at the top left of the visible page (crop box
/// within media box, `/Rotate` applied), `y` downwards.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub width: f32,
    pub height: f32,
    /// In drawing order.
    pub chars: Vec<Char>,
    pub pictures: Vec<Picture>,
    pub issues: PageIssues,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Char {
    /// One Unicode character; U+FFFD when the glyph has no usable value.
    pub c: char,
    /// Left edge.
    pub x0: f32,
    /// Left edge plus advance.
    pub x1: f32,
    /// Baseline.
    pub y: f32,
    /// Drawn size in points.
    pub size: f32,
    pub font: usize,
    pub superscript: bool,
    /// False when rotated, mirrored, skewed beyond about 6 degrees, or written vertically.
    pub upright: bool,
    /// Drawn with the invisible (or clip-only) text mode.
    pub hidden: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Font {
    /// `BaseFont` without the subset prefix; empty when unknown.
    pub name: String,
    /// `None` = unknown.
    pub italic: Option<bool>,
    pub bold: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub image: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutlineEntry {
    pub title: String,
    /// 0 = top.
    pub level: u8,
    /// `None` = target not resolved.
    pub page: Option<usize>,
    /// In page coordinates.
    pub y: Option<f32>,
}

/// What the reader left out or cannot vouch for on one page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageIssues {
    /// Glyphs.
    pub no_font_name: u32,
    /// Glyphs.
    pub no_unicode: u32,
    /// Glyphs of a font whose name or style facts conflict.
    pub conflicting_font: u32,
    /// Text-showing operations whose font is missing or cannot be loaded.
    pub broken_font_text: u32,
    /// Glyphs left out because the same one is already at the same place.
    pub overprinted: u32,
    /// Glyphs left out because they start outside the page box.
    pub off_page: u32,
    /// One short reason per picture that was left out.
    pub pictures: Vec<String>,
    /// Annotations other than Link and Popup; their content is not read.
    pub annotations: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfError {
    NeedsPassword,
    Unreadable(String),
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PdfError::NeedsPassword => f.write_str("the PDF needs a password"),
            PdfError::Unreadable(m) => write!(f, "unreadable PDF: {m}"),
        }
    }
}

impl std::error::Error for PdfError {}

/// The book model the writer takes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    pub title: String,
    pub author: Option<String>,
    pub language: String,
    /// Given by the caller, written as `dc:identifier`.
    pub identifier: String,
    /// Index into `images`.
    pub cover: Option<usize>,
    pub images: Vec<Image>,
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chapter {
    /// `Some` is written as `<h1>` and as a contents entry.
    pub title: Option<String>,
    /// Nesting in the contents, 0 = top.
    pub depth: u8,
    pub blocks: Vec<Block>,
    /// [`Span::note`] indexes this.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// `level` 2 to 6.
    Heading {
        level: u8,
        text: Vec<Span>,
        in_contents: bool,
    },
    Paragraph(Vec<Span>),
    Quote(Vec<Span>),
    /// The text is written as it is; a number, if any, is part of it.
    ListItem {
        depth: u8,
        text: Vec<Span>,
    },
    Image {
        image: usize,
        alt: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    /// `\n` is a line break.
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub superscript: bool,
    pub note: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Note {
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpubError {
    Invalid(String),
}

impl fmt::Display for EpubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EpubError::Invalid(m) => write!(f, "invalid book: {m}"),
        }
    }
}

impl std::error::Error for EpubError {}

#[cfg(test)]
mod tests {
    use datapad_feed::books::{zip, RULE_PX};

    #[test]
    fn limits_match_the_exporter() {
        assert_eq!(crate::epub::MAX_MEMBER, zip::MAX_MEMBER);
        assert_eq!(crate::pdf::images::MAX_BYTES, zip::MAX_MEMBER);
        assert_eq!(crate::layout::pictures::RULE_PX, RULE_PX);
    }
}
