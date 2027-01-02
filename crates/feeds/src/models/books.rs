use super::Block;
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::ops::Deref;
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

/// A collection of the library, on the wire and on disk its name. It reads as that name
/// (`Deref`, `Display`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum Collection {
    StandardEbooks,
    Kindle,
    Classics,
    Series,
    Biblioteca,
    Unsorted,
    /// A name this build does not know, kept as it is. Empty (the default) in an index stored by
    /// an older release.
    Other(String),
}

/// The known collections, in display order; each is a top-level folder of the books dir.
pub const COLLECTIONS: [Collection; 6] = [
    Collection::StandardEbooks,
    Collection::Kindle,
    Collection::Classics,
    Collection::Series,
    Collection::Biblioteca,
    Collection::Unsorted,
];

impl Collection {
    pub fn as_str(&self) -> &str {
        match self {
            Collection::StandardEbooks => "standard-ebooks",
            Collection::Kindle => "kindle",
            Collection::Classics => "classics",
            Collection::Series => "series",
            Collection::Biblioteca => "biblioteca",
            Collection::Unsorted => "unsorted",
            Collection::Other(name) => name,
        }
    }

    /// The one of [`COLLECTIONS`] called `name`.
    pub fn known(name: &str) -> Option<Collection> {
        COLLECTIONS.into_iter().find(|c| c.as_str() == name)
    }
}

impl Default for Collection {
    fn default() -> Self {
        Collection::Other(String::new())
    }
}

impl Deref for Collection {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Collection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

impl From<String> for Collection {
    fn from(name: String) -> Self {
        Collection::known(&name).unwrap_or(Collection::Other(name))
    }
}

impl From<&str> for Collection {
    fn from(name: &str) -> Self {
        name.to_string().into()
    }
}

impl PartialEq<&str> for Collection {
    fn eq(&self, name: &&str) -> bool {
        self.as_str() == *name
    }
}

impl Serialize for Collection {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self)
    }
}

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
fn split_collection(rel: &str) -> (Option<Collection>, Vec<&str>) {
    let mut parts: Vec<&str> = rel.split('/').collect();
    let named = Collection::known(parts[0]).filter(|_| parts.len() > 1);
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
pub fn library_collection(rel: &str) -> Collection {
    match split_collection(rel) {
        (Some(c), _) => c,
        (None, parts) if calibre_shaped(&parts) => Collection::Biblioteca,
        (None, parts) if parts.len() > 1 => Collection::Series,
        _ => Collection::Unsorted,
    }
}

// ---- the rev-pinned routes ----

/// Check of the ids and revs in a route: 1-32 lowercase hex digits.
pub fn valid_hex(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A file of one book rev: `book.json`, `<n>.json` or `img/<n>.pgm` (its `Display` form).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookFile {
    /// A [`Book`].
    Manifest,
    /// A [`BookSection`].
    Section(u32),
    Image(u32),
}

impl BookFile {
    fn parse(s: &str) -> Option<BookFile> {
        if s == "book.json" {
            return Some(BookFile::Manifest);
        }
        match s.strip_prefix("img/") {
            Some(n) => path_number(n.strip_suffix(".pgm")?).map(BookFile::Image),
            None => path_number(s.strip_suffix(".json")?).map(BookFile::Section),
        }
    }
}

impl fmt::Display for BookFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BookFile::Manifest => f.write_str("book.json"),
            BookFile::Section(n) => write!(f, "{n}.json"),
            BookFile::Image(n) => write!(f, "img/{n}.pgm"),
        }
    }
}

/// A number in a path: ASCII digits only (no sign, no leading zero but `0`), as a `u32`. The
/// list query has its own, laxer grammar ([`QueryParams`]).
fn path_number(d: &str) -> Option<u32> {
    let ok =
        !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) && (d == "0" || !d.starts_with('0'));
    ok.then(|| d.parse().ok()).flatten()
}

