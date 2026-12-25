use super::Block;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The standard FNV-1a 64 offset basis.
pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64 of `data`, continuing from `seed` (start from [`FNV_OFFSET`] or a previous hash).
pub fn fnv1a(seed: u64, data: &[u8]) -> u64 {
    let mut h = seed;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The library's collections; each is a top-level folder of the books dir.
pub const COLLECTIONS: [&str; 6] = [
    "standard-ebooks",
    "kindle",
    "classics",
    "series",
    "biblioteca",
    "unsorted",
];

fn short_hash(s: &str) -> String {
    format!("{:016x}", fnv1a(FNV_OFFSET, s.as_bytes()))[..12].to_string()
}

/// Id of a book known by its file stem only (a `cc.db` row): the first 12 hex digits of
/// FNV-1a 64 over the stem. Equals [`library_book_id`] for every book that is not
/// Calibre-shaped.
pub fn book_id(stem: &str) -> String {
    short_hash(stem)
}

/// The collection folder `rel` lies in, if any, and the path components below it.
fn split_collection(rel: &str) -> (Option<&'static str>, Vec<&str>) {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let named = COLLECTIONS
        .into_iter()
        .find(|c| parts.len() > 1 && parts[0] == *c);
    if named.is_some() {
        parts.remove(0);
    }
    (named, parts)
}

/// `<Author>/<Title (number)>/<file>`, at any depth.
fn calibre_shaped(parts: &[&str]) -> bool {
    parts.len() >= 3
        && parts[parts.len() - 2]
            .strip_suffix(')')
            .and_then(|p| p.rsplit_once(" ("))
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Id of the library file at `rel` (relative to the books dir, `/`-separated): a Calibre-shaped
/// path hashes its last three components, any other its file stem ([`book_id`]). The collection
/// folder is not part of it, so a move into or between collections keeps the id.
pub fn library_book_id(rel: &str) -> String {
    let (_, parts) = split_collection(rel);
    if calibre_shaped(&parts) {
        return short_hash(&parts[parts.len() - 3..].join("/"));
    }
    let stem = Path::new(rel).file_stem().unwrap_or_default();
    book_id(&stem.to_string_lossy())
}

/// Collection of the library file at `rel`: its top-level folder when that is one of
/// [`COLLECTIONS`]; else by shape: Calibre-shaped is `biblioteca`, another directory `series`,
/// a loose file `unsorted`.
pub fn library_collection(rel: &str) -> &'static str {
    match split_collection(rel) {
        (Some(c), _) => c,
        (None, parts) if calibre_shaped(&parts) => "biblioteca",
        (None, parts) if parts.len() > 1 => "series",
        _ => "unsorted",
    }
}

// ---- books (exporter `/books/*`) ----
//
// Every char offset below (spans, anchors, counts) is a Unicode scalar (`char`) offset into
// a block's source `text`, never a display or wrapped-line unit.

/// OPF metadata of some books (counts live in the [`Book`] manifest): the answer of
/// `GET /books/lookup.json` ([`book_lookup_path`]) and the device's local index file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndex {
    #[serde(default)]
    pub books: Vec<BookIndexEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndexEntry {
    /// Stable short id ([`library_book_id`]); route segment.
    pub id: String,
    /// Cut by the exporter; the [`Book`] manifest has the full title.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// EPUB file stem (Kindle `title_ASIN`), the join key to the device's `cc.db`.
    pub stem: String,
    /// Revision of the file's content; every `/books/<id>/<rev>/…` route is pinned to it.
    pub rev: String,
    /// One of [`COLLECTIONS`]; empty in an index stored by an older release.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub collection: String,
}

/// Most rows in one [`BookList`]; a larger `limit` is clamped to it.
pub const BOOK_LIST_MAX: u32 = 64;
/// Most ids in one lookup; more are a 400.
pub const BOOK_LOOKUP_MAX: usize = 64;
/// Longest list query `q`, in chars; a longer one is a 400.
pub const BOOK_QUERY_CHARS: usize = 200;

/// `GET /books/collections.json` ([`BOOK_COLLECTIONS_PATH`]): the collections that have books,
/// in [`COLLECTIONS`] order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookCollections {
    pub collections: Vec<BookCollection>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookCollection {
    pub name: String,
    pub books: u32,
}

/// `GET /books/list.json` ([`BookListQuery::path`]): one page of the filtered, sorted list.
/// `total` and `letters` describe the whole filtered list, not the page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookList {
    pub total: u32,
    /// List offset of the first row, as requested.
    pub offset: u32,
    pub books: Vec<BookIndexEntry>,
    /// Ascending; at most 27.
    pub letters: Vec<BookLetter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookLetter {
    /// `A`-`Z`, or `#` for everything else, which sorts first.
    pub letter: char,
    /// List offset of its first entry.
    pub offset: u32,
}

/// The order of a [`BookList`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BookSort {
    #[default]
    Author,
    Title,
}

