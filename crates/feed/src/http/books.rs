//! The `/books/*` answers. Status order after 405 and 401: no library or no books dir is 404,
//! before the first scan 503, a bad query 400, then the last completed scan.

use super::route::{error, resp, BookRoute, PGM};
use super::{ImageKey, Response, Server};
use crate::books::{Books, Library};
use crate::util::percent_decode_strict;
use feeds::models::{parse_book_lookup, BookFile, BookListQuery, BookPath, QueryParams};

fn params(query: &str) -> Result<QueryParams, &'static str> {
    let decode = |s: &str| percent_decode_strict(&s.replace('+', " "));
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            Some((decode(k)?, decode(v)?))
        })
        .collect::<Option<_>>()
        .map(QueryParams)
        .ok_or("malformed escape")
}

fn json<T: serde::Serialize>(v: &T) -> Response {
    match serde_json::to_string(v) {
        Ok(b) => resp(200, &b),
        Err(e) => {
            eprintln!("datapad-feed: books encode: {e}");
            error(500, "encode failed")
        }
    }
}

impl Server {
    pub(super) fn respond_books(&self, route: &BookRoute<'_>) -> Response {
        let Some(lib) = self.books.as_ref() else {
            return error(404, "not found");
        };
        let catalog = match lib.books() {
            Books::Unavailable => return error(404, "not found"),
            Books::NotScanned => return error(503, "library scan in progress"),
            Books::Ready(c) => c,
        };
        let found = match *route {
            BookRoute::Collections(q) => {
                return params(q).map_or_else(|e| error(400, e), |_| json(&catalog.collections()))
            }
            BookRoute::List(q) => {
                return params(q)
                    .and_then(|p| BookListQuery::parse(&p))
                    .map_or_else(|e| error(400, e), |q| json(&catalog.list(&q)))
            }
            BookRoute::Lookup(q) => {
                return params(q)
                    .and_then(|p| Ok(json(&catalog.lookup(&parse_book_lookup(&p)?))))
                    .unwrap_or_else(|e| error(400, e))
            }
            BookRoute::File(BookPath { id, rev, file }) => match file {
                BookFile::Manifest => lib.served(id, rev).map(|s| resp(200, &s.book_json)),
                BookFile::Section(n) => lib
                    .served(id, rev)
                    .and_then(|s| s.sections.get(n as usize).map(|b| resp(200, b))),
                BookFile::Image(n) => self.book_image(lib, id, rev, n),
            },
        };
        found.unwrap_or_else(|| error(404, "not found"))
    }

    fn book_image(&self, lib: &Library, id: &str, rev: &str, n: u32) -> Option<Response> {
        let book = lib.fresh(id, rev)?;
        let member = lib.parsed(&book)?.images.get(n as usize)?.clone();
        let key = ImageKey::Member(book.path.clone(), member.clone(), rev.to_string());
        let body = self
            .images
            .get_or_encode(key, || lib.encode_image(&book, &member))?;
        Some(Response {
            status: 200,
            content_type: PGM,
            body,
        })
    }
}
