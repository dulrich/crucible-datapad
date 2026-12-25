//! The EPUB library behind `/books/*`: a background metadata-only scan of the books dir
//! ([`Library`]), lazily parsed books (zip -> OPF -> XHTML -> sections, [`parse_book`]) held in
//! one byte-budgeted LRU, and member images encoded through the shared image cache. No
//! subprocess, no extracted copy on disk.

mod browse;
mod library;
pub mod opf;
pub mod xhtml;
pub mod xml;
pub mod zip;

use crate::bundle::{output_dims, probe_bytes, EncodeOpts, ENCODER_VERSION};
use crate::util::{fnv1a, FNV_OFFSET};
use feeds::models::{Anchor, Block, BlockKind, Book, BookSection, Note, SectionInfo, TocEntry};
use std::collections::HashMap;
use std::path::Path;

pub use library::{
    probe_books, Books, Catalog, Counts, Entry, FailedFile, Library, Meta, Served, BOOKS_POLL,
};

/// Section bound in flow text chars. Measured on the host (`ui::ItemLayout::new`, portrait,
/// preset 1, release): a 40,000-char section lays out in about the time of a 60,000-char
/// long-form reading item, the largest the queue realistically holds (see WP-2 report).
pub const SECTION_CHARS: usize = 40_000;
/// Section bound in image blocks: the per-item cap reading items already use
/// ([`crate::bundle::MAX_IMAGES_PER_ITEM`]).
pub const SECTION_IMAGES: usize = 24;
/// Images with either source dimension at or below this are rules/spacers and dropped.
pub const RULE_PX: u32 = 4;
/// The one books byte budget: retained parsed books (their serialized JSON) are evicted
/// least-recently-used past this. A parse's transient work adds at most one inflated member
/// ([`zip::MAX_MEMBER`], 16 MiB) plus the book being built. Sized into the unit's headroom:
/// 400 MiB `MemoryHigh` - 267 MiB measured plateau (notes + 96 MiB image cache) = 133 MiB;
/// 48 MiB retained + ~40 MiB worst transient leaves ~45 MiB slack.
pub const BOOKS_BYTES: usize = 48 * 1024 * 1024;
/// Part of every rev: bump when parsing or sectioning changes the served bytes.
pub const BOOKS_FORMAT: &str = "books-1";

/// Book rev: FNV-1a 64 hex over the archive's content digest ([`zip::Zip::digest`]),
/// [`BOOKS_FORMAT`] and the image encoder. A copy, a move or a new mtime keeps it.
pub fn book_rev(digest: u64) -> String {
    let mut h = fnv1a(FNV_OFFSET, &digest.to_le_bytes());
    h = fnv1a(h, BOOKS_FORMAT.as_bytes());
    h = fnv1a(h, ENCODER_VERSION.as_bytes());
    format!("{h:016x}")
}

/// Route-segment check for ids and revs: 1-32 lowercase hex digits.
pub fn valid_hex(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Parse diagnostics (probe-books, the corpus gate).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub note_refs: usize,
    pub unresolved_notes: usize,
    pub unresolved_toc: usize,
    pub images_dropped: usize,
    pub errors: Vec<String>,
}

/// A fully parsed book.
#[derive(Debug, Default)]
pub struct Parsed {
    pub book: Book,
    pub sections: Vec<BookSection>,
    /// Image route `n` -> archive member.
    pub images: Vec<String>,
    pub stats: Stats,
}

/// Re-based spans of `[a, b)` from spans over the whole text.
fn clip<T: Clone>(spans: &[(u32, u32, T)], a: u32, b: u32) -> Vec<(u32, u32, T)> {
    spans
        .iter()
        .filter(|s| s.0 < b && s.1 > a)
        .map(|s| (s.0.max(a) - a, s.1.min(b) - a, s.2.clone()))
        .collect()
}

fn pairs(v: &[(u32, u32)]) -> Vec<(u32, u32, ())> {
    v.iter().map(|&(s, e)| (s, e, ())).collect()
}

fn unpair(v: Vec<(u32, u32, ())>) -> Vec<(u32, u32)> {
    v.into_iter().map(|(s, e, ())| (s, e)).collect()
}