impl BookSort {
    pub fn as_str(self) -> &'static str {
        match self {
            BookSort::Author => "author",
            BookSort::Title => "title",
        }
    }

    pub fn parse(s: &str) -> Option<BookSort> {
        [BookSort::Author, BookSort::Title]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// The parameters of `GET /books/list.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookListQuery {
    /// One of [`COLLECTIONS`]; `None` = all.
    pub collection: Option<String>,
    pub sort: BookSort,
    pub offset: u32,
    /// 1 to [`BOOK_LIST_MAX`].
    pub limit: u32,
    /// Words that must all occur in title or author, compared by [`fold_text`]; blank = no
    /// filter. At most [`BOOK_QUERY_CHARS`].
    pub q: String,
}

impl Default for BookListQuery {
    fn default() -> Self {
        BookListQuery {
            collection: None,
            sort: BookSort::default(),
            offset: 0,
            limit: BOOK_LIST_MAX,
            q: String::new(),
        }
    }
}

impl BookListQuery {
    /// The request path, relative to the exporter root.
    pub fn path(&self) -> String {
        let mut p = format!(
            "books/list.json?sort={}&offset={}&limit={}",
            self.sort.as_str(),
            self.offset,
            self.limit
        );
        if let Some(c) = &self.collection {
            p.push_str("&collection=");
            p.push_str(&encode_query(c));
        }
        if !self.q.is_empty() {
            p.push_str("&q=");
            p.push_str(&encode_query(&self.q));
        }
        p
    }
}

/// Request path of [`BookCollections`], relative to the exporter root.
pub const BOOK_COLLECTIONS_PATH: &str = "books/collections.json";

/// Request path of the lookup of `ids` (1 to [`BOOK_LOOKUP_MAX`]), relative to the exporter root.
/// The [`BookIndex`] it answers is in request order, without the unknown ids.
pub fn book_lookup_path(ids: &[&str]) -> String {
    let ids: Vec<String> = ids.iter().map(|id| encode_query(id)).collect();
    format!("books/lookup.json?ids={}", ids.join(","))
}

/// Percent-encodes every byte outside the RFC 3986 unreserved set.
fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Lower case without accents (Latin-1, Latin Extended-A, combining marks): the form book titles
/// and authors are sorted and matched in. Other scripts are only lowercased.
pub fn fold_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let plain = match c {
            '\u{300}'..='\u{36f}' => "",
            'à'..='å' | 'ā' | 'ă' | 'ą' => "a",
            'æ' => "ae",
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
            'ð' | 'ď' | 'đ' => "d",
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
            'ĥ' | 'ħ' => "h",
            'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
            'ĳ' => "ij",
            'ĵ' => "j",
            'ķ' | 'ĸ' => "k",
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
            'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => "n",
            'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
            'œ' => "oe",
            'ŕ' | 'ŗ' | 'ř' => "r",
            'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
            'ß' => "ss",
            'ţ' | 'ť' | 'ŧ' => "t",
            'þ' => "th",
            'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
            'ŵ' => "w",
            'ý' | 'ÿ' | 'ŷ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(plain);
    }
    out
}

/// A text position: block `block` of section `section`, `char` chars into its `text`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Anchor {
    pub section: u32,
    pub block: u32,
    pub char: u32,
}

