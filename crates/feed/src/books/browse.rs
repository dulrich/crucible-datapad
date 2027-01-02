//! Browsing the [`Catalog`]: collections, the sorted and filtered list, the lookup by id. Sort
//! keys and both orders are built with the catalog; a request walks the list at most once.

use super::library::Catalog;
use super::scan::Entry;
use feeds::models::{
    fold_text, BookCollection, BookCollections, BookIndex, BookIndexEntry, BookLetter, BookList,
    BookListQuery, BookSort,
};
use std::collections::HashSet;
use std::sync::Arc;

/// Longest title and author of an entry, in chars. With at most 4 bytes a char, a 250-byte stem
/// of control characters (6 bytes each as JSON) and about 120 bytes of field names, id, rev and
/// collection, a row is under 3 KiB, so 64 rows and the letters stay under 192 KiB.
pub(super) const TITLE_CHARS: usize = 200;
pub(super) const AUTHOR_CHARS: usize = 120;

/// `s` without control characters and outer whitespace, cut to `max` chars; `None` if nothing is
/// left.
pub(super) fn clean(s: &str, max: usize) -> Option<String> {
    let s: String = s
        .chars()
        .filter(|c| !c.is_control())
        .skip_while(|c| c.is_whitespace())
        .take(max)
        .collect();
    let s = s.trim_end();
    (!s.is_empty()).then(|| s.to_string())
}

/// The folded ([`fold_text`]) texts of one entry.
#[derive(Debug)]
pub(super) struct SortText {
    /// `<title>\n<author>`, what a query word is looked up in; no word spans the newline.
    text: String,
    title_len: usize,
    /// The `file-as` form if there is one, else the author.
    author: String,
}

impl SortText {
    pub(super) fn new(meta: &BookIndexEntry, author_file_as: Option<&str>) -> SortText {
        let author = meta.author.as_deref().unwrap_or_default();
        let mut text = fold_text(&meta.title);
        let title_len = text.len();
        text.push('\n');
        text.push_str(&fold_text(author));
        SortText {
            text,
            title_len,
            author: fold_text(author_file_as.unwrap_or(author)),
        }
    }

    /// `(key, tie-break)` in the order `sort`.
    fn keys(&self, sort: BookSort) -> (&str, &str) {
        let title = &self.text[..self.title_len];
        match sort {
            BookSort::Author => (&self.author, title),
            BookSort::Title => (title, &self.author),
        }
    }

    /// The letter group in the order `sort`; `#` is less than every letter.
    fn letter(&self, sort: BookSort) -> char {
        match self.keys(sort).0.chars().next() {
            Some(c @ 'a'..='z') => c.to_ascii_uppercase(),
            _ => '#',
        }
    }
}

/// Indices into the catalog's books, once per [`BookSort`].
#[derive(Debug, Default)]
pub(super) struct Orders {
    author: Vec<usize>,
    title: Vec<usize>,
}

impl Orders {
    pub(super) fn of(books: &[Arc<Entry>]) -> Orders {
        let sorted = |sort| {
            let mut v: Vec<usize> = (0..books.len()).collect();
            v.sort_unstable_by_key(|&i| {
                let e = &books[i];
                (e.sort.letter(sort), e.sort.keys(sort), &e.meta.id)
            });
            v
        };
        Orders {
            author: sorted(BookSort::Author),
            title: sorted(BookSort::Title),
        }
    }
}

impl Catalog {
    /// The collections with at least one served book.
    pub fn collections(&self) -> BookCollections {
        let counts = self.counts().into_iter();
        BookCollections {
            collections: counts
                .filter(|(_, c)| c.served > 0)
                .map(|(name, c)| BookCollection {
                    name,
                    books: c.served as u32,
                })
                .collect(),
        }
    }

