//! Pages of made-up prose for the layout tests. The body is Courier, whose letters are all
//! 0.6 em wide, so that every line ends exactly where a test wants it.

use crate::common::PdfBuilder;
use pdf_epub::run::{convert, Outcome, Request};

pub const BODY: f32 = 10.0;
pub const LEFT: f32 = 72.0;
pub const LEADING: f32 = 13.0;
/// Letters of a full line.
pub const COLUMNS: usize = 70;

/// Content stream of a page, built line by line; `y` counts from the top.
#[derive(Default, Clone)]
pub struct Sheet {
    pub content: String,
    pub y: f32,
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

/// The n-th made-up word; no two of the first 20,000 are equal.
pub fn word(n: usize) -> String {
    let syllables = [
        "ba", "ke", "mi", "lo", "tu", "ra", "ne", "si", "do", "vu", "pa", "ge", "hi", "zo", "fu",
    ];
    let (mut n, mut w) = (n * 7 + 300, String::new());
    while n > 0 {
        w.push_str(syllables[n % 15]);
        n /= 15;
    }
    w
}

/// Made-up text of exactly `len` letters that starts like a sentence and ends with `end`.
pub fn filler(seed: usize, len: usize, end: &str) -> String {
    let mut t = String::new();
    for n in seed.. {
        if !t.is_empty() {
            t.push(' ');
        }
        t.push_str(&word(n));
        if t.len() >= len {
            break;
        }
    }
    t.truncate(len - end.len());
    let t = t.trim_end().to_owned();
    let pad = "x".repeat(len - end.len() - t.len());
    let mut t = format!("{t}{pad}{end}");
    t[..1].make_ascii_uppercase();
    t
}

impl Sheet {
    pub fn new() -> Self {
        Sheet {
            content: String::new(),
            y: 100.0,
        }
    }

    pub fn put(&mut self, font: &str, size: f32, x: f32, y: f32, text: &str) {
        let y = 792.0 - y;
        self.content.push_str(&format!(
            "BT /{font} {size} Tf 1 0 0 1 {x} {y} Tm ({}) Tj ET\n",
            escape(text)
        ));
    }

    /// One body line, then down by one line.
    pub fn line(&mut self, x: f32, text: &str) -> &mut Self {
        self.put("C", BODY, x, self.y, text);
        self.down(1.0)
    }

    pub fn down(&mut self, lines: f32) -> &mut Self {
        self.y += lines * LEADING;
        self
    }

    /// Text over full lines, the first one indented by two letters.
    pub fn para(&mut self, text: &str) -> &mut Self {
        let (mut x, mut room, mut rest) = (LEFT + 12.0, COLUMNS - 2, text);
        while !rest.is_empty() {
            let cut = if rest.len() <= room {
                rest.len()
            } else {
                rest[..=room].rfind(' ').unwrap_or(room)
            };
            self.line(x, rest[..cut].trim_end());
            rest = rest[cut..].trim_start();
            (x, room) = (LEFT, COLUMNS);
        }
        self
    }

    /// `n` paragraphs of four lines.
    pub fn prose(&mut self, seed: usize, n: usize) -> &mut Self {
        for i in 0..n {
            let s = seed + 40 * i;
            self.line(LEFT + 12.0, &filler(s, COLUMNS - 2, "a"));
            self.line(LEFT, &filler(s + 10, COLUMNS, "b").to_lowercase());
            self.line(LEFT, &filler(s + 20, COLUMNS, "c").to_lowercase());
            self.line(LEFT, &filler(s + 30, 40, ".").to_lowercase());
        }
        self
    }

    pub fn title(&mut self, text: &str) -> &mut Self {
        self.put("B", 20.0, LEFT, self.y, text);
        self.down(3.0)
    }

    /// A raised note mark after `letters` letters of the line above.
    pub fn mark(&mut self, letters: usize, text: &str) -> &mut Self {
        self.put(
            "C",
            6.0,
            LEFT + 6.0 * letters as f32,
            self.y - LEADING - 3.5,
            text,
        );
        self
    }
}

/// Document facts besides the pages.
#[derive(Default, Clone)]
pub struct Setup {
    pub untitled: bool,
    /// Title and page index.
    pub outline: Vec<(&'static str, usize)>,
    pub more_fonts: &'static str,
}

pub fn pdf(sheets: &[Sheet], setup: &Setup) -> Vec<u8> {
    let mut b = PdfBuilder::new();
    let font = |b: &mut PdfBuilder, name: &str| {
        b.add(&format!(
            "<</Type/Font/Subtype/Type1/BaseFont/{name}/Encoding/WinAnsiEncoding>>"
        ))
    };
    let (c, h, i) = (
        font(&mut b, "Courier"),
        font(&mut b, "Helvetica-Bold"),
        font(&mut b, "Courier-Bold"),
    );
    let res = format!(
        "/Font<</C {c} 0 R/B {h} 0 R/CB {i} 0 R{}>>",
        setup.more_fonts
    );
    let pages: Vec<u32> = sheets
        .iter()
        .map(|s| b.page(&res, s.content.as_bytes(), ""))
        .collect();
    if !setup.untitled {
        let n = b.add("<</Title(A Made-Up Book)/Author(Some One)>>");
        b.trailer = format!("/Info {n} 0 R");
    }
    if !setup.outline.is_empty() {
        let root = b.next();
        let n = setup.outline.len() as u32;
        b.add(&format!(
            "<</Type/Outlines/First {} 0 R/Last {} 0 R/Count {n}>>",
            root + 1,
            root + n
        ));
        for (k, (title, page)) in setup.outline.iter().enumerate() {
            let k = k as u32;
            let next = if k + 1 < n {
                format!("/Next {} 0 R", root + k + 2)
            } else {
                String::new()
            };
            b.add(&format!(
                "<</Title({title})/Parent {root} 0 R{next}/Dest[{} 0 R/Fit]>>",
                pages[*page]
            ));
        }
        b.catalog = format!("/Outlines {root} 0 R");
    }
    b.build()
}

pub const WORDS: &str = "organization\nconnect\nchecklist\ngreen\nhouse\norphan\n";

pub fn request() -> Request<'static> {
    Request {
        stem: "book",
        word_list: Some(WORDS),
        tool: "pdf-epub 0.0.0 (test)",
        ..Request::default()
    }
}

pub fn outcome(data: &[u8]) -> Outcome {
    convert(data, &request()).unwrap()
}

/// The lines of one list of the report.
pub fn list(report: &str, title: &str) -> Vec<String> {
    report
        .lines()
        .skip_while(|l| !l.starts_with(title))
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(|l| l.trim_start_matches("- ").to_owned())
        .collect()
}
