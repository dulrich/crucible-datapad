//! Request-line routing: path -> [`Route`], and the small JSON response helpers.

use super::Response;
use feeds::models::{parse_away_src, parse_image_src, valid_item_id, BookPath, Orientation};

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
    File(BookPath<'a>),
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

/// `/books/` routes: `collections.json`, `list.json`, `lookup.json`, else a [`BookPath`].
fn parse_book_route<'a>(rest: &'a str, query: &'a str) -> Option<BookRoute<'a>> {
    match rest {
        "collections.json" => Some(BookRoute::Collections(query)),
        "list.json" => Some(BookRoute::List(query)),
        "lookup.json" => Some(BookRoute::Lookup(query)),
        _ => BookPath::parse(rest).map(BookRoute::File),
    }
}

pub(super) fn error(status: u16, msg: &str) -> Response {
    resp(status, &serde_json::json!({ "error": msg }).to_string())
}
