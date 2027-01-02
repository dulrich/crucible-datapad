//! The Shelf (offline) and the online book lists: what is held, what to ask the exporter for, and
//! the frames. Data is in memory only.

use crate::net::{BrowseErr, Job};
use crate::sched::Wave;
use crate::session::{NetCmd, Req, Session};
use crate::view::View;
use feeds::models::{BookList, BookListQuery, BookSort, Collection, BOOK_LIST_MAX};
use ui::{BrowseBody, BrowseInput, BrowseRow, Frame};

/// What the session holds for the online lists.
#[derive(Debug, Default)]
pub(super) struct Browsing {
    /// The last answered page, with its query without offset and limit.
    held: Option<(BookListQuery, BookList)>,
    /// The request asked for and not answered yet.
    pub(super) pending: Option<BookListQuery>,
    /// The last failed request; never retried by itself.
    failed: Option<(BookListQuery, BrowseErr)>,
    /// A request was answered with a page during this stay in the online views.
    answered: bool,
    /// The Browse view a book was opened from.
    pub(super) last: Option<View>,
}

impl Browsing {
    /// The error tap: forget the failure, so the next step asks again.
    pub(super) fn retry(&mut self) {
        self.failed = None;
    }
}

/// A Browse view of `collection` / `q` from its start, sorted by author.
pub(super) fn browse_view(collection: Option<Collection>, q: String, from: View) -> View {
    View::Browse {
        collection,
        sort: BookSort::Author,
        q,
        offset: 0,
        letters: false,
        from: Box::new(from),
    }
}

/// A query without its page.
fn base_of(q: &BookListQuery) -> BookListQuery {
    BookListQuery {
        offset: 0,
        limit: BOOK_LIST_MAX,
        ..q.clone()
    }
}

/// Whether the held page answers `base` for the `n` rows from `offset`.
fn covers(
    held: Option<&(BookListQuery, BookList)>,
    base: &BookListQuery,
    offset: u32,
    n: u32,
) -> bool {
    held.is_some_and(|(b, l)| {
        b == base
            && l.offset <= offset
            && l.offset as usize + l.books.len() >= offset.saturating_add(n).min(l.total) as usize
    })
}

/// The request to make for the `n` rows of `base` from `offset`; `None` = none is needed (held),
/// one is on its way (`pending`) or it failed (`failed`). Paging back into the rows before the
/// held page asks for the page ending at the last needed row.
fn wanted(
    base: &BookListQuery,
    offset: u32,
    n: u32,
    held: Option<&(BookListQuery, BookList)>,
    pending: Option<&BookListQuery>,
    failed: Option<&BookListQuery>,
) -> Option<BookListQuery> {
    if covers(held, base, offset, n) {
        return None;
    }
    let spans = |q: &BookListQuery| {
        base_of(q) == *base
            && q.offset <= offset
            && q.offset.saturating_add(q.limit) >= offset.saturating_add(n)
    };
    if pending.is_some_and(spans) || failed.is_some_and(spans) {
        return None;
    }
    let back = held.is_some_and(|(b, l)| {
        b == base && l.offset > offset && offset.saturating_add(n) >= l.offset
    });
    let from = if back {
        offset.saturating_add(n).saturating_sub(BOOK_LIST_MAX)
    } else {
        offset
    };
    Some(BookListQuery {
        offset: from,
        ..base.clone()
    })
}

/// The line shown in place of the rows (and whether a tap retries); `None` = draw the rows.
/// `covered`: the rows on screen are held; `empty`: and there are none.
fn notice(
    covered: bool,
    empty: bool,
    failed: Option<BrowseErr>,
    answered: bool,
) -> Option<(&'static str, bool)> {
    match (covered, failed) {
        (true, _) if empty => Some(("No books found", false)),
        (true, _) => None,
        (false, Some(BrowseErr::NoConnection)) => Some(("No connection to the library", true)),
        (false, Some(BrowseErr::NotServed)) => Some(("Books are not available right now", true)),
        (false, None) if answered => Some(("Loading\u{2026}", false)),
        (false, None) => Some(("Connecting to the library\u{2026}", false)),
    }
}

