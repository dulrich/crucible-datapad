//! Request-line routing: path -> [`Route`], and the small JSON response helpers.

use super::Response;
use crate::books::valid_hex;
use feeds::models::{parse_away_src, parse_image_src, valid_item_id, Orientation};

pub(super) const JSON: &str = "application/json";
pub(super) const PGM: &str = "image/x-portable-graymap";

pub(super) fn resp(status: u16, body: &str) -> Response {
    Response {
        status,
        content_type: JSON,
        body: body.as_bytes().to_vec(),
    }
}

/// `/reading/<id>/read` -> `id` (query stripped); `None` for any other path.
pub(super) fn post_id(path: &str) -> Option<&str> {
    let path = path.split('?').next()?;
    let id = path.strip_prefix("/reading/")?.strip_suffix("/read")?;
    valid_item_id(id).then_some(id)
}

/// What a request addresses, parsed once from method + path (query stripped, except
/// for the browse routes of [`BookRoute`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route<'a> {
    Reading(ReadingRoute<'a>),
    Books(BookRoute<'a>),
    Away(AwayRoute<'a>),
    MarkRead(&'a str),
    Fleet,
    NotFound,
    MethodNotAllowed,
}

/// `/reading/*` GET routes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReadingRoute<'a> {
    Index,
    Doc(&'a str),
    Image(&'a str, u32),
}

/// `/books/*` routes; the first three carry their raw query string.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BookRoute<'a> {
    Collections(&'a str),
    List(&'a str),
    Lookup(&'a str),
    Manifest(&'a str, &'a str),
    Section(&'a str, &'a str, u32),
    Image(&'a str, &'a str, u32),
}

/// `/away/*` routes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AwayRoute<'a> {
    Index,
    Image(&'a str, Orientation),
}

impl<'a> Route<'a> {
    /// `POST` of the mark-read path is the one write route; every other non-`GET` is
    /// [`Route::MethodNotAllowed`]; a `GET` of anything unknown is [`Route::NotFound`].
    pub(super) fn parse(method: &str, path: &'a str) -> Route<'a> {
        if method == "POST" {
            if let Some(id) = post_id(path) {
                return Route::MarkRead(id);
            }
        }
        if method != "GET" {
            return Route::MethodNotAllowed;
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        if path == "/fleet.json" {
            return Route::Fleet;
        }
        if let Some(rest) = path.strip_prefix("/away/") {
            if rest == "index.json" {
                return Route::Away(AwayRoute::Index);
            }
            return parse_away_src(rest).map_or(Route::NotFound, |(id, o)| {
                Route::Away(AwayRoute::Image(id, o))
            });
        }
        if let Some(rest) = path.strip_prefix("/books/") {
            return parse_book_route(rest, query).map_or(Route::NotFound, Route::Books);
        }
        let Some(name) = path.strip_prefix("/reading/") else {
            return Route::NotFound;
        };
        if name.contains('/') {
            return parse_image_src(name).map_or(Route::NotFound, |(id, n)| {
                Route::Reading(ReadingRoute::Image(id, n))
            });
        }
        match name.strip_suffix(".json") {
            Some("index") => Route::Reading(ReadingRoute::Index),
            Some(stem) if valid_item_id(stem) => Route::Reading(ReadingRoute::Doc(stem)),
            _ => Route::NotFound,
        }
    }
}

/// `<n>` + `ext`: ASCII digits only (no sign, no leading zero but `0`), as a `u32`.
pub(super) fn route_num(s: &str, ext: &str) -> Option<u32> {
    let d = s.strip_suffix(ext)?;
    let ok =
        !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()) && (d == "0" || !d.starts_with('0'));
    ok.then(|| d.parse().ok()).flatten()
}

/// `/books/` routes: `collections.json`, `list.json`, `lookup.json`, `<id>/<rev>/book.json`, `<id>/<rev>/<n>.json`,
/// `<id>/<rev>/img/<n>.pgm`; ids and revs are lowercase hex, anything else (traversal,
/// encodings, extra segments) is `None`.
pub(super) fn parse_book_route<'a>(rest: &'a str, query: &'a str) -> Option<BookRoute<'a>> {
    match rest {
        "collections.json" => return Some(BookRoute::Collections(query)),
        "list.json" => return Some(BookRoute::List(query)),
        "lookup.json" => return Some(BookRoute::Lookup(query)),
        _ => {}
    }
    let seg: Vec<&str> = rest.split('/').collect();
    let (id, rev) = match seg.as_slice() {
        [id, rev, ..] if valid_hex(id) && valid_hex(rev) => (*id, *rev),
        _ => return None,
    };
    match seg[2..] {
        ["book.json"] => Some(BookRoute::Manifest(id, rev)),
        [n] => route_num(n, ".json").map(|n| BookRoute::Section(id, rev, n)),
        ["img", n] => route_num(n, ".pgm").map(|n| BookRoute::Image(id, rev, n)),
        _ => None,
    }
}

pub(super) fn error(status: u16, msg: &str) -> Response {
    resp(status, &serde_json::json!({ "error": msg }).to_string())
}
