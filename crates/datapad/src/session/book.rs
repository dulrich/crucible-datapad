//! Book open, section change, page turns across sections, and image fetch hints.

use crate::books;
use crate::logf;
use crate::net::Job;
use crate::sched::Wave;
use crate::session::reading::{BookSrc, Reading};
use crate::session::{NetCmd, Req, Resume, Session};
use crate::view;
use crate::view::{BookTurn, Origin, View};
use feeds::cache::now_secs;
use feeds::models::Book;
use std::collections::{HashMap, HashSet};

impl Session {
    /// Open a Bookshelf row's converted book: from the store now (refreshing in the background
    /// when the index names a newer rev or is stale; the open view never hot-swaps), else queue
    /// the book job with the open pending. The wave to redraw with (`None` while pending).
    pub(super) fn open_book(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        match self.store.load_book(id) {
            Some((book, rev)) => {
                let newer = self
                    .store
                    .load_index()
                    .is_some_and(|i| i.books.iter().any(|e| e.id == id && e.rev != rev));
                if (newer || self.store.index_stale()) && self.cfg.reading_base().is_some() {
                    req.net
                        .push(NetCmd::Job(Job::BookOpen(id.to_string(), None)));
                }
                self.start_book(book, rev).then_some(Wave::Nav)
            }
            None if self.cfg.reading_base().is_some() => {
                self.pending_book = Some(id.to_string());
                req.net
                    .push(NetCmd::Job(Job::BookOpen(id.to_string(), None)));
                None
            }
            None => {
                logf!("book {id}: not stored and reading not configured");
                None
            }
        }
    }

    /// Open `book` (rev `rev`, complete on disk) from the dashboard or the Bookshelf index, at its
    /// stored anchor for that rev. `false` = nothing to read.
    pub(super) fn start_book(&mut self, book: Book, rev: String) -> bool {
        let id = book.id.clone();
        let n = book.sections.len() as u32;
        if n == 0 {
            logf!("book {id}: no sections");
            return false;
        }
        let origin = match &self.view {
            View::Index { page, .. } => Origin::Index(*page),
            View::Search { .. } => Origin::Search,
            View::Browse { .. } => {
                self.browse.last = Some(self.view.clone());
                Origin::Browse
            }
            _ => Origin::Dashboard,
        };
        self.store.touch(&id);
        books::set_in_use(Some((id.clone(), rev.clone())));
        self.prefs.remember_read(&id, now_secs());
        let mut section = 0;
        self.resume = None;
        if let Some(a) = self.prefs.book_anchor(&id, &rev) {
            section = a.section.min(n - 1);
            self.resume = Some(Resume {
                section,
                block: a.block,
                char: a.char,
            });
        }
        logf!("book {id}: open rev {rev} section {section}");
        self.read = Some(Reading {
            book: Some(BookSrc {
                book,
                rev: rev.clone(),
                queued: HashSet::new(),
            }),
            sec: None,
            images: HashMap::new(),
            images_for: None,
            heads: HashMap::new(),
            loaded: Vec::new(),
            warned: HashSet::new(),
        });
        self.controls = false;
        self.go(View::Book {
            id,
            rev,
            section,
            page: 0,
            origin,
        });
        self.persist();
        true
    }

    /// Show `section` of the open book at page `fwd` from its start (`back` = None) or `back`
    /// pages before its end; `false` (view unchanged) when the section cannot be read.
    pub(super) fn set_section(&mut self, section: u32, back: Option<usize>, fwd: usize) -> bool {
        let before = self.view.clone();
        self.resume = None;
        self.view.set_section(section, 0);
        match self.settle() {
            Some(count) => {
                let page = match back {
                    Some(b) => (count - 1).saturating_sub(b),
                    None => fwd.min(count - 1),
                };
                self.view.set_page(page);
                true
            }
            None => {
                logf!("book: section {section} unreadable");
                self.view = before;
                false
            }
        }
    }