/// Splits a text block longer than `max` chars at a sentence, else a word, else a hard
/// boundary; spans are re-based into each piece. Returns `(piece, start char)`; the single
/// whitespace char at a cut is dropped.
pub fn split_block(b: &Block, max: usize) -> Vec<(Block, u32)> {
    let c: Vec<char> = b.text.chars().collect();
    if c.len() <= max || b.kind == BlockKind::Image {
        return vec![(b.clone(), 0)];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < c.len() {
        let (end, next) = if c.len() - start <= max {
            (c.len(), c.len())
        } else {
            let lim = start + max;
            let sentence = (start + max / 2..lim).rev().find(|&p| {
                c[p].is_whitespace() && matches!(c[p - 1], '.' | '!' | '?' | '…' | '”' | '"')
            });
            let word = || (start + 1..lim).rev().find(|&p| c[p].is_whitespace());
            match sentence.or_else(word) {
                Some(p) => (p, p + 1),
                None => (lim, lim),
            }
        };
        let (a, e) = (start as u32, end as u32);
        let mut p = b.clone();
        p.text = c[start..end].iter().collect();
        p.bold = unpair(clip(&pairs(&b.bold), a, e));
        p.italic = unpair(clip(&pairs(&b.italic), a, e));
        p.notes = clip(&b.notes, a, e);
        out.push((p, a));
        start = next;
    }
    out
}

/// Where each doc-local block landed: `(section, block, start char, piece chars)` per piece.
type Placement = Vec<Vec<(u32, u32, u32, u32)>>;

struct Sections {
    out: Vec<Vec<Block>>,
    chars: usize,
    images: usize,
}

impl Sections {
    fn place(&mut self, doc: Vec<Block>) -> Placement {
        let mut placed = Vec::with_capacity(doc.len());
        let mut fresh = true;
        for b in doc {
            let mut pieces = Vec::new();
            for (p, start) in split_block(&b, SECTION_CHARS) {
                let (n, img) = (
                    p.text.chars().count(),
                    usize::from(p.kind == BlockKind::Image),
                );
                if fresh || self.chars + n > SECTION_CHARS || self.images + img > SECTION_IMAGES {
                    self.out.push(Vec::new());
                    (self.chars, self.images, fresh) = (0, 0, false);
                }
                self.chars += n;
                self.images += img;
                let sec = self.out.len() - 1;
                pieces.push((sec as u32, self.out[sec].len() as u32, start, n as u32));
                self.out[sec].push(p);
            }
            placed.push(pieces);
        }
        placed
    }
}

/// Image blocks: probe each member, drop rules and undecodable ones, number the rest (one
/// route per distinct member). `None` = drop the block.
fn place_image(
    b: &mut Block,
    zip: &zip::Zip,
    id: &str,
    rev: &str,
    images: &mut Vec<String>,
    stats: &mut Stats,
) -> bool {
    let Some(member) = b.src.take() else {
        return false;
    };
    let dims = match zip.read(&member) {
        Ok(bytes) => probe_bytes(&bytes),
        Err(e) => {
            stats.errors.push(e);
            None
        }
    };
    let Some((sw, sh)) = dims.filter(|&(w, h)| w > RULE_PX && h > RULE_PX) else {
        stats.images_dropped += 1;
        return false;
    };
    let (w, h) = output_dims(sw, sh, &EncodeOpts::default());
    let n = images.iter().position(|m| *m == member).unwrap_or_else(|| {
        images.push(member);
        images.len() - 1
    });
    b.src = Some(format!("{id}/{rev}/img/{n}.pgm"));
    (b.w, b.h) = (Some(w), Some(h));
    true
}

/// Parses the EPUB at `path` into a manifest and its sections.
pub fn parse_book(path: &Path, id: &str, rev: &str) -> Result<Parsed, String> {
    parse_zip(&zip::Zip::open(path)?, &stem_of(path), id, rev)
}

/// [`parse_book`] over an open archive; `stem` is the title of a book whose OPF has none.
fn parse_zip(zip: &zip::Zip, stem: &str, id: &str, rev: &str) -> Result<Parsed, String> {
    let (_, opf) = opf::Opf::read(zip)?;
    let mut css = xhtml::Css::default();
    for c in &opf.css {
        if let Ok(s) = zip.text(c) {
            css.add(&s);
        }
    }
    let mut p = Parsed::default();
    let mut secs = Sections {
        out: Vec::new(),
        chars: 0,
        images: 0,
    };
    let mut anchors: HashMap<String, Anchor> = HashMap::new();
    let mut note_bodies: Vec<(String, Vec<Block>)> = Vec::new();
    let mut aliases: Vec<(String, String)> = Vec::new();
    for member in &opf.spine {
        let src = match zip.text(member) {
            Ok(s) => s,
            Err(e) => {
                p.stats.errors.push(e);
                continue;
            }
        };
        let mut doc = xhtml::parse_doc(member, &src, &css);
        drop(src);
        // drop rule/undecodable images; `shift[i]` = kept blocks before doc block `i`
        let mut shift = Vec::with_capacity(doc.blocks.len() + 1);
        let mut kept = 0u32;
        doc.blocks.retain_mut(|b| {
            shift.push(kept);
            let keep = b.kind != BlockKind::Image
                || place_image(b, zip, id, rev, &mut p.images, &mut p.stats);
            kept += u32::from(keep);
            keep
        });
        shift.push(kept);
        for a in &mut doc.anchors {
            a.1 = shift.get(a.1 as usize).copied().unwrap_or(kept);
        }
        let first = secs.out.len() as u32;
        let nblocks = doc.blocks.len();
        let placed = secs.place(doc.blocks);
        let next = secs.out.len() as u32;
        anchors.insert(
            member.clone(),
            Anchor {
                section: first,
                block: 0,
                char: 0,
            },
        );
        for (key, blk, ch) in doc.anchors {
            let a = match placed.get(blk as usize) {
                Some(pieces) => {
                    let &(s, b, st, n) = pieces
                        .iter()
                        .rev()
                        .find(|pc| pc.2 <= ch)
                        .unwrap_or(&pieces[0]);
                    Anchor {
                        section: s,
                        block: b,
                        char: (ch - st.min(ch)).min(n),
                    }
                }
                None if blk as usize >= nblocks => Anchor {
                    section: next,
                    block: 0,
                    char: 0,
                },
                None => continue,
            };
            anchors.entry(key).or_insert(a);
        }
        note_bodies.extend(doc.notes);
        aliases.extend(doc.note_alias);
    }
    // anchors past the last section (a trailing empty doc) clamp to the end
    let last = secs.out.len().saturating_sub(1) as u32;
    for a in anchors.values_mut() {
        if a.section > last {
            *a = Anchor {
                section: last,
                block: secs
                    .out
                    .get(last as usize)
                    .map_or(0, |s| s.len().saturating_sub(1)) as u32,
                char: 0,
            };
        }
    }
    // notes: raw `member#id` keys -> `n<k>`
    // a fragment-less ref (`href="note.xhtml"`) names the first note of that document
    let mut note_ids: HashMap<String, String> = HashMap::new();
    for (k, (key, _)) in note_bodies.iter().enumerate() {
        note_ids
            .entry(key.clone())
            .or_insert_with(|| format!("n{k}"));
        let doc = key.split('#').next().unwrap_or("");
        note_ids
            .entry(doc.to_string())
            .or_insert_with(|| format!("n{k}"));
    }
    for (alias, key) in aliases {
        if let Some(id) = note_ids.get(&key).cloned() {
            note_ids.entry(alias).or_insert(id);
        }
    }
    let fix = |b: &mut Block, stats: &mut Stats| {
        stats.note_refs += b.notes.len();
        b.notes.retain_mut(|n| match note_ids.get(&n.2) {
            Some(id) => {
                n.2 = id.clone();
                true
            }
            None => {
                stats.unresolved_notes += 1;
                false
            }
        });
    };
    for b in secs.out.iter_mut().flatten() {
        fix(b, &mut p.stats);
    }
    for (k, (_, mut blocks)) in note_bodies.into_iter().enumerate() {
        blocks.iter_mut().for_each(|b| fix(b, &mut p.stats));
        p.book.notes.push(Note {
            id: format!("n{k}"),
            blocks,
        });
    }
    for t in opf.toc(zip) {
        let file = t.href.split('#').next().unwrap_or("");
        match anchors.get(&t.href).or_else(|| anchors.get(file)) {
            Some(&anchor) => p.book.toc.push(TocEntry {
                title: t.title,
                level: t.level,
                anchor,
            }),
            None => p.stats.unresolved_toc += 1,
        }
    }
    p.book.id = id.to_string();
    p.book.rev = rev.to_string();
    p.book.title = opf.title.unwrap_or_else(|| stem.to_string());
    p.book.author = opf.author;
    for (i, blocks) in secs.out.into_iter().enumerate() {
        let chars: usize = blocks.iter().map(|b| b.text.chars().count()).sum();
        let images = blocks.iter().filter(|b| b.kind == BlockKind::Image).count();
        p.book.chars += chars as u64;
        p.book.sections.push(SectionInfo {
            chars: chars as u32,
            images: images as u32,
        });
        p.sections.push(BookSection {
            index: i as u32,
            blocks,
        });
    }
    Ok(p)
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}