/// `<id>/<rev>/<file>` (its `Display` form), the path of a file under `books/` and the `src` of
/// an image block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BookPath<'a> {
    pub id: &'a str,
    pub rev: &'a str,
    pub file: BookFile,
}

impl<'a> BookPath<'a> {
    /// `None` unless id and rev are [`valid_hex`] and the rest is exactly one [`BookFile`]
    /// (traversal, encodings and extra segments are not).
    pub fn parse(path: &'a str) -> Option<BookPath<'a>> {
        let (id, rest) = path.split_once('/')?;
        let (rev, file) = rest.split_once('/')?;
        if !valid_hex(id) || !valid_hex(rev) {
            return None;
        }
        let file = BookFile::parse(file)?;
        Some(BookPath { id, rev, file })
    }

    /// The file `path` names, only if it lies in exactly this book and rev.
    pub fn file_in(id: &str, rev: &str, path: &str) -> Option<BookFile> {
        let rest = path.strip_prefix(id)?.strip_prefix('/')?;
        BookFile::parse(rest.strip_prefix(rev)?.strip_prefix('/')?)
    }

    /// The request path, relative to the exporter root.
    pub fn route(&self) -> String {
        format!("books/{self}")
    }
}

impl fmt::Display for BookPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.id, self.rev, self.file)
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
    /// Revision of the file's content; every [`BookPath`] is pinned to it.
    pub rev: String,
    #[serde(default, skip_serializing_if = "str::is_empty")]
    pub collection: Collection,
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
    pub name: Collection,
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
    pub collection: Option<Collection>,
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

    /// Reads the parameters [`BookListQuery::path`] writes, each of them optional; `Err` says
    /// what is wrong (a 400).
    pub fn parse(p: &QueryParams) -> Result<BookListQuery, &'static str> {
        let collection = match p.get("collection") {
            None => None,
            Some(c) => Some(Collection::known(c).ok_or("unknown collection")?),
        };
        let sort = match p.get("sort") {
            None => BookSort::default(),
            Some(s) => BookSort::parse(s).ok_or("unknown sort")?,
        };
        let limit = p.number("limit", BOOK_LIST_MAX)?.min(BOOK_LIST_MAX);
        if limit == 0 {
            return Err("limit is 0");
        }
        let q = p.get("q").unwrap_or_default().to_string();
        if q.chars().count() > BOOK_QUERY_CHARS {
            return Err("q is too long");
        }
        Ok(BookListQuery {
            collection,
            sort,
            offset: p.number("offset", 0)?,
            limit,
            q,
        })
    }
}

/// The percent-decoded `(name, value)` parameters of a query, in request order.
pub struct QueryParams(pub Vec<(String, String)>);

impl QueryParams {
    /// The first parameter called `name`.
    fn get(&self, name: &str) -> Option<&str> {
        let found = self.0.iter().find(|(k, _)| k == name);
        found.map(|(_, v)| v.as_str())
    }

    /// Decimal digits only, leading zeros allowed; a number past `u32` saturates.
    fn number(&self, name: &str, default: u32) -> Result<u32, &'static str> {
        match self.get(name) {
            None => Ok(default),
            Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(v.parse().unwrap_or(u32::MAX))
            }
            Some(_) => Err("malformed number"),
        }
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

/// The ids of a [`book_lookup_path`] query; `Err` says what is wrong (a 400).
pub fn parse_book_lookup(p: &QueryParams) -> Result<Vec<&str>, &'static str> {
    let ids: Vec<&str> = match p.get("ids") {
        None | Some("") => return Err("no ids"),
        Some(v) => v.split(',').collect(),
    };
    if ids.len() > BOOK_LOOKUP_MAX {
        return Err("too many ids");
    }
    if !ids.iter().all(|id| valid_hex(id)) {
        return Err("invalid id");
    }
    Ok(ids)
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

/// [`BookFile::Manifest`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub id: String,
    pub rev: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// One entry per [`BookFile::Section`], in reading order.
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

