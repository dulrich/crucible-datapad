use super::Block;
use serde::{Deserialize, Serialize};

// ---- books (exporter `/books/*`) ----
//
// Every char offset below (spans, anchors, counts) is a Unicode scalar (`char`) offset into
// a block's source `text`, never a display or wrapped-line unit.

/// `GET /books/index.json`: OPF metadata only (counts live in the [`Book`] manifest).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndex {
    #[serde(default)]
    pub books: Vec<BookIndexEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndexEntry {
    /// Stable short id (hash of the file stem); route segment.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// EPUB file stem (Kindle `title_ASIN`), the join key to the device's `cc.db`.
    pub stem: String,
    /// Revision of the file; every `/books/<id>/<rev>/…` route is pinned to it.
    pub rev: String,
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
    }
}
