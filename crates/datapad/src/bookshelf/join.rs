//! The Bookshelf join: `cc.db` rows to the exporter index by file stem.

use std::collections::{HashMap, HashSet};

use feeds::models::{BookIndex, BookIndexEntry};

/// One Bookshelf row (WP-5 maps it into ui rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfRow {
    pub title: String,
    pub author: Option<String>,
    /// The `cc.db` path (`None` = index-only, not on the device's stock library).
    pub path: Option<String>,
    /// The exporter book id (`None` = stock hand-off only).
    pub book: Option<String>,
    pub last_access: Option<i64>,
    pub percent: Option<u8>,
}

/// File stem: basename without its last extension (a leading dot is not an extension).
pub(crate) fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Join the `cc.db` rows to the exporter index by exact (byte) file stem. A matched row carries the
/// book id (the first row per book claims it); unmatched rows keep `book: None`. A `biblioteca`
/// entry never matches (its id is not a stem id: a stock document of the same name is another
/// book). Index entries with no row are listed with `path: None`. Order: datapad last-read desc
/// (books with an entry first, `last_read` is book id -> epoch secs), then `p_lastAccess` desc,
/// then title.
pub fn join(
    cc: &[ui::BookEntry],
    index: &BookIndex,
    last_read: &HashMap<String, u64>,
) -> Vec<ShelfRow> {
    let mut by_stem: HashMap<&str, &BookIndexEntry> = HashMap::new();
    for e in index.books.iter().filter(|e| e.collection != "biblioteca") {
        by_stem.entry(e.stem.as_str()).or_insert(e);
    }
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut rows: Vec<ShelfRow> = Vec::new();
    for b in cc {
        let m = by_stem
            .get(stem(&b.path))
            .copied()
            .filter(|e| !claimed.contains(e.id.as_str()));
        if let Some(e) = m {
            claimed.insert(e.id.as_str());
        }
        rows.push(ShelfRow {
            title: b.title.clone(),
            author: b.author.clone(),
            path: Some(b.path.clone()),
            book: m.map(|e| e.id.clone()),
            last_access: b.last_access,
            percent: b.percent,
        });
    }
    for e in &index.books {
        if claimed.insert(e.id.as_str()) {
            rows.push(ShelfRow {
                title: e.title.clone(),
                author: e.author.clone(),
                path: None,
                book: Some(e.id.clone()),
                last_access: None,
                percent: None,
            });
        }
    }
    let read = |r: &ShelfRow| r.book.as_ref().and_then(|id| last_read.get(id)).copied();
    rows.sort_by(|a, b| {
        read(b)
            .cmp(&read(a))
            .then(b.last_access.cmp(&a.last_access))
            .then_with(|| a.title.cmp(&b.title))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::books::test_support::idx;

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02x}")).collect()
    }

    /// cc.db rows through `bookshelf::parse` (no `BookEntry` literal): (path, title, access, pct).
    fn cc(rows: &[(&str, &str, i64, u8)]) -> Vec<ui::BookEntry> {
        let out: String = rows
            .iter()
            .map(|(p, t, a, pc)| {
                format!(
                    "{}|{}|{}|{a}|{pc}|application/x-kfx-ebook\n",
                    hex(p),
                    hex(t),
                    hex("")
                )
            })
            .collect();
        crate::bookshelf::ccdb::parse(&out)
    }

    #[test]
    fn join_by_stem_with_awkward_names() {
        let stems = [
            "A_B_B0123",
            "Zen (and the Art), Vol. 2_B0999",
            "It's a Book_B0555",
            "plain name_B0777",
        ];
        let paths: Vec<String> = stems
            .iter()
            .map(|s| format!("/mnt/us/documents/{s}.kfx"))
            .collect();
        let refs: Vec<(&str, &str, i64, u8)> =
            paths.iter().map(|p| (p.as_str(), "t", 1, 5)).collect();
        let index = idx(&[
            ("i1", "One", stems[0], "r"),
            ("i2", "Two", stems[1], "r"),
            ("i3", "Three", stems[2], "r"),
            ("i4", "Four", stems[3], "r"),
        ]);
        let out = join(&cc(&refs), &index, &HashMap::new());
        assert_eq!(out.len(), 4, "no duplicates: {out:?}");
        for r in &out {
            assert!(r.path.is_some() && r.book.is_some(), "{r:?}");
        }
        let mut ids: Vec<_> = out.iter().filter_map(|r| r.book.clone()).collect();
        ids.sort();
        assert_eq!(ids, ["i1", "i2", "i3", "i4"]);
        assert_eq!(stem("/a/b/c.d.kfx"), "c.d");
        assert_eq!(stem("/a/.hid"), ".hid");
        assert_eq!(stem("/a/noext"), "noext");
    }

    #[test]
    fn a_biblioteca_entry_is_not_the_stock_document_of_its_stem() {
        let c = cc(&[("/mnt/us/documents/Same_B1.kfx", "Stock", 1, 0)]);
        let mut index = idx(&[("lib", "Library", "Same_B1", "r")]);
        index.books[0].collection = "biblioteca".into();
        let out = join(&c, &index, &HashMap::new());
        let got: Vec<(&str, Option<&str>, bool)> = out
            .iter()
            .map(|r| (r.title.as_str(), r.book.as_deref(), r.path.is_some()))
            .collect();
        assert_eq!(
            got,
            [("Stock", None, true), ("Library", Some("lib"), false)]
        );
    }

    #[test]
    fn join_index_only_cc_only_and_order() {
        let c = cc(&[
            ("/mnt/us/documents/Stock_B1.kfx", "Stock", 50, 10),
            ("/mnt/us/documents/Both_B2.kfx", "Both", 10, 20),
            ("/mnt/us/documents/Zed_B3.kfx", "Zed", 90, 30),
        ]);
        let index = idx(&[("b", "Both", "Both_B2", "r"), ("o", "Only", "Only_B9", "r")]);
        let lr = HashMap::from([("b".to_string(), 1000u64)]);
        let out = join(&c, &index, &lr);
        let titles: Vec<&str> = out.iter().map(|r| r.title.as_str()).collect();
        // read first; then last_access desc (Zed 90, Stock 50); index-only (none) last.
        assert_eq!(titles, ["Both", "Zed", "Stock", "Only"]);
        let stock = out.iter().find(|r| r.title == "Stock").unwrap();
        assert_eq!((stock.book.clone(), stock.path.is_some()), (None, true));
        let only = out.iter().find(|r| r.title == "Only").unwrap();
        assert_eq!(only.path, None);
        assert_eq!(only.book.as_deref(), Some("o"));
        let both = &out[0];
        assert_eq!((both.percent, both.last_access), (Some(20), Some(10)));
    }
}
