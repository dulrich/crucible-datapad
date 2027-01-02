//! Network worker results: feed refresh completion and book/image jobs.

use crate::clock;
use crate::logf;
use crate::net;
use crate::net::{Job, NetDone};
use crate::sched::Wave;
use crate::session::{Draw, NetCmd, Req, Session, STUCK_HINT, WEDGE_RUN};
use crate::store::evict_images;
use crate::view::View;
use feeds::cache::now_secs;
use feeds::wifi::WifiError;
use std::collections::HashSet;
use std::time::Instant;
use ui::QueueId;

impl Session {
    /// A finished Refresh (worker result): clear busy, note Wi-Fi, set `last_refresh`, evict images
    /// the cached index no longer lists (on every outcome, success or failure), and on success
    /// prune confirmed marks it no longer lists. Returns the index ids in order.
    fn refresh_done(&mut self, r: &Result<(), WifiError>) -> Vec<String> {
        self.busy = false;
        match r {
            Ok(()) => {
                self.wifi_wedged = 0;
                self.wifi_note = "off".into();
            }
            Err(e) => {
                logf!("refresh: wi-fi: {e}");
                // Other errors (OTA, cancel, unexpected prior) neither count nor reset.
                if net::is_wedge(e) {
                    self.wifi_wedged += 1;
                }
                self.wifi_note = if self.wifi_wedged >= WEDGE_RUN {
                    STUCK_HINT.into()
                } else {
                    "refused".into()
                };
            }
        }
        let mut ids = Vec::new();
        if let Some(idx) = self.memo.reading(&self.cache).value() {
            ids = idx.items.iter().map(|e| e.id.clone()).collect();
            let t = Instant::now();
            evict_images(self.cache.dir(), &ids);
            logf!("cache: evict images in {} ms", t.elapsed().as_millis());
            if r.is_ok() {
                let listed: HashSet<String> = ids.iter().cloned().collect();
                net::lock(&self.outbox).prune_confirmed(&listed);
            }
        }
        self.last_refresh = Some(clock::hhmm(&clock::local(now_secs())));
        ids
    }

    /// A network worker result.
    pub fn on_net(&mut self, done: NetDone) -> Req {
        let mut req = Req::default();
        let away = self.light.away();
        let whole = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        match done {
            NetDone::Refreshed(r) => {
                // The files changed: the next reads parse them again, once.
                self.memo.clear();
                let ids = self.refresh_done(&r);
                req.net.push(NetCmd::Job(Job::Prefetch(net::prefetch_ids(
                    ids,
                    &self.read_set(),
                    self.cfg.prefetch_top,
                    away,
                ))));
                if !away && matches!(self.view, View::Dashboard | View::Index { .. }) {
                    req.draws.push(whole);
                }
            }
            NetDone::Fetched { id, ok } => {
                if self.pending.as_deref() == Some(id.as_str()) {
                    self.pending = None;
                    // The navigation cause lives until this open succeeds or is abandoned.
                    let nav = self.pending_nav.take().as_deref() == Some(id.as_str());
                    let item = if ok { self.open_cached(&id) } else { None };
                    if item.is_none() {
                        logf!("item {id}: fetch failed; open abandoned");
                    }
                    // A row tapped on the dashboard opens too (the view is still the dashboard).
                    if let (
                        Some((item, heads)),
                        View::Dashboard
                        | View::Index { .. }
                        | View::Item { .. }
                        | View::Search { .. },
                    ) = (item, &self.view)
                    {
                        self.open_item(item, heads);
                        self.controls = nav && self.prefs.after_nav().shows_controls();
                    }
                    if !away {
                        req.draws.push(whole);
                    }
                } else if !ok {
                    logf!("item {id}: fetch failed");
                }
            }
            NetDone::BookList { query, result } => {
                if self.take_list(query, result) && !away {
                    req.draws.push(whole);
                }
            }
            NetDone::BookOpened { id, ok } => {
                logf!("book {id}: open job done ok={ok}");
                // A browsed book's open writes its entry into the index.
                self.rejoin();
                if self.pending_book.as_deref() == Some(id.as_str()) {
                    self.pending_book = None;
                    let loaded = if ok { self.store.load_book(&id) } else { None };
                    match loaded {
                        Some((book, rev))
                            if matches!(
                                self.view,
                                View::Dashboard
                                    | View::Index { .. }
                                    | View::Search { .. }
                                    | View::Shelf { .. }
                                    | View::Browse { .. }
                            ) =>
                        {
                            if self.start_book(book, rev) {
                                self.book_hints(&mut req);
                                if !away {
                                    req.draws.push(whole);
                                }
                            }
                        }
                        Some(_) => {}
                        None => {
                            logf!("book {id}: open failed; staying on the Bookshelf");
                            // Clear the row's busy state.
                            if !away && matches!(self.view, View::Browse { .. }) {
                                req.draws.push(whole);
                            }
                        }
                    }
                } else if !away && self.refresh_images() {
                    req.draws.push(whole);
                }
            }
            NetDone::BookIndex => {
                self.memo.clear_collections();
                self.rejoin();
                let shelf = matches!(
                    self.view,
                    View::Dashboard
                        | View::Shelf { .. }
                        | View::Index {
                            queue: QueueId::Bookshelf,
                            ..
                        }
                );
                if !away && shelf {
                    req.draws.push(whole);
                }
            }
        }
        self.sync_browse(&mut req);
        req
    }
}

#[cfg(test)]
mod tests {
    use crate::net::NetDone;
    use crate::session::testkit::*;
    use crate::session::STUCK_HINT;
    use feeds::wifi::WifiError;

    #[test]
    fn stuck_hint_after_three_wedge_failures_cleared_by_success() {
        let mut t = session("stuck");
        let s = &mut t.s;
        for n in 1..=2 {
            wedge(s, WifiError::Lipc("cmState".into()));
            assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("refused", n));
        }
        // OTA / cancel / unexpected prior neither count nor reset.
        wedge(s, WifiError::Cancelled);
        wedge(s, WifiError::UnexpectedPrior("x".into()));
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("refused", 2));
        wedge(s, WifiError::ConnectTimeout);
        assert_eq!(s.wifi_note, STUCK_HINT);
        wedge(s, WifiError::Cancelled);
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), (STUCK_HINT, 3));
        s.on_net(NetDone::Refreshed(Ok(())));
        assert_eq!((s.wifi_note.as_str(), s.wifi_wedged), ("off", 0));
        wedge(s, WifiError::Lipc("cmState".into()));
        assert_eq!(s.wifi_note, "refused", "the run starts over");
    }

    #[test]
    fn stuck_hint_fits_the_status_line() {
        let t = session("fit");
        let line = format!("Battery 100% \u{b7} Wi-Fi {STUCK_HINT} \u{b7} refreshed 12:34");
        let w = t.s.fonts.measure(ui::Weight::Regular, &line, 24.0);
        // The status line is ellipsized at 850 px in both orientations (ui `dashboard`).
        assert!(w <= 850, "{line:?} is {w} px");
    }
}