/// [`BookFile::Section`]. Image `src` is the [`BookPath`] of a [`BookFile::Image`].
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
    fn a_collection_of_any_name_loads_and_is_stored_as_it_was() {
        for c in COLLECTIONS {
            assert_eq!(Collection::from(c.as_str()), c);
            assert!(!matches!(c, Collection::Other(_)));
        }
        let json = r#"{"collections":[{"name":"kindle","books":2},{"name":"Mangas","books":1},{"name":"","books":0}]}"#;
        let got: BookCollections = serde_json::from_str(json).unwrap();
        let names: Vec<&Collection> = got.collections.iter().map(|c| &c.name).collect();
        let want = [
            Collection::Kindle,
            Collection::Other("Mangas".into()),
            Collection::default(),
        ];
        assert_eq!(names, want.iter().collect::<Vec<_>>());
        assert_eq!(serde_json::to_string(&got).unwrap(), json);
        let json =
            r#"{"books":[{"id":"a1","title":"T","stem":"s","rev":"r","collection":"Mangas"}]}"#;
        let got: BookIndex = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&got).unwrap(), json);
    }

    #[test]
    fn book_paths_round_trip() {
        let (id, rev) = ("b0f905b85978", "0123456789abcdef");
        for (file, name) in [
            (BookFile::Manifest, "book.json"),
            (BookFile::Section(0), "0.json"),
            (BookFile::Section(120), "120.json"),
            (BookFile::Image(0), "img/0.pgm"),
            (BookFile::Image(u32::MAX), "img/4294967295.pgm"),
        ] {
            let path = BookPath { id, rev, file };
            let text = path.to_string();
            assert_eq!(text, format!("{id}/{rev}/{name}"));
            assert_eq!(path.route(), format!("books/{text}"));
            assert_eq!(BookPath::parse(&text), Some(path));
            assert_eq!(BookPath::file_in(id, rev, &text), Some(file));
            assert_eq!(BookPath::file_in(id, "0123", &text), None);
        }
    }

    #[test]
    fn malformed_book_paths_are_rejected() {
        let long = format!("{}/1/book.json", "a".repeat(33));
        for path in [
            // numbers
            "a1/b2/00.json",
            "a1/b2/01.json",
            "a1/b2/+1.json",
            "a1/b2/.json",
            "a1/b2/4294967296.json",
            "a1/b2/img/07.pgm",
            "a1/b2/img/x.pgm",
            "a1/b2/img/1.json",
            "a1/b2/1.pgm",
            // ids and revs
            "A1/b2/book.json",
            "g1/b2/book.json",
            "a1/r2/book.json",
            "../b2/book.json",
            "/b2/book.json",
            "a1//book.json",
            &long,
            // segments
            "",
            "a1",
            "a1/b2",
            "a1/b2/",
            "a1/book.json",
            "a1/b2/c3/book.json",
            "a1/b2/book.json/",
            "a1/b2/1.json/x",
            "a1/b2/img/1.pgm/x",
            "a1/b2/img/../1.pgm",
            "/a1/b2/book.json",
        ] {
            assert_eq!(BookPath::parse(path), None, "{path}");
        }
    }

    #[test]
    fn a_list_query_reports_its_first_error_in_a_fixed_order() {
        let long = "x".repeat(BOOK_QUERY_CHARS + 1);
        let mut params: Vec<(String, String)> = [
            ("offset", "x"),
            ("q", &long),
            ("limit", "0"),
            ("sort", "rev"),
            ("collection", "originals"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into();
        for want in [
            "unknown collection",
            "unknown sort",
            "limit is 0",
            "q is too long",
            "malformed number",
        ] {
            let p = QueryParams(params.clone());
            assert_eq!(BookListQuery::parse(&p), Err(want));
            params.pop();
        }
        let p = QueryParams(params);
        assert_eq!(BookListQuery::parse(&p), Ok(BookListQuery::default()));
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
