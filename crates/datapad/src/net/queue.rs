//! The job queue (Refresh dedupe, Fetch priority, prefetch dedupe) and the stale-by-rev / prefetch-selection rules.

use std::collections::{HashSet, VecDeque};

use crate::net::{BrowseErr, NetDone};
use feeds::models::{BookIndexEntry, BookListQuery};
use feeds::wifi::WifiError;

// ---- jobs ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// Feeds + reading index.
    Refresh,
    /// Send the outbox.
    Flush,
    /// Fetch these items if uncached or stale (JSON then images).
    Prefetch(Vec<String>),
    /// A user open of an uncached item; jumps the queue.
    Fetch(String),
    /// A user open of an exporter book (staging + swap of its current rev); jumps the queue like
    /// `Fetch`. A browsed book brings its entry, which goes into the local index first.
    BookOpen(String, Option<BookIndexEntry>),
    /// One page of the exporter's book list; at most one is queued (the latest).
    Browse(BookListQuery),
    /// Fetch the images of `section` and the next one of the book's complete rev `rev`
    /// (prefetch class: FIFO, dropped with the prefetch).
    BookImages {
        id: String,
        rev: String,
        section: u32,
    },
}

impl Job {
    /// What this job answers when its window was refused with `err`; `None` = nobody waits for it.
    pub fn refused(self, err: &WifiError) -> Option<NetDone> {
        match self {
            Job::Refresh => Some(NetDone::Refreshed(Err(err.clone()))),
            Job::Fetch(id) => Some(NetDone::Fetched { id, ok: false }),
            Job::BookOpen(id, _) => Some(NetDone::BookOpened { id, ok: false }),
            Job::Browse(query) => Some(NetDone::BookList {
                query,
                result: Err(BrowseErr::NoConnection),
            }),
            Job::Flush | Job::Prefetch(_) | Job::BookImages { .. } => None,
        }
    }
}

/// Where the popped Refresh is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Refreshing {
    /// None is running.
    #[default]
    Idle,
    /// Its result is still to come: another Refresh is a duplicate.
    Running,
    /// Its result was sent and its book lookups still run: another Refresh is kept, and waits.
    Published,
}

/// Pending jobs. Pop order: user opens (`Fetch`/`BookOpen`, latest first), Browse,
/// Flush, Refresh, book image jobs (FIFO), Prefetch batches (FIFO).
#[derive(Debug, Default)]
pub struct Queue {
    /// `Job::Fetch` / `Job::BookOpen`, newest at the front.
    user: VecDeque<Job>,
    browse: Option<BookListQuery>,
    flush: bool,
    refresh: bool,
    refreshing: Refreshing,
    prefetch: VecDeque<Vec<String>>,
    book_images: VecDeque<(String, String, u32)>,
}

impl Queue {
    /// Queue `job`; `false` when it was a duplicate (Refresh queued or running without a result yet, Fetch or BookOpen of a queued id, Prefetch whose ids are all already queued). A duplicate BookOpen leaves its entry, if it has one, with the queued job.
    pub fn push(&mut self, job: Job) -> bool {
        match job {
            Job::Refresh => {
                if self.refresh || self.refreshing == Refreshing::Running {
                    return false;
                }
                self.refresh = true;
                true
            }
            Job::Flush => !std::mem::replace(&mut self.flush, true),
            Job::Browse(q) => {
                if self.browse.as_ref() == Some(&q) {
                    return false;
                }
                self.browse = Some(q);
                true
            }
            Job::BookOpen(id, entry) => {
                let queued = self.user.iter_mut().find_map(|j| match j {
                    Job::BookOpen(i, e) if *i == id => Some(e),
                    _ => None,
                });
                if let Some(held) = queued {
                    *held = entry.or(held.take());
                    return false;
                }
                self.user.push_front(Job::BookOpen(id, entry));
                true
            }
            j @ Job::Fetch(_) => {
                if self.user.contains(&j) {
                    return false;
                }
                self.user.push_front(j);
                true
            }
            Job::BookImages { id, rev, section } => {
                let k = (id, rev, section);
                if self.book_images.contains(&k) {
                    return false;
                }
                self.book_images.push_back(k);
                true
            }
            Job::Prefetch(ids) => {
                let mut fresh: Vec<String> = Vec::new();
                for id in ids {
                    let queued = self.user.contains(&Job::Fetch(id.clone()))
                        || fresh.contains(&id)
                        || self.prefetch.iter().any(|b| b.contains(&id));
                    if !queued {
                        fresh.push(id);
                    }
                }
                if fresh.is_empty() {
                    return false;
                }
                self.prefetch.push_back(fresh);
                true
            }
        }
    }