    /// A page turn inside a book, with the queued turns folded in by `drain`. A batch crosses at
    /// most one section boundary, laying the neighbour out on demand (see [`view::book_turn`]).
    /// `None` = nothing moved (the drain is not run when the turn is impossible).
    pub(super) fn book_turn(
        &mut self,
        first: i32,
        drain: impl FnOnce(&Session, i32) -> (i32, usize),
    ) -> Option<Wave> {
        let View::Book { section, page, .. } = &self.view else {
            return None;
        };
        let (section, page) = (*section, *page);
        let sections = self.open_book_src()?.book.sections.len() as u32;
        let pages = self.pages();
        let (has_prev, has_next) = (section > 0, section + 1 < sections);
        let possible = if first > 0 {
            page + 1 < pages || has_next
        } else {
            page > 0 || has_prev
        };
        if !possible {
            return None;
        }
        let (delta, turns) = drain(self, first);
        let dest = view::book_turn(page, delta, pages, has_prev, has_next);
        if turns > 1 {
            logf!("page turn: coalesced {turns} -> {dest:?}");
        }
        let moved = match dest {
            BookTurn::Page(p) if p == page => false,
            BookTurn::Page(p) => {
                self.view.set_page(p);
                true
            }
            BookTurn::Next(off) => self.set_section(section + 1, None, off),
            BookTurn::Prev(off) => self.set_section(section - 1, Some(off), 0),
        };
        // Full-cadence page turns never touch the nav cadence.
        moved.then(|| self.policy.page_turn())
    }

    /// Queue the image fetch for the open section when it is opened and again when its last two
    /// pages are reached (the worker fetches it plus one ahead and dedups).
    pub(super) fn book_hints(&mut self, req: &mut Req) {
        if !matches!(self.view, View::Book { .. }) {
            return;
        }
        let Some(count) = self.settle() else {
            return;
        };
        let View::Book {
            id,
            rev,
            section,
            page,
            ..
        } = &self.view
        else {
            return;
        };
        let (id, rev, section, page) = (id.clone(), rev.clone(), *section, *page);
        let Some(bk) = self.read.as_mut().and_then(|r| r.book.as_mut()) else {
            return;
        };
        let has = |s: u32| {
            bk.book
                .sections
                .get(s as usize)
                .is_some_and(|i| i.images > 0)
        };
        if !(has(section) || has(section + 1)) {
            return;
        }
        let mut steps = vec![false];
        if page + 2 >= count {
            steps.push(true);
        }
        for near in steps {
            if bk.queued.insert((section, near)) {
                req.net.push(NetCmd::Job(Job::BookImages {
                    id: id.clone(),
                    rev: rev.clone(),
                    section,
                }));
            }
        }
    }