    /// The page `q` asks for; `q.limit` is taken as it is.
    pub fn list(&self, q: &BookListQuery) -> BookList {
        let folded = fold_text(&q.q);
        let words: Vec<&str> = folded.split_whitespace().collect();
        let order = match q.sort {
            BookSort::Author => &self.orders.author,
            BookSort::Title => &self.orders.title,
        };
        let mut out = BookList {
            offset: q.offset,
            ..BookList::default()
        };
        for &i in order {
            let e = &self.books()[i];
            if q.collection
                .as_ref()
                .is_some_and(|c| *c != e.meta.collection)
                || !words.iter().all(|w| e.sort.text.contains(w))
            {
                continue;
            }
            let letter = e.sort.letter(q.sort);
            if out.letters.last().is_none_or(|l| l.letter != letter) {
                out.letters.push(BookLetter {
                    letter,
                    offset: out.total,
                });
            }
            if out.total >= q.offset && out.books.len() < q.limit as usize {
                out.books.push(e.meta.clone());
            }
            out.total += 1;
        }
        out
    }

    /// The entries of `ids` in that order; unknown and repeated ids are left out.
    pub fn lookup(&self, ids: &[&str]) -> BookIndex {
        let mut seen = HashSet::new();
        BookIndex {
            books: ids
                .iter()
                .filter(|id| seen.insert(**id))
                .filter_map(|id| self.get(id))
                .map(|e| e.meta.clone())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::books::{Books, Library, Meta};
    use crate::http::Server;
    use feeds::models::{
        book_lookup_path, Collection, BOOK_COLLECTIONS_PATH, BOOK_LIST_MAX, BOOK_LOOKUP_MAX,
        COLLECTIONS,
    };
    use std::path::Path;

    /// The largest body of the browse routes.
    const BODY_MAX: usize = 256 * 1024;

    /// `(path in the library, title, author)`.
    type Row = (String, String, Option<String>);

    fn row(rel: &str, title: &str, author: &str) -> Row {
        let author = (!author.is_empty()).then(|| author.to_string());
        (rel.into(), title.into(), author)
    }

    /// A server over a scanned library of `rows`, without real EPUBs.
    fn serve(name: &str, rows: &[Row]) -> (Server, Arc<Catalog>) {
        let d = std::env::temp_dir().join(format!("dpfeed-browse-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (rel, ..) in rows {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let lib = Arc::new(Library::new(d.clone()));
        lib.refresh_with(&|p: &Path| {
            let rel = p.strip_prefix(&d).unwrap().to_str().unwrap();
            let (_, title, author) = rows.iter().find(|r| r.0 == rel).unwrap();
            Ok(Meta {
                title: Some(title.clone()),
                author: author.clone(),
                rev: "0123456789abcdef".into(),
                ..Meta::default()
            })
        });
        let Books::Ready(c) = lib.books() else {
            panic!("not scanned");
        };
        assert_eq!(c.books().len(), rows.len());
        (Server::new("t".into(), Arc::default()).with_books(lib), c)
    }

    /// GET of a builder path.
    fn get(s: &mut Server, path: &str) -> (u16, Vec<u8>) {
        let r = s.handle("GET", &format!("/{path}"), Some("Bearer t"));
        (r.status, r.body)
    }

    fn list(s: &mut Server, q: &BookListQuery) -> BookList {
        let (status, body) = get(s, &q.path());
        assert_eq!(status, 200, "{}", q.path());
        serde_json::from_slice(&body).unwrap()
    }

    fn search(s: &mut Server, q: &str) -> Vec<String> {
        let q = BookListQuery {
            q: q.into(),
            ..BookListQuery::default()
        };
        list(s, &q).books.into_iter().map(|b| b.title).collect()
    }

    fn library() -> Vec<Row> {
        let titles = ["Ágora", "zorro", "1984", "¿Qué?", "Ñu", "Война", "Éxodo"];
        let authors = ["Ana Pérez", "", "Óscar Ruiz", "zed", "\"Q\"", "Łem"];
        (0..200)
            .map(|i| {
                let c = &COLLECTIONS[i % 2];
                let (t, a) = (titles[i % titles.len()], authors[i % authors.len()]);
                row(&format!("{c}/b{i}.epub"), &format!("{t} {}", i % 9), a)
            })
            .collect()
    }

    #[test]
    fn largest_bodies_stay_within_the_cap() {
        let (title, author) = ("\u{1}\u{1f600}".repeat(400), "\u{1f600}\u{7f}".repeat(400));
        let rows: Vec<Row> = (0..BOOK_LIST_MAX as usize + 27)
            .map(|i| {
                // the longest file name, all of it escaped as \u00XX but the last 2 digits
                let rel = format!("standard-ebooks/{}{i:02}.epub", "\u{1}".repeat(248));
                // every letter group, `#` included
                let first = char::from(b'`' + (i % 27) as u8);
                row(&rel, &format!("{first}{title}"), &author)
            })
            .collect();
        let (mut s, c) = serve("cap", &rows);
        let q = BookListQuery {
            sort: BookSort::Title,
            ..BookListQuery::default()
        };
        let page = list(&mut s, &q);
        assert_eq!(page.books.len(), BOOK_LIST_MAX as usize);
        assert_eq!(page.letters.len(), 27);
        let e = &page.books[0];
        assert_eq!(e.title.chars().count(), TITLE_CHARS);
        assert_eq!(e.author.as_ref().unwrap().chars().count(), AUTHOR_CHARS);
        let ids: Vec<&str> = c.books().iter().map(|e| e.meta.id.as_str()).collect();
        for path in [q.path(), book_lookup_path(&ids[..BOOK_LOOKUP_MAX])] {
            let len = get(&mut s, &path).1.len();
            assert!((160 * 1024..=BODY_MAX).contains(&len), "{len}: {path}");
        }
    }

    #[test]
    fn a_query_matches_words_across_title_and_author_without_accents() {
        let (mut s, _) = serve(
            "query",
            &[
                row("a.epub", "La sombra & el viento", "Ana Pérez"),
                row("b.epub", "Perezoso", "Bo Li"),
                row("c.epub", "Otro", "Cid"),
            ],
        );
        assert_eq!(search(&mut s, "perez").len(), 2);
        assert_eq!(search(&mut s, "PÉREZ  sombra"), ["La sombra & el viento"]);
        // space, accent and `&` survive the builder and the router
        assert_eq!(search(&mut s, "& pérez"), ["La sombra & el viento"]);
        assert_eq!(search(&mut s, "perez otro"), [""; 0]);
        assert_eq!(search(&mut s, " \t").len(), 3);
        let plus = get(&mut s, "books/list.json?q=ana+sombra&q=otro&x=1").1;
        let plus: BookList = serde_json::from_slice(&plus).unwrap();
        assert_eq!(plus.total, 1, "`+` is a space, the first `q` wins");
    }

    #[test]
    fn letters_and_pages_cover_the_list_in_both_orders() {
        let (mut s, c) = serve("letters", &library());
        for sort in [BookSort::Author, BookSort::Title] {
            for (collection, q) in [(None, ""), (Some("kindle"), ""), (Some("kindle"), "e")] {
                let mut query = BookListQuery {
                    collection: collection.map(Collection::from),
                    sort,
                    limit: 7,
                    q: q.into(),
                    ..BookListQuery::default()
                };
                let first = list(&mut s, &query);
                let mut all = first.books.clone();
                while (all.len() as u32) < first.total {
                    query.offset = all.len() as u32;
                    let page = list(&mut s, &query);
                    assert_eq!((&page.letters, page.total), (&first.letters, first.total));
                    assert!(!page.books.is_empty());
                    all.extend(page.books);
                }
                let ids: HashSet<&str> = all.iter().map(|b| b.id.as_str()).collect();
                assert_eq!(ids.len(), all.len(), "a repeated row");
                let wanted = |b: &BookIndexEntry| {
                    collection.is_none_or(|c| b.collection == c)
                        && (fold_text(&b.title).contains(q)
                            || fold_text(b.author.as_deref().unwrap_or("")).contains(q))
                };
                let want = c.books().iter().filter(|e| wanted(&e.meta));
                let want: HashSet<&str> = want.map(|e| e.meta.id.as_str()).collect();
                assert_eq!(ids, want);
                // the first row of each run of equal letters, computed from the shown fields
                let mut letters: Vec<BookLetter> = Vec::new();
                for (offset, b) in (0..).zip(&all) {
                    let shown = match sort {
                        BookSort::Author => b.author.as_deref().unwrap_or(""),
                        BookSort::Title => &b.title,
                    };
                    let letter = fold_text(shown).chars().next().unwrap_or('#');
                    let letter = match letter.to_ascii_uppercase() {
                        l @ 'A'..='Z' => l,
                        _ => '#',
                    };
                    if letters.last().is_none_or(|l| l.letter != letter) {
                        letters.push(BookLetter { letter, offset });
                    }
                }
                assert_eq!(letters, first.letters);
                assert!(letters.is_sorted_by_key(|l| l.letter), "{letters:?}");
                query.offset = first.total;
                let end = list(&mut s, &query);
                assert!(end.books.is_empty() && end.total == first.total);
            }
        }
    }

    #[test]
    fn collections_and_lookup_answer_from_the_catalog() {
        let (mut s, _) = serve(
            "lookup",
            &[
                row("unsorted/u.epub", "U", ""),
                row("kindle/k1.epub", "K1", "A"),
                row("kindle/k2.epub", "K2", "A"),
            ],
        );
        assert_eq!(
            String::from_utf8(get(&mut s, BOOK_COLLECTIONS_PATH).1).unwrap(),
            r#"{"collections":[{"name":"kindle","books":2},{"name":"unsorted","books":1}]}"#
        );
        let id = feeds::models::book_id;
        let (k2, u) = (id("k2"), id("u"));
        let path = book_lookup_path(&[&k2, "0123456789ab", &u, &k2]);
        let got: BookIndex = serde_json::from_slice(&get(&mut s, &path).1).unwrap();
        let ids: Vec<&str> = got.books.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, [k2, u]);
        assert_eq!(got.books[1].collection, "unsorted");
    }

    #[test]
    fn list_numbers_may_have_leading_zeros() {
        let rows = ["a", "b", "c", "d"].map(|t| row(&format!("{t}.epub"), t, ""));
        let (mut s, _) = serve("zeros", &rows);
        let (status, body) = get(&mut s, "books/list.json?offset=01&limit=0002");
        assert_eq!(status, 200);
        let page: BookList = serde_json::from_slice(&body).unwrap();
        let titles: Vec<&str> = page.books.iter().map(|b| b.title.as_str()).collect();
        assert_eq!((page.offset, page.total, titles), (1, 4, vec!["b", "c"]));
    }

    #[test]
    fn bad_queries_are_400() {
        let (mut s, _) = serve("bad", &[row("a.epub", "A", "")]);
        let id = "0123456789ab";
        for (n, status) in [(BOOK_LOOKUP_MAX, 200), (BOOK_LOOKUP_MAX + 1, 400)] {
            assert_eq!(get(&mut s, &book_lookup_path(&vec![id; n])).0, status);
        }
        for (query, status) in [
            ("list.json?q=%zz", 400),
            ("list.json?q=%2", 400),
            ("list.json?q=%ff", 400),
            ("collections.json?x=%", 400),
            ("list.json?offset=-1", 400),
            ("list.json?offset=", 400),
            ("list.json?limit=1x", 400),
            ("list.json?limit=0", 400),
            ("list.json?sort=rev", 400),
            ("list.json?collection=originals", 400),
            ("lookup.json", 400),
            ("lookup.json?ids=", 400),
            ("lookup.json?ids=0123,", 400),
            ("lookup.json?ids=../x", 400),
            ("list.json?limit=99999999999&offset=99999999999", 200),
            ("list.json?x=1&sort=title&sort=rev", 200),
        ] {
            assert_eq!(get(&mut s, &format!("books/{query}")).0, status, "{query}");
        }
        for (n, status) in [(200, 200), (201, 400)] {
            let q = BookListQuery {
                q: "é".repeat(n),
                ..BookListQuery::default()
            };
            assert_eq!(get(&mut s, &q.path()).0, status);
        }
    }
}