    pub fn pop(&mut self) -> Option<Job> {
        if let Some(j) = self.user.pop_front() {
            return Some(j);
        }
        if let Some(q) = self.browse.take() {
            return Some(Job::Browse(q));
        }
        if std::mem::take(&mut self.flush) {
            return Some(Job::Flush);
        }
        if self.refreshing == Refreshing::Idle && std::mem::take(&mut self.refresh) {
            self.refreshing = Refreshing::Running;
            return Some(Job::Refresh);
        }
        if let Some((id, rev, section)) = self.book_images.pop_front() {
            return Some(Job::BookImages { id, rev, section });
        }
        self.prefetch.pop_front().map(Job::Prefetch)
    }

    /// The running Refresh is about to send its result: a new one may be queued, and starts after [`Queue::refresh_done`].
    pub fn refresh_published(&mut self) {
        self.refreshing = Refreshing::Published;
    }

    /// The running Refresh finished, its book lookups too.
    pub fn refresh_done(&mut self) {
        self.refreshing = Refreshing::Idle;
    }

    pub fn is_empty(&self) -> bool {
        self.user.is_empty()
            && self.browse.is_none()
            && !self.flush
            && !self.refresh
            && self.prefetch.is_empty()
            && self.book_images.is_empty()
    }

    /// The online views were left: no request for them any more.
    pub fn drop_browse(&mut self) {
        self.browse = None;
    }

    pub fn drop_prefetch(&mut self) {
        self.prefetch.clear();
        self.book_images.clear();
    }

    /// Everything queued, in pop order (used when a window could not be opened); none of it runs.
    pub fn drain(&mut self) -> Vec<Job> {
        let jobs = std::iter::from_fn(|| self.pop()).collect();
        self.refresh_done();
        jobs
    }
}

// ---- staleness and prefetch ----

/// Whether an item must be (re)fetched: uncached, or the index carries a `rev` that differs from the
/// rev the cached copy was fetched against. An item cached without a stored rev (before revs were
/// recorded, or whose last re-fetch failed) is stale once the index carries one. An index entry
/// with `rev: None` (old exporter) never invalidates a cached item.
pub fn needs_fetch(cached: bool, index_rev: Option<&str>, stored_rev: Option<&str>) -> bool {
    if !cached {
        return true;
    }
    index_rev.is_some_and(|r| stored_rev != Some(r))
}