    /// Re-read the open section's images from disk; when more have landed, re-lay the section
    /// out and keep the reading position by its anchor (not its page). `true` = redraw.
    pub fn refresh_images(&mut self) -> bool {
        let View::Book {
            id, rev, section, ..
        } = &self.view
        else {
            return false;
        };
        let (id, rev, section) = (id.clone(), rev.clone(), *section);
        let Some(r) = self.read.as_ref() else {
            return false;
        };
        let Some(bk) = &r.book else {
            return false;
        };
        let want = bk
            .book
            .sections
            .get(section as usize)
            .map_or(0, |i| i.images as usize);
        if r.images_for != Some(section) || r.images.len() >= want {
            return false;
        }
        let fresh = self.store.load_section_images(&id, &rev, section);
        if fresh.len() <= r.images.len() {
            return false;
        }
        self.hold();
        if let Some(r) = self.read.as_mut() {
            r.images = fresh;
            r.sec = None;
        }
        self.settle();
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::net::{Job, NetDone};
    use crate::sched::Wave;
    use crate::session::testkit::*;
    use crate::session::{frac_percent, percent, Draw, NetCmd, Req, Session};
    use crate::view::View;
    use feeds::cache::now_secs;
    use serde_json::json;
    use std::time::Instant;
    use ui::{BarNav, Target};

    #[test]
    fn uncached_book_queues_the_job_then_opens_or_stays() {
        let (mut t, root) = book_session("bkpend");
        let s = &mut t.s;
        shelf(s);
        let now = Instant::now();
        let tapped =
            |s: &mut Session| s.on_tap(Some(&Target::OpenBook("bk2".into())), now, 0, no_drain);
        let r = tapped(s);
        assert_eq!(r.net, [NetCmd::Job(Job::BookOpen("bk2".into(), None))]);
        assert!(r.draws.is_empty());
        assert_eq!(s.pending_book.as_deref(), Some("bk2"));
        // The job failed with nothing readable: stay on the Bookshelf, no hand-off.
        let r = s.on_net(NetDone::BookOpened {
            id: "bk2".into(),
            ok: false,
        });
        assert_eq!((r, s.pending_book.clone()), (Req::default(), None));
        assert!(matches!(s.view, View::Index { .. }));
        assert_eq!(s.after.book(), None);
        // Pending again; the book lands and opens.
        tapped(s);
        put_book(
            &root,
            "bk2",
            "r1",
            &[text_section(0, 10)],
            json!([]),
            json!([]),
        );
        let r = s.on_net(NetDone::BookOpened {
            id: "bk2".into(),
            ok: true,
        });
        let done = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        assert_eq!(r.draws, [done]);
        assert!(matches!(&s.view, View::Book { id, .. } if id == "bk2"));
        // A late result for an abandoned open is ignored.
        tap(s, Target::Back);
        s.on_tap(Some(&Target::OpenBook("bk4".into())), now, 0, no_drain);
        s.on_tap(None, now, 0, no_drain);
        let r = s.on_net(NetDone::BookOpened {
            id: "bk4".into(),
            ok: true,
        });
        assert!(r.draws.is_empty());
        assert!(matches!(s.view, View::Index { .. }));
    }

    #[test]
    fn index_only_book_lists_and_opens_and_stock_rows_still_hand_off() {
        let (mut t, root) = book_session("bkidx");
        let s = &mut t.s;
        put_book(
            &root,
            "bk3",
            "r9",
            &[text_section(0, 10)],
            json!([]),
            json!([]),
        );
        let idx = json!({"books": [{"id": "bk3", "title": "Index Only", "stem": "nofile_B0", "rev": "r9"}]});
        std::fs::write(root.join("index.json"), idx.to_string()).unwrap();
        s.rejoin();
        assert_eq!(s.books.len(), 1);
        assert_eq!(
            (s.books[0].path.as_str(), s.books[0].book.as_deref()),
            ("", Some("bk3"))
        );
        shelf(s);
        s.render(now_secs());
        let target = s
            .frame
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .map(|(_, t)| t.clone())
            .find(|t| matches!(t, Target::OpenBook(_)))
            .expect("row emits OpenBook");
        assert_eq!(target, Target::OpenBook("bk3".into()));
        tap(s, target);
        assert!(matches!(&s.view, View::Book { id, .. } if id == "bk3"));
        // A row with no converted book still ends the session for the stock reader.
        tap(s, Target::Back);
        let r = s.on_tap(
            Some(&Target::Book("/mnt/us/documents/x.kfx".into())),
            Instant::now(),
            0,
            no_drain,
        );
        assert_eq!(r, Req::default());
        assert_eq!(s.after.book(), Some("/mnt/us/documents/x.kfx"));
    }

    #[test]
    fn section_crossing_both_ways_and_one_section_per_batch() {
        let (mut t, _root) = three_sections("bkcross");
        let s = &mut t.s;
        let last0 = s.pages() - 1;
        assert!(last0 > 3);
        // Nothing before the book's first page.
        let r = s.on_tap(
            Some(&Target::PrevPage),
            Instant::now(),
            0,
            |_, _| unreachable!(),
        );
        assert!(r.draws.is_empty());
        goto_page(s, last0);
        // Next on the last page crosses to page 0 of the next section; Prev crosses back.
        let r = tap(s, Target::NextPage);
        assert_eq!(r.draws.len(), 1);
        assert_eq!(at(s), (1, 0));
        tap(s, Target::PrevPage);
        assert_eq!(at(s), (0, last0));
        // A coalesced batch two pages over the edge lands one page into the next section...
        goto_page(s, last0 - 1);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| {
            (f + 2, 3)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0), "section 1 is one page long: clamped");
        // ...and never jumps a second section, however long the batch.
        tap(s, Target::PrevPage);
        goto_page(s, last0);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| {
            (f + 50, 51)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0), "one boundary per batch");
        // Backwards: from section 2's start a long batch stops in section 1's last page.
        tap(s, Target::NextPage);
        assert_eq!(at(s), (2, 0));
        s.on_tap(Some(&Target::PrevPage), Instant::now(), 0, |_, f| {
            (f - 9, 10)
        });
        s.render(0);
        assert_eq!(at(s), (1, 0));
        // A batch overshooting by k pages continues k-1 pages into the neighbour.
        tap(s, Target::PrevPage);
        goto_page(s, last0 - 1);
        s.on_tap(Some(&Target::NextPage), Instant::now(), 0, |_, f| (f, 1));
        s.render(0);
        assert_eq!(at(s), (0, last0));
    }

    #[test]
    fn prev_next_item_jump_sections() {
        let (mut t, _root) = three_sections("bkitem");
        let s = &mut t.s;
        goto_page(s, 3);
        tap(s, Target::NextItem);
        assert_eq!(at(s), (1, 0));
        tap(s, Target::NextItem);
        assert_eq!(at(s), (2, 0));
        let r = tap(s, Target::NextItem);
        assert_eq!(
            (at(s), r.draws.len()),
            ((2, 0), 0),
            "no section after the last"
        );
        tap(s, Target::PrevItem);
        tap(s, Target::PrevItem);
        assert_eq!(at(s), (0, 0));
        let r = tap(s, Target::PrevItem);
        assert_eq!((at(s), r.draws.len()), ((0, 0), 0));
        // The bar flags follow the position.
        assert!(s.frame.is_some());
    }

    #[test]
    fn toc_jump_then_back_and_footnote_back_restore_the_position() {
        let (mut t, root) = book_session("bktoc");
        let mut s0 = text_section(0, 80);
        s0[1]["notes"] = json!([[0, 7, "n1"]]);
        let secs = [s0, text_section(1, 80)];
        let toc = json!([
            {"title": "One", "level": 0, "anchor": {"section": 0, "block": 0, "char": 0}},
            {"title": "Two b30", "level": 1, "anchor": {"section": 1, "block": 30, "char": 5}},
        ]);
        let notes =
            json!([{"id": "n1", "blocks": [{"kind": "paragraph", "text": "The footnote body."}]}]);
        put_book(&root, "bk1", "r1", &secs, toc, notes);
        let s = &mut t.s;
        open_bk(s, "bk1");
        goto_page(s, 3);
        let before = s.view.clone();
        // Contents then Back: the exact (section, page).
        tap(s, Target::Toc);
        assert!(matches!(s.view, View::Toc { .. }));
        assert!(s
            .frame
            .as_ref()
            .unwrap()
            .targets
            .iter()
            .any(|(_, t)| *t == Target::TocEntry(1)));
        tap(s, Target::Back);
        assert_eq!(s.view, before);
        // A footnote then Back: the same page.
        tap(s, Target::Note("n1".into()));
        assert!(matches!(&s.view, View::Note { id, .. } if id == "n1"));
        tap(s, Target::Back);
        assert_eq!(s.view, before);
        assert_eq!(at(s), (0, 3));
        // An unknown note does nothing.
        let r = tap(s, Target::Note("zz".into()));
        assert_eq!((r.draws.len(), &s.view), (0, &before));
        // Contents then an entry: jumps to the anchor's page in its section.
        tap(s, Target::Toc);
        tap(s, Target::TocEntry(1));
        let (sec, page) = at(s);
        assert_eq!(sec, 1);
        assert_eq!(page, sec_layout(s).page_of(30, 5));
        assert!(page > 0);
        // Back from the book goes to the Bookshelf (the TOC is no longer in the stack).
        tap(s, Target::Back);
        assert!(matches!(s.view, View::Index { .. }));
    }

    #[test]
    fn resume_after_an_image_arrives_keeps_the_char() {
        let (mut t, root) = book_session("bkimg");
        let (w, h) = (300usize, 1200usize);
        let mut sec = text_section(0, 100);
        sec.insert(
            2,
            json!({"kind": "image", "src": "bk1/r1/img/0.pgm", "alt": "pic", "w": w, "h": h}),
        );
        put_book(&root, "bk1", "r1", &[sec], json!([]), json!([]));
        let s = &mut t.s;
        let r = open_bk(s, "bk1");
        assert_eq!(
            r.net,
            [NetCmd::Job(Job::BookImages {
                id: "bk1".into(),
                rev: "r1".into(),
                section: 0
            })],
            "the open section's images are requested"
        );
        let placeholder_pages = s.pages();
        // Read the page holding paragraph 60 (block 61 with the image block counted).
        let target_page = sec_layout(s).page_of(61, 0);
        goto_page(s, target_page);
        let (_, b, c, _) = s.position().unwrap();
        // Nothing on disk yet: nothing changes.
        assert!(!s.refresh_images());
        // The image lands; the next re-read re-lays out and keeps the char, not the page.
        let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
        pgm.extend(vec![0x80u8; w * h]);
        std::fs::write(root.join("bk1/r1/img/0.pgm"), pgm).unwrap();
        assert!(s.refresh_images());
        s.render(now_secs());
        assert_ne!(
            s.pages(),
            placeholder_pages,
            "the image changed the pagination"
        );
        assert_eq!(at(s).1, sec_layout(s).page_of(b, c));
        // The same char reopens on the same page after a Back and reopen.
        tap(s, Target::Back);
        open_bk(s, "bk1");
        assert_eq!(at(s).1, sec_layout(s).page_of(b, c));
        // The tick re-reads on its own cadence and redraws only when something landed.
        let r = s.on_tick(1_000, 1.0);
        assert!(r.draws.iter().all(|d| !matches!(d, Draw::Whole { .. })));
    }

    #[test]
    fn progress_reaches_rows_and_chrome() {
        let (mut t, root) = book_session("bkpct");
        let secs = [text_section(0, 30), text_section(1, 30)];
        let total = chars_of(&secs[0]) + chars_of(&secs[1]);
        put_book(&root, "bk1", "r1", &secs, json!([]), json!([]));
        let idx = json!({"books": [{"id": "bk1", "title": "T", "stem": "s_B1", "rev": "r1"}]});
        std::fs::write(root.join("index.json"), idx.to_string()).unwrap();
        let s = &mut t.s;
        s.rejoin();
        assert_eq!(s.books[0].percent, None, "unread");
        open_bk(s, "bk1");
        s.prefs.after_nav = Some(1); // hide after a step: the frame is the plain hidden page
        tap(s, Target::NextItem);
        assert_eq!(at(s), (1, 0));
        // Book-wide: the whole first section over the total.
        let want = percent(chars_of(&secs[0]) as u64, total as u64);
        let nav = BarNav {
            prev: true,
            next: false,
            position: Some((2, 2)),
            progress: Some(want),
        };
        let fresh = sec_layout(s).page_frame(&s.fonts, 0, &nav, None, &|_| None);
        assert_eq!(
            s.frame.as_ref().unwrap().surface.data(),
            fresh.surface.data()
        );
        tap(s, Target::Back);
        assert_eq!(s.prefs.book_anchor("bk1", "r1").unwrap().percent, want);
        assert_eq!(
            s.books[0].percent,
            Some(want),
            "row shows the stored progress"
        );
        // Notes: the percent stored with the anchor reaches the rows' map and the chrome.
        cache_long_item(s, "long", 200);
        open(s, "long");
        s.render(now_secs());
        goto_page(s, 4);
        let expect = frac_percent(s.layout().unwrap().progress(4));
        assert!(expect > 0);
        let nav = BarNav {
            progress: Some(expect),
            ..BarNav::default()
        };
        let fresh = s
            .layout()
            .unwrap()
            .page_frame(&s.fonts, 4, &nav, None, &|_| None);
        assert_eq!(
            s.frame.as_ref().unwrap().surface.data(),
            fresh.surface.data()
        );
        tap(s, Target::Back);
        assert_eq!(s.note_progress().get("long"), Some(&expect));
    }

    #[test]
    fn last_page_reads_100_percent() {
        let (mut t, root) = book_session("bk100");
        let secs = [text_section(0, 30), text_section(1, 30)];
        put_book(&root, "bk1", "r1", &secs, json!([]), json!([]));
        let idx = json!({"books": [{"id": "bk1", "title": "T", "stem": "s_B1", "rev": "r1"}]});
        std::fs::write(root.join("index.json"), idx.to_string()).unwrap();
        let s = &mut t.s;
        s.rejoin();
        // A book's earlier section, last page: not 100.
        open_bk(s, "bk1");
        let last = sec_layout(s).page_count() - 1;
        assert!(last > 0);
        goto_page(s, last);
        tap(s, Target::Back);
        let early = s.prefs.book_anchor("bk1", "r1").unwrap().percent;
        assert!(early > 0 && early < 100, "{early}");
        // The last section's last page: 100, in the saved anchor and the row.
        open_bk(s, "bk1");
        tap(s, Target::NextItem);
        assert_eq!(at(s).0, 1);
        let last = sec_layout(s).page_count() - 1;
        goto_page(s, last);
        tap(s, Target::Back);
        assert_eq!(s.prefs.book_anchor("bk1", "r1").unwrap().percent, 100);
        assert_eq!(s.books[0].percent, Some(100));
        // A note's last page reads 100; an earlier page does not.
        cache_long_item(s, "long", 200);
        open(s, "long");
        s.render(now_secs());
        let last = s.layout().unwrap().page_count() - 1;
        goto_page(s, last - 1);
        tap(s, Target::Back);
        assert!(s.note_progress().get("long").copied().unwrap() < 100);
        open(s, "long");
        s.render(now_secs());
        goto_page(s, last);
        tap(s, Target::Back);
        assert_eq!(s.note_progress().get("long"), Some(&100));
        // A one-page note reads 100 as soon as it is opened.
        cache_long_item(s, "one", 1);
        open(s, "one");
        s.render(now_secs());
        assert_eq!(s.layout().unwrap().page_count(), 1);
        tap(s, Target::Back);
        assert_eq!(s.note_progress().get("one"), Some(&100));
    }
}