impl Session {
    /// An online view is showing (the worker holds its Wi-Fi window meanwhile).
    pub fn browsing(&self) -> bool {
        !self.light.away() && matches!(self.view, View::Browse { .. })
    }

    /// The query without page, the offset and the rows a page of the Browse view on screen.
    fn browse_need(&self) -> Option<(BookListQuery, u32, u32)> {
        let View::Browse {
            collection,
            sort,
            q,
            offset,
            ..
        } = &self.view
        else {
            return None;
        };
        let base = BookListQuery {
            collection: collection.clone(),
            sort: *sort,
            q: q.clone(),
            ..BookListQuery::default()
        };
        Some((base, *offset, ui::browse_rows(self.orientation)))
    }

    /// The one request decision, run at the end of every handler that can change the view, the
    /// pending request or away: ask for the rows on screen when they are not held, or forget the
    /// pending request and the failure when no online view is showing.
    pub(super) fn sync_browse(&mut self, req: &mut Req) {
        let need = self.browse_need().filter(|_| !self.light.away());
        let Some((base, offset, n)) = need else {
            self.browse.pending = None;
            self.browse.failed = None;
            self.browse.answered = false;
            return;
        };
        let b = &mut self.browse;
        if covers(b.held.as_ref(), &base, offset, n) {
            b.pending = None;
            return;
        }
        let failed = b.failed.as_ref().map(|(q, _)| q);
        if let Some(q) = wanted(
            &base,
            offset,
            n,
            b.held.as_ref(),
            b.pending.as_ref(),
            failed,
        ) {
            b.pending = Some(q.clone());
            // An older failure is not the new request's answer.
            b.failed = None;
            req.net.push(NetCmd::Job(Job::Browse(q)));
        }
    }

    /// A list answer: taken only when it is the pending one (`true` = redraw).
    pub(super) fn take_list(
        &mut self,
        query: BookListQuery,
        result: Result<BookList, BrowseErr>,
    ) -> bool {
        if self.browse.pending.as_ref() != Some(&query) {
            return false;
        }
        self.browse.pending = None;
        let list = match result {
            Ok(l) => {
                self.browse.answered = true;
                l
            }
            Err(e) => {
                self.browse.failed = Some((query, e));
                return true;
            }
        };
        let n = ui::browse_rows(self.orientation);
        let total = list.total;
        if let View::Browse { offset, .. } = &mut self.view {
            if total <= *offset {
                *offset = total.saturating_sub(1) / n * n;
            }
        }
        self.browse.held = Some((base_of(&query), list));
        self.browse.failed = None;
        // A page that still lacks the rows it was asked for would be asked again for ever.
        if let Some((base, offset, n)) = self.browse_need() {
            let held = self.browse.held.as_ref();
            if wanted(&base, offset, n, held, None, None).as_ref() == Some(&query) {
                self.browse.failed = Some((query, BrowseErr::NoConnection));
            }
        }
        true
    }

    /// The held list of the Browse view on screen, whichever of its pages that is.
    fn held_list(&self) -> Option<&BookList> {
        let (base, ..) = self.browse_need()?;
        self.browse
            .held
            .as_ref()
            .filter(|(b, _)| *b == base)
            .map(|(_, l)| l)
    }

    /// The list offset of letter `c` in the list on screen.
    pub(super) fn letter_offset(&self, c: char) -> Option<u32> {
        let l = self.held_list()?;
        l.letters.iter().find(|x| x.letter == c).map(|x| x.offset)
    }