/// Prefetch candidates: the first `top` of `ids` not in the read set; nothing while away (no Wi-Fi
/// is brought up for prefetch with the screen away). Uncached/stale filtering is the worker's.
pub fn prefetch_ids(
    ids: impl IntoIterator<Item = String>,
    read: &HashSet<String>,
    top: usize,
    away: bool,
) -> Vec<String> {
    if away {
        return Vec::new();
    }
    ids.into_iter()
        .filter(|id| !read.contains(id))
        .take(top)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::test_support::{bi, ids};

    #[test]
    fn refresh_is_never_duplicated() {
        let mut q = Queue::default();
        assert!(q.push(Job::Refresh));
        assert!(!q.push(Job::Refresh), "queued");
        assert_eq!(q.pop(), Some(Job::Refresh));
        assert!(!q.push(Job::Refresh), "running");
        q.refresh_done();
        assert!(q.push(Job::Refresh), "after completion");
    }

    #[test]
    fn a_refresh_asked_for_after_the_result_waits_for_the_running_one() {
        let mut q = Queue::default();
        q.push(Job::Refresh);
        assert_eq!(q.pop(), Some(Job::Refresh));
        q.refresh_published();
        assert!(q.push(Job::Refresh), "kept");
        assert!(!q.push(Job::Refresh), "once");
        assert_eq!(q.pop(), None, "not beside the running one");
        assert!(!q.is_empty());
        q.refresh_done();
        assert_eq!(q.pop(), Some(Job::Refresh));
    }

    #[test]
    fn a_book_is_opened_once_and_keeps_its_entry() {
        let entry = BookIndexEntry {
            id: "b".into(),
            ..BookIndexEntry::default()
        };
        let with = Job::BookOpen("b".into(), Some(entry));
        let without = Job::BookOpen("b".into(), None);
        for (first, second) in [(&with, &without), (&without, &with)] {
            let mut q = Queue::default();
            assert!(q.push(first.clone()));
            assert!(!q.push(second.clone()));
            assert_eq!(q.drain(), std::slice::from_ref(&with));
        }
    }

    #[test]
    fn fetch_jumps_and_prefetch_dedupes() {
        let mut q = Queue::default();
        assert!(q.push(Job::Prefetch(ids(&["a", "b", "a"]))));
        assert!(!q.push(Job::Prefetch(ids(&["b"]))), "already queued");
        assert!(q.push(Job::Prefetch(ids(&["b", "c"]))));
        q.push(Job::Refresh);
        q.push(Job::Flush);
        q.push(Job::Fetch("x".into()));
        q.push(Job::Fetch("y".into()));
        assert!(!q.push(Job::Fetch("y".into())));
        assert_eq!(
            q.drain(),
            vec![
                Job::Fetch("y".into()),
                Job::Fetch("x".into()),
                Job::Flush,
                Job::Refresh,
                Job::Prefetch(ids(&["a", "b"])),
                Job::Prefetch(ids(&["c"])),
            ]
        );
        assert!(q.is_empty());
    }

    #[test]
    fn stale_by_rev() {
        assert!(needs_fetch(false, None, None), "uncached");
        assert!(
            !needs_fetch(true, None, None),
            "old exporter never invalidates"
        );
        assert!(!needs_fetch(true, None, Some("1")));
        assert!(!needs_fetch(true, Some("1"), Some("1")));
        assert!(needs_fetch(true, Some("2"), Some("1")), "changed rev");
        assert!(needs_fetch(true, Some("2"), None), "cached without a rev");
        let i: feeds::models::ReadingIndex = serde_json::from_str(
            r#"{"items":[{"id":"a","title":"t","publication":null,"minutes":null,"fetchedAt":"x","rev":"00ff"},{"id":"b","title":"u","publication":null,"minutes":null,"fetchedAt":"x"}]}"#,
        )
        .unwrap();
        assert_eq!(i.items[0].rev.as_deref(), Some("00ff"));
        assert_eq!(i.items[1].rev, None);
    }

    #[test]
    fn no_prefetch_while_away() {
        let read = HashSet::from(["b".to_string()]);
        let all = ids(&["a", "b", "c", "d"]);
        assert_eq!(prefetch_ids(all.clone(), &read, 2, false), ids(&["a", "c"]));
        assert!(prefetch_ids(all.clone(), &read, 10, true).is_empty());
        assert!(prefetch_ids(all, &read, 0, false).is_empty());
        let mut q = Queue::default();
        q.push(Job::Prefetch(ids(&["a"])));
        q.push(Job::Refresh);
        q.drop_prefetch();
        assert_eq!(q.drain(), vec![Job::Refresh], "going away drops prefetch");
    }

    #[test]
    fn book_jobs_order_and_dedup() {
        let mut q = Queue::default();
        assert!(q.push(Job::Prefetch(ids(&["p"]))));
        assert!(q.push(bi("b", "r", 0)));
        assert!(q.push(bi("b", "r", 1)));
        assert!(!q.push(bi("b", "r", 0)), "duplicate image job");
        assert!(q.push(bi("b", "r2", 0)), "another rev is another job");
        assert!(q.push(Job::Fetch("f".into())));
        assert!(q.push(Job::BookOpen("x".into(), None)));
        assert!(q.push(Job::BookOpen("y".into(), None)));
        assert!(!q.push(Job::BookOpen("y".into(), None)));
        assert!(q.push(Job::Refresh));
        assert_eq!(
            q.drain(),
            vec![
                Job::BookOpen("y".into(), None),
                Job::BookOpen("x".into(), None),
                Job::Fetch("f".into()),
                Job::Refresh,
                bi("b", "r", 0),
                bi("b", "r", 1),
                bi("b", "r2", 0),
                Job::Prefetch(ids(&["p"])),
            ]
        );
        q.push(bi("b", "r", 0));
        q.push(Job::BookOpen("z".into(), None));
        q.drop_prefetch();
        assert_eq!(
            q.drain(),
            vec![Job::BookOpen("z".into(), None)],
            "images dropped"
        );
    }
}