/// `GET /books/<id>/<rev>/book.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub id: String,
    pub rev: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// One entry per `/books/<id>/<rev>/<n>.json`, in reading order.
    #[serde(default)]
    pub sections: Vec<SectionInfo>,
    #[serde(default)]
    pub toc: Vec<TocEntry>,
    /// Footnote/endnote bodies, out of the flow; targets of [`Block::notes`] spans.
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Sum of `text.chars().count()` over every flow block (progress denominator).
    #[serde(default)]
    pub chars: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionInfo {
    /// Flow text chars in the section.
    pub chars: u32,
    /// Image blocks in the section.
    pub images: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntry {
    pub title: String,
    /// Nesting depth, 0 = top.
    #[serde(default)]
    pub level: u8,
    pub anchor: Anchor,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

/// `GET /books/<id>/<rev>/<n>.json`. Image `src` is `<id>/<rev>/img/<k>.pgm`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BookSection {
    pub index: u32,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_ids_ignore_the_collection_folder() {
        // ids in use on the device: FNV of the stem, wherever the file lies
        assert_eq!(book_id("Synth_B000"), "b0f905b85978");
        for rel in [
            "Synth_B000.epub",
            "kindle/Synth_B000.epub",
            "series/Some Saga/Synth_B000.epub",
            "Some Saga/Synth_B000.epub",
            "classics/Title (12)/Synth_B000.epub",
            "A/Title (x1)/Synth_B000.epub",
        ] {
            assert_eq!(library_book_id(rel), "b0f905b85978", "{rel}");
        }
        let calibre = library_book_id("Ana Pérez/Un título (12)/Un título - Ana Pérez.epub");
        assert_eq!(
            calibre,
            library_book_id("biblioteca/Ana Pérez/Un título (12)/Un título - Ana Pérez.epub")
        );
        assert_ne!(
            calibre,
            library_book_id("Ana Pérez/Un título (13)/Un título - Ana Pérez.epub")
        );
        assert_ne!(calibre, book_id("Un título - Ana Pérez"));
    }

    #[test]
    fn collections_come_from_the_folder_then_the_shape() {
        for (rel, want) in [
            ("standard-ebooks/a.epub", "standard-ebooks"),
            ("kindle/a.epub", "kindle"),
            ("classics/A/T (1)/a.epub", "classics"),
            ("series/S/a.epub", "series"),
            ("biblioteca/A/T (1)/a.epub", "biblioteca"),
            ("unsorted/a.epub", "unsorted"),
            ("A/T (1)/a.epub", "biblioteca"),
            ("Saga/a.epub", "series"),
            ("Saga/Part (one)/a.epub", "series"),
            ("a.epub", "unsorted"),
        ] {
            assert_eq!(library_collection(rel), want, "{rel}");
        }
    }

    #[test]
    fn book_contract_round_trips() {
        let book = Book {
            id: "a1".into(),
            rev: "r".into(),
            title: "T".into(),
            author: None,
            sections: vec![SectionInfo {
                chars: 3,
                images: 0,
            }],
            toc: vec![TocEntry {
                title: "C".into(),
                level: 0,
                anchor: Anchor::default(),
            }],
            notes: vec![Note {
                id: "n".into(),
                blocks: vec![],
            }],
            chars: 3,
        };
        let j = serde_json::to_string(&book).unwrap();
        assert!(!j.contains("author"));
        assert_eq!(serde_json::from_str::<Book>(&j).unwrap(), book);
        let idx: BookIndex = serde_json::from_str("{}").unwrap();
        assert!(idx.books.is_empty());
        // an index stored before collections existed
        let old = r#"{"books":[{"id":"a1","title":"T","stem":"s","rev":"r"}]}"#;
        let idx: BookIndex = serde_json::from_str(old).unwrap();
        assert_eq!(idx.books[0].collection, "");
        assert_eq!(serde_json::to_string(&idx).unwrap(), old);
    }

    #[test]
    fn fold_removes_case_and_accents() {
        for (s, want) in [
            ("Pérez Ñandú", "perez nandu"),
            ("Pe\u{301}rez", "perez"),
            ("ŁÓDŹ Øre Œuvre Æon", "lodz ore oeuvre aeon"),
            ("Straße STRAẞE İı", "strasse strasse ii"),
            ("«¿Qué?» 1984 Война", "«¿que?» 1984 война"),
        ] {
            assert_eq!(fold_text(s), want);
        }
        // every letter of both blocks is covered
        for c in ('\u{c0}'..='\u{17f}').filter(|c| !"×÷".contains(*c)) {
            assert!(fold_text(&c.to_string()).is_ascii(), "{c}");
        }
    }
}
