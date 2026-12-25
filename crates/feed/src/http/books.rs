//! The `/books/*` answers. Status order after 405 and 401: no library or no books dir is 404,
//! before the first scan 503, a bad query 400, then the last completed scan.

use super::route::{error, resp, BookRoute, PGM};
use super::{ImageKey, Response, Server};
use crate::books::{valid_hex, Books, Library};
use crate::util::percent_decode_strict;
use feeds::models::{
    BookListQuery, BookSort, BOOK_LIST_MAX, BOOK_LOOKUP_MAX, BOOK_QUERY_CHARS, COLLECTIONS,
};

/// Decoded query parameters, in request order.
struct Params(Vec<(String, String)>);

impl Params {
    fn parse(query: &str) -> Result<Params, &'static str> {
        let decode = |s: &str| percent_decode_strict(&s.replace('+', " "));
        query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                Some((decode(k)?, decode(v)?))
            })
            .collect::<Option<_>>()
            .map(Params)
            .ok_or("malformed escape")
    }

    /// The first parameter called `name`.
    fn get(&self, name: &str) -> Option<&str> {
        let found = self.0.iter().find(|(k, _)| k == name);
        found.map(|(_, v)| v.as_str())
    }

    /// Decimal digits only; a number past `u32` saturates.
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

fn list_query(p: &Params) -> Result<BookListQuery, &'static str> {
    let collection = p.get("collection").map(str::to_string);
    if collection
        .as_ref()
        .is_some_and(|c| !COLLECTIONS.contains(&c.as_str()))
    {
        return Err("unknown collection");
    }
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

fn lookup_ids(p: &Params) -> Result<Vec<&str>, &'static str> {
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
                return Params::parse(q)
                    .map_or_else(|e| error(400, e), |_| json(&catalog.collections()))
            }
            BookRoute::List(q) => {
                return Params::parse(q)
                    .and_then(|p| list_query(&p))
                    .map_or_else(|e| error(400, e), |q| json(&catalog.list(&q)))
            }
            BookRoute::Lookup(q) => {
                return Params::parse(q)
                    .and_then(|p| Ok(json(&catalog.lookup(&lookup_ids(&p)?))))
                    .unwrap_or_else(|e| error(400, e))
            }
            BookRoute::Manifest(id, rev) => lib.served(id, rev).map(|s| resp(200, &s.book_json)),
            BookRoute::Section(id, rev, n) => lib
                .served(id, rev)
                .and_then(|s| s.sections.get(n as usize).map(|b| resp(200, b))),
            BookRoute::Image(id, rev, n) => self.book_image(lib, id, rev, n),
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
