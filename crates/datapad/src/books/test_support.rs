//! Shared test helper for the books and bookshelf-join tests.

use feeds::models::{BookIndex, BookIndexEntry, Collection};

pub(crate) fn idx(v: &[(&str, &str, &str, &str)]) -> BookIndex {
    BookIndex {
        books: v
            .iter()
            .map(|(id, title, stem, rev)| BookIndexEntry {
                id: id.to_string(),
                title: title.to_string(),
                author: None,
                stem: stem.to_string(),
                rev: rev.to_string(),
                collection: Collection::default(),
            })
            .collect(),
    }
}
