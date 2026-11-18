//! The EPUB library behind `/books/*`: a metadata-only scan of the books dir, lazily parsed
//! books (zip -> OPF -> XHTML -> sections) held in one byte-budgeted LRU, and member images
//! encoded through the shared image cache. No subprocess, no extracted copy on disk.

pub mod opf;
pub mod xhtml;
pub mod xml;
pub mod zip;

use crate::bundle::{encode_pgm, output_dims, probe_bytes, EncodeOpts, Stamp, ENCODER_VERSION};
use feeds::models::{
    Anchor, Block, BlockKind, Book, BookIndex, BookIndexEntry, BookSection, Note, SectionInfo,
    TocEntry,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Default books dir (`serve --books`).
pub const DEFAULT_BOOKS_DIR: &str = "~/books/epub";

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

fn fnv(seed: u64, data: &[u8]) -> u64 {
    data.iter().fold(seed, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Book id: the first 12 hex digits of FNV-1a 64 over the file stem (stable across revs).
pub fn book_id(stem: &str) -> String {
    format!("{:016x}", fnv(0xcbf2_9ce4_8422_2325, stem.as_bytes()))[..12].to_string()
}

/// Book rev: FNV-1a 64 hex over `(len, mtime ns)`, [`BOOKS_FORMAT`] and the image encoder.
pub fn book_rev(st: &Stamp) -> String {
    let ns =
        st.1.duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
    let mut h = fnv(0xcbf2_9ce4_8422_2325, &st.0.to_le_bytes());
    h = fnv(h, &ns.to_le_bytes());
    h = fnv(h, BOOKS_FORMAT.as_bytes());
    h = fnv(h, ENCODER_VERSION.as_bytes());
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
    let zip = zip::Zip::open(path)?;
    let (_, opf) = opf::Opf::read(&zip)?;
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
                || place_image(b, &zip, id, rev, &mut p.images, &mut p.stats);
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
    for t in opf.toc(&zip) {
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
    p.book.title = opf.title.unwrap_or_else(|| stem_of(path));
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

/// A parsed book as served: pre-serialized manifest and sections.
#[derive(Debug)]
pub struct Served {
    pub book_json: String,
    pub sections: Vec<String>,
    pub images: Vec<String>,
    pub bytes: usize,
}

#[derive(Debug, Clone)]
struct Entry {
    meta: BookIndexEntry,
    path: PathBuf,
    stamp: Stamp,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    index_json: String,
    stamps: Vec<(PathBuf, Stamp)>,
    lru: Vec<(String, Arc<Served>, u64)>,
    tick: u64,
    dir_error: bool,
    scanned: bool,
}

/// The books dir state (cheap to share; all methods lock briefly, a parse holds the lock).
pub struct Library {
    dir: PathBuf,
    state: Mutex<State>,
}

const EMPTY_INDEX: &str = "{\"books\":[]}";

pub fn file_stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Library {
    /// A library over `dir`, scanned once now.
    pub fn new(dir: PathBuf) -> Library {
        let lib = Library {
            dir,
            state: Mutex::new(State {
                index_json: EMPTY_INDEX.into(),
                ..State::default()
            }),
        };
        lib.refresh();
        lib
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The `*.epub` files with their stamps, sorted; `Err` if the dir is unreadable.
    fn list(&self) -> Result<Vec<(PathBuf, Stamp)>, String> {
        let rd = std::fs::read_dir(&self.dir).map_err(|e| e.to_string())?;
        let mut v: Vec<(PathBuf, Stamp)> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("epub"))
            })
            .filter_map(|p| Some((p.clone(), file_stamp(&p)?)))
            .collect();
        v.sort();
        Ok(v)
    }

    /// Rescans the dir if any file's `(len, mtime)` changed; metadata only (container + OPF).
    /// An unreadable or missing dir serves an empty index and logs once. Returns whether the
    /// index changed.
    pub fn refresh(&self) -> bool {
        let list = self.list();
        let Ok(mut st) = self.state.lock() else {
            return false;
        };
        let list = match list {
            Ok(l) => {
                st.dir_error = false;
                l
            }
            Err(e) => {
                if !st.dir_error {
                    eprintln!(
                        "datapad-feed: books dir {}: {e} (empty index)",
                        self.dir.display()
                    );
                }
                st.dir_error = true;
                Vec::new()
            }
        };
        if st.scanned && list == st.stamps {
            return false;
        }
        st.scanned = true;
        let old = std::mem::take(&mut st.entries);
        let mut entries: Vec<Entry> = Vec::new();
        for (path, stamp) in &list {
            if let Some(e) = old.iter().find(|e| &e.path == path && e.stamp == *stamp) {
                entries.push(e.clone());
                continue;
            }
            let stem = stem_of(path);
            let id = book_id(&stem);
            if entries.iter().any(|e| e.meta.id == id) {
                eprintln!("datapad-feed: books: id collision for {stem}, skipped");
                continue;
            }
            let meta = zip::Zip::open(path).and_then(|z| opf::Opf::read(&z));
            match meta {
                Ok((_, o)) => entries.push(Entry {
                    meta: BookIndexEntry {
                        id,
                        title: o.title.unwrap_or_else(|| stem.clone()),
                        author: o.author,
                        stem,
                        rev: book_rev(stamp),
                    },
                    path: path.clone(),
                    stamp: *stamp,
                }),
                Err(e) => eprintln!("datapad-feed: books: {stem}: {e}"),
            }
        }
        let idx = BookIndex {
            books: entries.iter().map(|e| e.meta.clone()).collect(),
        };
        st.index_json = serde_json::to_string(&idx).unwrap_or_else(|_| EMPTY_INDEX.into());
        st.stamps = list;
        let live: Vec<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
        st.lru
            .retain(|(k, _, _)| live.iter().any(|id| k.starts_with(id.as_str())));
        st.entries = entries;
        true
    }

    pub fn index_json(&self) -> String {
        self.state
            .lock()
            .map_or_else(|_| EMPTY_INDEX.into(), |s| s.index_json.clone())
    }

    /// `(path, stamp)` of book `id` at `rev`; `None` for an unknown id or a stale rev.
    pub fn locate(&self, id: &str, rev: &str) -> Option<(PathBuf, Stamp)> {
        let st = self.state.lock().ok()?;
        st.entries
            .iter()
            .find(|e| e.meta.id == id && e.meta.rev == rev)
            .map(|e| (e.path.clone(), e.stamp))
    }

    /// The served book `id` at `rev`, parsed on first use and kept in the LRU.
    pub fn served(&self, id: &str, rev: &str) -> Option<Arc<Served>> {
        let (path, stamp) = self.locate(id, rev)?;
        let key = format!("{id}/{rev}");
        let mut st = self.state.lock().ok()?;
        st.tick += 1;
        let t = st.tick;
        if let Some(e) = st.lru.iter_mut().find(|e| e.0 == key) {
            e.2 = t;
            return Some(e.1.clone());
        }
        if file_stamp(&path) != Some(stamp) {
            return None;
        }
        let p = match parse_book(&path, id, rev) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("datapad-feed: books: parse {}: {e}", path.display());
                return None;
            }
        };
        let sections: Vec<String> = p
            .sections
            .iter()
            .filter_map(|s| serde_json::to_string(s).ok())
            .collect();
        let book_json = serde_json::to_string(&p.book).ok()?;
        let bytes = book_json.len() + sections.iter().map(String::len).sum::<usize>();
        let s = Arc::new(Served {
            book_json,
            sections,
            images: p.images,
            bytes,
        });
        if bytes <= BOOKS_BYTES {
            let mut total: usize = st.lru.iter().map(|e| e.1.bytes).sum();
            while total + bytes > BOOKS_BYTES && !st.lru.is_empty() {
                let i = (0..st.lru.len()).min_by_key(|&i| st.lru[i].2).unwrap_or(0);
                total -= st.lru.remove(i).1.bytes;
            }
            st.lru.push((key, s.clone(), t));
        }
        Some(s)
    }

    /// Retained parsed bytes (tests, logs).
    pub fn retained(&self) -> usize {
        self.state
            .lock()
            .map_or(0, |s| s.lru.iter().map(|e| e.1.bytes).sum())
    }

    /// Encodes archive member `member` of the EPUB at `path` (the PGM the manifest dims advertise).
    pub fn encode_image(path: &Path, member: &str) -> Option<Vec<u8>> {
        let bytes = zip::Zip::open(path).ok()?.read(member).ok()?;
        encode_pgm(&bytes).map(|(_, _, pgm)| pgm)
    }

    /// Polls [`Library::refresh`] forever.
    pub fn run(self: Arc<Self>, every: std::time::Duration) {
        loop {
            std::thread::sleep(every);
            if self.refresh() {
                eprintln!("datapad-feed: books index rescanned");
            }
        }
    }
}

/// `probe-books`: per-book counts and diagnostics, then totals.
pub fn probe_books(dir: &Path) -> Result<String, String> {
    let lib = Library::new(dir.to_path_buf());
    let entries = lib.state.lock().map_err(|_| "lock")?.entries.clone();
    let mut out = String::from("stem\tsections\tchars\timages\ttoc\tnote_refs\tnotes\tunresolved_toc\tunresolved_notes\terrors\n");
    let mut tot = [0usize; 8];
    let mut failed = 0;
    for e in &entries {
        match parse_book(&e.path, &e.meta.id, &e.meta.rev) {
            Ok(p) => {
                let row = [
                    p.sections.len(),
                    p.book.chars as usize,
                    p.images.len(),
                    p.book.toc.len(),
                    p.stats.note_refs,
                    p.book.notes.len(),
                    p.stats.unresolved_toc,
                    p.stats.unresolved_notes,
                ];
                for (t, v) in tot.iter_mut().zip(row) {
                    *t += v;
                }
                let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    e.meta.stem,
                    cells.join("\t"),
                    p.stats.errors.len()
                ));
                for err in p.stats.errors.iter().take(3) {
                    out.push_str(&format!("  error: {err}\n"));
                }
            }
            Err(err) => {
                failed += 1;
                out.push_str(&format!("{}\tparse failed: {err}\n", e.meta.stem));
            }
        }
    }
    let cells: Vec<String> = tot.iter().map(ToString::to_string).collect();
    out.push_str(&format!(
        "total {} books ({failed} failed)\t{}\n",
        entries.len(),
        cells.join("\t")
    ));
    Ok(out)
}