    /// One page of rows forward or back; `false` = there is none (or the letters are shown).
    pub(super) fn turn_browse(&mut self, forward: bool) -> bool {
        let total = self.held_list().map(|l| l.total);
        let n = ui::browse_rows(self.orientation);
        let View::Browse {
            offset, letters, ..
        } = &mut self.view
        else {
            return false;
        };
        if *letters {
            return false;
        }
        let to = if forward {
            match total {
                Some(t) if offset.saturating_add(n) < t => *offset + n,
                _ => return false,
            }
        } else if *offset > 0 {
            offset.saturating_sub(n)
        } else {
            return false;
        };
        *offset = to;
        true
    }

    /// Open a row of an online list: the stored copy now (fetching a newer rev behind it), else
    /// add the book and open it when it lands. The wave to redraw with.
    pub(super) fn open_browsed(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        let entry = self.held_list()?.books.iter().find(|b| b.id == id)?.clone();
        match self.store.load_book(id) {
            Some((book, rev)) => {
                if rev != entry.rev && self.cfg.reading_base().is_some() {
                    req.net
                        .push(NetCmd::Job(Job::BookOpen(entry.id.clone(), Some(entry))));
                }
                self.start_book(book, rev).then_some(Wave::Nav)
            }
            None if self.cfg.reading_base().is_some() => {
                self.pending_book = Some(entry.id.clone());
                req.net
                    .push(NetCmd::Job(Job::BookOpen(entry.id.clone(), Some(entry))));
                Some(Wave::Nav)
            }
            None => None,
        }
    }

    pub(super) fn shelf_frame(&self, page: usize) -> Frame {
        let collections = self.store.load_collections().unwrap_or_default();
        ui::shelf_index(
            &self.fonts,
            self.books.len(),
            &collections.collections,
            page,
            self.orientation,
            self.light.selected(),
        )
    }

    pub(super) fn browse_frame(&self) -> Frame {
        let View::Browse {
            collection,
            sort,
            q,
            offset,
            letters,
            ..
        } = &self.view
        else {
            return self.shelf_frame(0);
        };
        let n = ui::browse_rows(self.orientation);
        let title = match collection {
            _ if !q.is_empty() => format!("\u{201c}{q}\u{201d}"),
            Some(c) => ui::collection_label(c).to_string(),
            None => "All books".to_string(),
        };
        let list = self.held_list();
        let covered = self
            .browse_need()
            .is_some_and(|(base, at, n)| covers(self.browse.held.as_ref(), &base, at, n));
        let letter_list: Vec<char> = list
            .map(|l| l.letters.iter().map(|x| x.letter).collect())
            .unwrap_or_default();
        let rows: Vec<BrowseRow> = match list.filter(|_| covered) {
            Some(l) => l
                .books
                .iter()
                .skip((offset - l.offset) as usize)
                .take(n as usize)
                .map(|b| {
                    let mut meta: Vec<&str> = Vec::new();
                    meta.extend(b.author.as_deref());
                    if collection.is_none() && !b.collection.is_empty() {
                        meta.push(ui::collection_label(&b.collection));
                    }
                    BrowseRow {
                        id: b.id.clone(),
                        title: b.title.clone(),
                        meta: meta.join(" \u{b7} "),
                        busy: self.pending_book.as_deref() == Some(b.id.as_str()),
                    }
                })
                .collect(),
            None => Vec::new(),
        };
        let notice = notice(
            covered,
            rows.is_empty(),
            self.browse.failed.as_ref().map(|(_, e)| *e),
            self.browse.answered,
        );
        let body = match notice {
            _ if *letters && !letter_list.is_empty() => BrowseBody::Letters(&letter_list),
            Some((text, retry)) => BrowseBody::Notice { text, retry },
            None => BrowseBody::Rows(&rows),
        };
        ui::browse(
            &self.fonts,
            &BrowseInput {
                title: &title,
                sort: *sort,
                letters: !letter_list.is_empty(),
                range: list.map(|l| (*offset, l.total)),
                body,
                light: self.light.selected(),
            },
            self.orientation,
        )
    }
}

#[cfg(test)]
mod tests;
