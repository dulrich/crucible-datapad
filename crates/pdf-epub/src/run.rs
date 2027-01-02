//! One conversion in memory: bytes of a PDF to bytes of an EPUB and the report.

use crate::compare::{compare, Claims, Declared};
use crate::layout::{self, Moved, Options, Removed};
use crate::report::{self, Verdict};
use crate::{epub, pdf, PdfError, TextCount};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// What the caller decides; blank values count as not given.
#[derive(Debug, Clone, Default)]
pub struct Request<'a> {
    pub stem: &'a str,
    pub title: Option<&'a str>,
    pub author: Option<&'a str>,
    pub keep_index: bool,
    /// One word per line.
    pub word_list: Option<&'a str>,
    /// `pdf-epub <version> (<build id>)`.
    pub tool: &'a str,
}

/// What the report says about the run as a whole.
pub struct Outcome {
    pub verdict: Verdict,
    pub reasons: Vec<String>,
    /// `None` when refused.
    pub epub: Option<Vec<u8>>,
    pub report: String,
    pub stats: report::Stats,
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn given(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

fn claims(facts: &layout::Facts) -> Claims {
    let removed = |r: &Removed| Declared {
        first: r.page,
        last: r.page,
        text: r.text.clone(),
    };
    let moved = |m: &Moved| Declared {
        first: m.first,
        last: m.last,
        text: m.text.clone(),
    };
    Claims {
        removed: facts.removed.iter().map(removed).collect(),
        moved: facts.moved.iter().map(moved).collect(),
        added: facts.added_titles.clone(),
    }
}

/// Converts `data`. An error is a defect of this tool, not of the PDF.
pub fn convert(data: &[u8], request: &Request) -> Result<Outcome, String> {
    let pdf_sha = sha256_hex(data);
    let head = report::Head {
        stem: request.stem,
        pdf_sha256: &pdf_sha,
        tool: request.tool,
    };
    let pdf = match pdf::open(data.to_vec()) {
        Ok(p) => p,
        Err(e) => {
            let why = match e {
                PdfError::NeedsPassword => "The PDF needs a password to open.".to_owned(),
                PdfError::Unreadable(m) => format!("The PDF cannot be read: {m}."),
            };
            return Ok(report::refused(&head, why));
        }
    };
    // A scan goes before its pictures are decoded, which takes minutes. Counting stops early
    // only when there is enough text, so a refusal has seen every page.
    let pages = pdf.pages().len();
    let counts = pdf::count_text(&pdf, |seen| report::has_enough_text(seen, pages));
    if let Some(why) = report::scan_reason(&counts) {
        return Ok(report::refused(&head, why));
    }
    let doc = pdf::read(&pdf);
    // The full read also leaves out doubled glyphs and those off the page.
    let counts: Vec<TextCount> = doc.pages.iter().map(TextCount::from).collect();
    if let Some(why) = report::scan_reason(&counts) {
        return Ok(report::refused(&head, why));
    }
    let title = given(request.title).or_else(|| given(doc.title.as_deref()));
    let author = given(request.author).or_else(|| given(doc.author.as_deref()));
    let named = report::Named {
        title: title.is_some(),
        author: author.is_some(),
    };
    let options = Options {
        title: title.unwrap_or_else(|| request.stem.to_owned()),
        author,
        identifier: format!("urn:sha256:{pdf_sha}"),
        keep_index: request.keep_index,
        word_list: request.word_list,
    };
    let (book, facts) = layout::convert(&doc, &options);
    if let Some(why) = report::shape_reason(&book, &facts) {
        return Ok(report::refused(&head, why));
    }
    let bytes = epub::write(&book).map_err(|e| e.to_string())?;
    let comparison = compare(&doc, &bytes, &claims(&facts))?;
    Ok(report::finished(
        &head,
        &report::Converted {
            doc: &doc,
            book: &book,
            facts: &facts,
            comparison: &comparison,
            request,
            named,
        },
        bytes,
    ))
}
