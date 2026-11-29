//! The reading context: the open item or book, its layout cache, position and anchors.

use crate::books;
use crate::logf;
use crate::net;
use crate::sched::Wave;
use crate::session::{frac_percent, percent, NetCmd, Req, Resume, Session};
use crate::state::{BookAnchor, NoteAnchor};
use crate::store::{image_heads, needs_fetch_with, read_image_body, ImgHead};
use crate::view::{Origin, View};
use feeds::cache::{CacheError, Cached};
use feeds::models::{item_key, Book};
use screen::Orientation;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use ui::{BarNav, Frame, ItemLayout, ReaderControls, ReadingItem, Source};

/// The open-time record of a note's images (header size and readability), keyed by wire `src`.
type Heads = HashMap<String, ImgHead>;

/// A section laid out for one orientation and preset.
pub(super) struct SecLayout {
    section: u32,
    pub(super) layout: ItemLayout,
}

/// The open book: its manifest and rev, and the image jobs already queued this open.
pub(super) struct BookSrc {
    pub(super) book: Book,
    pub(super) rev: String,
    /// `(section, near_end)` image jobs already queued this open.
    pub(super) queued: HashSet<(u32, bool)>,
}

/// The open item or book (any of its views): a note is a one-section book (section 0, laid out
/// from the item its view carries). One layout cache keyed on (section, orientation, preset),
/// one image map; the images stay per kind: a note records image headers at open and reads the
/// pixel bytes of the drawn page ([`Session::load_page_images`]), a book loads a section's images
/// whole with the fetch hints of [`Session::book_hints`].
pub(super) struct Reading {
    /// `None` = a note.
    pub(super) book: Option<BookSrc>,
    /// The laid-out section ([`Reading::fresh`] is the one freshness test).
    pub(super) sec: Option<SecLayout>,
    /// Raw PGMs keyed by wire `src`: a book's section `images_for`, or a note's drawn page (never
    /// more than that page's images).
    pub(super) images: HashMap<String, Vec<u8>>,
    pub(super) images_for: Option<u32>,
    /// A note's open-time image record (empty for a book).
    pub(super) heads: Heads,
    /// The srcs whose bodies were last read for the note page on screen (tried, readable or not).
    pub(super) loaded: Vec<String>,
    /// Srcs whose draw-time read failed, already logged this open.
    pub(super) warned: HashSet<String>,
}

impl Reading {
    /// A note with its image header record (made when it was opened).
    fn note(heads: Heads) -> Reading {
        Reading {
            book: None,
            sec: None,
            images: HashMap::new(),
            images_for: Some(0),
            heads,
            loaded: Vec::new(),
            warned: HashSet::new(),
        }
    }

    /// The layout of `section`, if one exists for this orientation and (clamped) preset.
    fn fresh(&self, section: u32, o: Orientation, preset: u8) -> Option<&ItemLayout> {
        let preset = preset.min(ui::READER_SIZES.len() as u8 - 1);
        self.sec
            .as_ref()
            .filter(|s| {
                s.section == section && s.layout.orientation() == o && s.layout.preset() == preset
            })
            .map(|s| &s.layout)
    }

    /// Percent read when `page` of section `section`'s `layout` opens: a note's progress, a
    /// book's book-wide share of characters. The last page of a note, or of a book's last
    /// section, reads 100.
    fn percent(&self, section: u32, layout: &ItemLayout, page: usize) -> u8 {
        let last_page = page + 1 >= layout.page_count();
        let Some(b) = &self.book else {
            if last_page {
                return 100;
            }
            return frac_percent(layout.progress(page));
        };
        if last_page && section as usize + 1 >= b.book.sections.len() {
            return 100;
        }
        let before: u64 = b
            .book
            .sections
            .iter()
            .take(section as usize)
            .map(|i| u64::from(i.chars))
            .sum();
        percent(before + u64::from(layout.chars_before(page)), b.book.chars)
    }
}

/// The pixels of `src` from raw PGMs (`None` when absent or not a readable PGM).
fn pixels_of<'a>(images: &'a HashMap<String, Vec<u8>>, src: &str) -> Option<ui::Gray<'a>> {
    let (w, h, data) = ui::parse_pgm(images.get(src)?)?;
    Some(ui::Gray { w, h, data })
}

/// The decoded size of a readable image, for the layout: from a note's header record.
fn head_dims(heads: &Heads, src: &str) -> Option<(u32, u32)> {
    heads.get(src).filter(|h| h.readable).map(|h| (h.w, h.h))
}

/// The title of `section`: the first contents entry that lands in it, else the book's title.
fn section_title(book: &Book, section: u32) -> &str {
    book.toc
        .iter()
        .find(|e| e.anchor.section == section && !e.title.trim().is_empty())
        .map_or(book.title.as_str(), |e| e.title.as_str())
}

/// An index date `YYYY-MM-DD` as the short form `Nov 18`; `None` when it does not parse.
fn short_date(d: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut it = d.trim().splitn(3, '-');
    let (y, m, day) = (it.next()?, it.next()?, it.next()?);
    let ok = y.len() == 4 && m.len() == 2 && day.len() == 2;
    let (m, day): (usize, u32) = (m.parse().ok()?, day.parse().ok()?);
    let _: u32 = y.parse().ok().filter(|_| ok)?;
    ((1..=12).contains(&m) && (1..=31).contains(&day)).then(|| format!("{} {day}", MONTHS[m - 1]))
}

impl Session {
    /// The open book's manifest and rev, if a book is open.
    pub(super) fn open_book_src(&self) -> Option<&BookSrc> {
        self.read.as_ref().and_then(|r| r.book.as_ref())
    }

    /// The reader controls are up: only on an item or book page.
    pub fn controls_shown(&self) -> bool {
        self.controls && matches!(self.view, View::Item { .. } | View::Book { .. })
    }

    /// The frame of the open item or book view, its section laid out by [`Session::settle`].
    pub(super) fn reading_frame(&self, now: u64) -> Option<Frame> {
        let r = self.read.as_ref()?;
        let shown = self.controls;
        let look = |src: &str| pixels_of(&r.images, src);
        match (&self.view, &r.book) {
            (
                View::Item {
                    item, page, queue, ..
                },
                None,
            ) => {
                let l = r.fresh(0, self.orientation, self.prefs.reader_preset())?;
                let marked = net::lock(&self.outbox).marked(&item.id);
                let progress = Some(r.percent(0, l, *page));
                let nav = self.item_nav(*queue, &item.id, now, progress);
                // The index is read from the cache only when the controls are drawn.
                let date = shown
                    .then(|| {
                        self.reading_feed(now)
                            .value()
                            .and_then(|i| i.items.iter().find(|e| e.id == item.id))
                            .and_then(|e| e.date.as_deref())
                            .and_then(short_date)
                    })
                    .flatten();
                let c = shown.then(|| ReaderControls {
                    light: self.light.selected(),
                    title: &item.title,
                    source: Source::Note {
                        queue: Some(*queue),
                        publication: item.publication.as_deref(),
                        date: date.as_deref(),
                        marked,
                    },
                });
                Some(l.page_frame_with(&self.fonts, *page, &nav, c.as_ref(), &look))
            }
            (View::Book { section, page, .. }, Some(b)) => {
                let l = r.fresh(*section, self.orientation, self.prefs.reader_preset())?;
                let n = b.book.sections.len();
                let nav = BarNav {
                    prev: *section > 0,
                    next: (*section as usize) + 1 < n,
                    position: Some((*section as usize + 1, n)),
                    progress: Some(r.percent(*section, l, *page)),
                };
                let c = shown.then(|| ReaderControls {
                    light: self.light.selected(),
                    title: section_title(&b.book, *section),
                    source: Source::Book {
                        author: b.book.author.as_deref(),
                    },
                });
                Some(l.page_frame_with(&self.fonts, *page, &nav, c.as_ref(), &look))
            }
            _ => None,
        }
    }

    /// Lay out the open item's or book's section on screen (reusing a fresh layout), apply a
    /// pending resume to the view's page and clamp it. The page count; `None` when the section cannot be read.
    pub(super) fn settle(&mut self) -> Option<usize> {
        let (section, mut page) = match &self.view {
            View::Item { page, .. } => (0, *page),
            View::Book { section, page, .. } => (*section, *page),
            _ => return None,
        };
        // An item view always reads as a note (one is made if the view was set directly).
        if matches!(self.view, View::Item { .. })
            && !self.read.as_ref().is_some_and(|r| r.book.is_none())
        {
            self.read = Some(Reading::note(HashMap::new()));
        }
        let preset = self.prefs.reader_preset();
        let r = self.read.as_mut()?;
        if r.fresh(section, self.orientation, preset).is_none() {
            let layout = match (&self.view, &r.book) {
                (View::Item { item, .. }, None) => {
                    let heads = &r.heads;
                    let dims = |src: &str| head_dims(heads, src);
                    ItemLayout::new_dims(&self.fonts, item, self.orientation, preset, &dims)
                }
                (View::Book { .. }, Some(b)) => {
                    let sec = self.store.load_section(&b.book.id, &b.rev, section)?;
                    if r.images_for != Some(section) {
                        r.images = self.store.load_section_images(&b.book.id, &b.rev, section);
                        r.images_for = Some(section);
                    }
                    let images = &r.images;
                    // Dims from the bytes already in hand (a section's images are eager).
                    let dims = |src: &str| pixels_of(images, src).map(|g| (g.w, g.h));
                    ItemLayout::from_blocks_dims(
                        &self.fonts,
                        &b.book.title,
                        None,
                        &sec.blocks,
                        self.orientation,
                        preset,
                        &dims,
                    )
                }
                _ => return None,
            };
            r.sec = Some(SecLayout { section, layout });
        }
        let layout = &r.sec.as_ref()?.layout;
        match self.resume {
            Some(Resume {
                section: s,
                block,
                char,
            }) if s == section => {
                page = layout.page_of(block, char);
                self.resume = None;
            }
            _ => {}
        }
        let count = layout.page_count();
        self.view.set_page(page.min(count - 1));
        Some(count)
    }

    /// Open `id` from the cache only (never brings Wi-Fi up). Images on disk are shown, the rest
    /// are placeholders. The item and its images; `None` = not cached.
    pub(super) fn open_cached(&self, id: &str) -> Option<(ReadingItem, Heads)> {
        self.open_read(id, self.cache.read::<ReadingItem>(&item_key(id)))
    }

    /// [`Self::open_cached`] on an item read already made.
    fn open_read(
        &self,
        id: &str,
        read: Result<Option<Cached<ReadingItem>>, CacheError>,
    ) -> Option<(ReadingItem, Heads)> {
        let item = match read {
            Ok(Some(c)) => c.value,
            Ok(None) => return None,
            Err(e) => {
                logf!("item {id}: cache: {e}");
                return None;
            }
        };
        // Images are keyed to the id that was opened, never to an id the payload claims. Only the
        // headers are read here; pixel bytes follow per drawn page.
        let heads = if item.id == id {
            let t = Instant::now();
            let heads = image_heads(self.cache.dir(), &item);
            logf!(
                "item {id}: images {} headers in {:.1} ms",
                heads.len(),
                t.elapsed().as_secs_f64() * 1e3
            );
            heads
        } else {
            logf!("item {id}: payload id {:?} differs; no images", item.id);
            HashMap::new()
        };
        Some((item, heads))
    }

    /// Read the pixel bytes of the found images on the note page about to be drawn into
    /// `Reading.images`, replacing the previous page's. A redraw of the same page reads nothing; a
    /// body that cannot be read, is short, or whose header size differs from the open-time record
    /// is left out (the page draws its placeholder at the laid-out height) and logged once per src.
    pub(super) fn load_page_images(&mut self) {
        let View::Item { item, page, .. } = &self.view else {
            return;
        };
        let Some(r) = self.read.as_mut().filter(|r| r.book.is_none()) else {
            return;
        };
        let Some(l) = r.sec.as_ref().map(|s| &s.layout) else {
            return;
        };
        let mut srcs: Vec<String> = Vec::new();
        for s in l.page_image_srcs(*page) {
            if !srcs.iter().any(|x| x == s) {
                srcs.push(s.to_string());
            }
        }
        if srcs == r.loaded {
            return;
        }
        r.images.clear();
        let t = Instant::now();
        let mut bytes = 0usize;
        for src in &srcs {
            let body = read_image_body(self.cache.dir(), &item.id, src);
            let why = match (&body, r.heads.get(src)) {
                (None, _) => "unreadable",
                (Some(b), Some(h)) => match ui::parse_pgm(b) {
                    Some((w, hh, _)) if (w, hh) == (h.w, h.h) => "",
                    Some(_) => "size changed since open",
                    None => "short or invalid",
                },
                (Some(_), None) => "no open record",
            };
            if let (true, Some(b)) = (why.is_empty(), body) {
                bytes += b.len();
                r.images.insert(src.clone(), b);
            } else if r.warned.insert(src.clone()) {
                logf!("item {}: image {src}: {why}; placeholder", item.id);
            }
        }
        if !srcs.is_empty() {
            logf!(
                "item {}: page {page} images {} ({bytes} bytes) in {:.1} ms",
                item.id,
                srcs.len(),
                t.elapsed().as_secs_f64() * 1e3
            );
        }
        r.loaded = srcs;
    }

    /// The reading position of the item or book under any sub-view, from its live layout:
    /// `(section, block, char, percent)`; `None` when no layout for the current orientation and
    /// preset exists.
    pub(super) fn position(&self) -> Option<(u32, u32, u32, u8)> {
        let r = self.read.as_ref()?;
        let (section, page) = match (self.view.base(), &r.book) {
            (View::Item { page, .. }, None) => (0, *page),
            (View::Book { section, page, .. }, Some(_)) => (*section, *page),
            _ => return None,
        };
        let l = r.fresh(section, self.orientation, self.prefs.reader_preset())?;
        let (b, c) = l.anchor_of(page);
        Some((section, b, c, r.percent(section, l, page)))
    }

    /// Store the reading position of the open item or book in the anchors (no save).
    pub(super) fn record_position(&mut self) {
        let Some((section, block, char, percent)) = self.position() else {
            return;
        };
        match self.view.base() {
            View::Item { item, .. } => self.prefs.remember_note(NoteAnchor {
                id: item.id.clone(),
                block,
                char,
                percent,
            }),
            View::Book { id, rev, .. } => self.prefs.remember_book(BookAnchor {
                id: id.clone(),
                rev: rev.clone(),
                section,
                block,
                char,
                percent,
            }),
            _ => {}
        }
    }

    /// The next layout of the open item or book lands on the position now on screen.
    pub(super) fn hold(&mut self) {
        if let Some((section, block, char, _)) = self.position() {
            self.resume = Some(Resume {
                section,
                block,
                char,
            });
        }
    }

    pub(super) fn drop_layouts(&mut self) {
        if let Some(r) = &mut self.read {
            r.sec = None;
        }
    }

    /// The open item or book is being left (Back, next/prev, Settings, rotation): store its
    /// anchor and persist once. Page turns inside it never come here.
    pub(super) fn leave_reading(&mut self) {
        if matches!(self.view.base(), View::Item { .. } | View::Book { .. }) {
            self.record_position();
            self.persist();
        }
    }

    /// Drop the open book's context and unpin it from the store (an open note is kept).
    pub(super) fn close_book(&mut self) {
        if self.read.as_ref().is_some_and(|r| r.book.is_some()) {
            self.read = None;
            books::set_in_use(None);
        }
        self.resume = None;
    }

    /// Open a cached item from the current index page or the dashboard, or from the open item
    /// (next/prev keeps its queue and origin). The page is the remembered one when it was left
    /// under this orientation and reader preset, else 0; `render` clamps it to the page count.
    pub(super) fn open_item(&mut self, item: ReadingItem, heads: Heads) {
        let (queue, origin) = match &self.view {
            View::Index { queue, page } => (*queue, Origin::Index(*page)),
            View::Item { queue, origin, .. } => (*queue, *origin),
            // A search row opens under the queue its row showed (prev/next walks that queue).
            View::Search { .. } => (self.search_queue_of(&item.id), Origin::Search),
            _ => (self.queue_tab, Origin::Dashboard),
        };
        // Next/prev leaves the open item (a book cannot be open under an item view).
        self.leave_reading();
        self.close_book();
        // The saved text anchor, if any, decides the page.
        self.resume = None;
        if let Some(a) = self.prefs.note_anchor(&item.id) {
            self.resume = Some(Resume {
                section: 0,
                block: a.block,
                char: a.char,
            });
        }
        // Every open starts hidden; a prev/next step under the stay-shown setting shows them after.
        self.controls = false;
        self.read = Some(Reading::note(heads));
        self.go(View::Item {
            item: Box::new(item),
            page: 0,
            origin,
            queue,
        });
    }

    /// Open `id` as a tapped index row does: from the cache (refreshing a stale copy in the
    /// background), else an item fetch with the row pending. The wave to redraw with.
    pub(super) fn open_row(&mut self, id: &str, req: &mut Req) -> Option<Wave> {
        // One item read and parse serves both the staleness check and the open; the index rev
        // comes from the memoised index (read regardless of the reading URL, as `index_revs` did).
        let read = self.cache.read::<ReadingItem>(&item_key(id));
        let cached = matches!(&read, Ok(Some(c)) if c.value.id == id);
        let index_rev = self
            .memo
            .reading(&self.cache)
            .value()
            .and_then(|i| i.items.iter().rev().find(|e| e.id == id))
            .and_then(|e| e.rev.clone());
        let stale = needs_fetch_with(&self.cache, id, index_rev.as_deref(), cached);
        if let Some((item, heads)) = self.open_read(id, read) {
            if stale {
                // Shown as cached now; refreshed in the background (no hot swap).
                req.net.push(NetCmd::Prefetch(vec![id.to_string()]));
            }
            self.open_item(item, heads);
            Some(Wave::Nav)
        } else if self.cfg.reading_base().is_some() {
            self.pending = Some(id.to_string());
            req.net.push(NetCmd::Fetch(id.to_string()));
            Some(Wave::Nav)
        } else {
            logf!("item {id}: not cached and reading not configured");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::books::BookStore;
    use crate::net::NetDone;
    use crate::sched::Wave;
    use crate::session::testkit::*;
    use crate::session::Session;
    use crate::session::{Draw, NetCmd, Req};
    use crate::state;
    use crate::state::State;
    use crate::store::K_ASTRO;
    use crate::view::{Origin, View};
    use feeds::cache::now_secs;
    use feeds::models::item_key;
    use screen::Orientation;
    use serde_json::json;
    use std::time::Instant;
    use ui::{BarNav, QueueId, Setting, Target};

    #[test]
    fn short_dates_and_section_titles() {
        use super::{section_title, short_date};
        assert_eq!(short_date("2026-11-18").as_deref(), Some("Nov 18"));
        assert_eq!(short_date("2026-01-05").as_deref(), Some("Jan 5"));
        for bad in [
            "",
            "2026-13-01",
            "2026-11",
            "x-11-18",
            "2026-11-00",
            "26-11-18",
        ] {
            assert_eq!(short_date(bad), None, "{bad:?}");
        }
        let book: feeds::models::Book = serde_json::from_value(serde_json::json!({
            "id": "b", "rev": "r", "title": "The Book",
            "toc": [
                {"title": "Part", "anchor": {"section": 1, "block": 0, "char": 0}},
                {"title": "  ", "anchor": {"section": 2, "block": 0, "char": 0}}
            ]
        }))
        .unwrap();
        assert_eq!(section_title(&book, 1), "Part");
        assert_eq!(
            section_title(&book, 0),
            "The Book",
            "no entry: the book title"
        );
        assert_eq!(
            section_title(&book, 2),
            "The Book",
            "blank title: the book title"
        );
    }

    #[test]
    fn item_layout_is_per_orientation_and_dropped_on_open() {
        let mut t = session("layout");
        let s = &mut t.s;
        let para =
            "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.";
        let blocks: Vec<_> = (0..40)
            .map(|_| serde_json::json!({"kind": "paragraph", "text": para}))
            .collect();
        let body = serde_json::json!({"id": "long", "title": "t", "blocks": blocks}).to_string();
        s.cache.write(&item_key("long"), &body).unwrap();
        let (item, images) = s.open_cached("long").unwrap();
        s.open_item(item.clone(), images.clone());
        assert!(s.layout().is_none(), "an open drops the layout");
        s.render(0);
        let pages = s.pages();
        assert!(pages > 1, "multi-page fixture");
        assert_eq!(s.layout().unwrap().orientation(), Orientation::Portrait);
        // Rotation: page 0 and a layout for the new orientation; the frame matches a fresh render.
        s.orientation = Orientation::Landscape;
        s.view.first_page();
        s.render(0);
        assert_eq!(s.layout().unwrap().orientation(), Orientation::Landscape);
        let f = s.frame.as_ref().unwrap();
        assert_eq!(f.orientation, Orientation::Landscape);
        let fresh = ui::ItemLayout::new(
            &s.fonts,
            &item,
            Orientation::Landscape,
            state::READER_DEFAULT,
            &|_| None,
        )
        .page_frame(
            &s.fonts,
            0,
            &BarNav {
                progress: Some(0),
                ..BarNav::default()
            },
            None,
        );
        assert_eq!(f.surface.data(), fresh.surface.data());
        assert_eq!(f.pages, fresh.pages);
        // Opening again (even the same id) rebuilds.
        s.open_item(item, images);
        assert!(s.layout().is_none());
        s.view = View::Dashboard;
        s.render(0);
        assert!(s.layout().is_none(), "leaving the item frees it");
    }

    #[test]
    fn uncached_row_fetches_then_opens_or_abandons() {
        let mut t = session("fetch");
        let s = &mut t.s;
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        let now = Instant::now();
        let r = s.on_tap(Some(&Target::ReadingRow("b".into())), now, 0, no_drain);
        assert_eq!(r.net, [NetCmd::Fetch("b".into())]);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.pending.as_deref(), Some("b"));
        // The fetch lands: the item opens with a nav redraw.
        cache_item(s, "b");
        let r = s.on_net(NetDone::Fetched {
            id: "b".into(),
            ok: true,
        });
        let done = Draw::Whole {
            wave: Wave::Nav,
            turned: false,
            prefetch_index: false,
        };
        assert_eq!(r.draws, [done]);
        assert!(matches!(&s.view, View::Item { item, .. } if item.id == "b"));
        // Abandoned: a tap on nothing while pending clears the busy row with a nav redraw.
        s.view = View::Index {
            queue: QueueId::Today,
            page: 0,
        };
        s.on_tap(Some(&Target::ReadingRow("c".into())), now, 0, no_drain);
        let r = s.on_tap(None, now, 0, no_drain);
        assert_eq!(r.draws, [whole(Wave::Nav, false)]);
        assert_eq!(s.pending, None);
        // Its late result is ignored.
        let r = s.on_net(NetDone::Fetched {
            id: "c".into(),
            ok: false,
        });
        assert_eq!(r, Req::default());
    }

    #[test]
    fn item_anchor_is_remembered_across_back_and_a_relaunch() {
        let mut t = session("pagemem");
        let (now, wall) = (Instant::now(), now_secs());
        {
            let s = &mut t.s;
            cache_long_item(s, "long", 200);
            cache_item(s, "other");
            open(s, "long");
            s.render(wall);
            assert!(s.pages() > 5, "multi-page fixture");
            assert_eq!(item_page(s), 0, "no memory yet: page 0");
            s.view.set_page(3);
            let a3 = anchor_at(s, 3);
            // Back records the anchor; a reopen in the same session restores its page.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            assert_eq!(note_anchor_of(s, "long"), a3);
            open(s, "long");
            s.render(wall);
            assert_eq!(item_page(s), 3);
            // Turning pages inside the item writes nothing: the file still has page 3's anchor.
            s.view.set_page(5);
            let on_disk = State::load(&t.dir.join("state.json")).0;
            let d = on_disk.prefs.note_anchor("long").unwrap();
            assert_eq!((d.block, d.char), a3);
            // Leaving through Settings records the new anchor.
            let a5 = anchor_at(s, 5);
            s.on_tap(Some(&Target::Settings), now, wall, no_drain);
            let d = State::load(&t.dir.join("state.json")).0;
            let d = d.prefs.note_anchor("long").unwrap();
            assert_eq!((d.block, d.char), a5);
            // Back from Settings lands on the same page; exit with the item open records it too.
            s.on_tap(Some(&Target::Back), now, wall, no_drain);
            s.render(wall);
            assert_eq!(item_page(s), 5);
            s.view.set_page(4);
            let a4 = anchor_at(s, 4);
            s.on_exit();
            assert_eq!(note_anchor_of(s, "long"), a4);
        }
        let mut s2 = relaunch(&t);
        open(&mut s2, "long");
        s2.render(wall);
        assert_eq!(item_page(&s2), 4, "restored after a relaunch");
        assert_eq!(s2.prefs.note_anchors.len(), 1, "one entry per item");
        // A different item has no memory.
        open(&mut s2, "other");
        s2.render(wall);
        assert_eq!(item_page(&s2), 0);
    }

    #[test]
    fn next_and_rotation_record_the_anchor_left() {
        let mut t = session("pageleave");
        let s = &mut t.s;
        let (now, wall) = (Instant::now(), now_secs());
        cache_index_sets(s, &[("a", &["works"]), ("b", &["works"])]);
        cache_long_item(s, "a", 60);
        cache_item(s, "b");
        s.queue_tab = QueueId::Works;
        s.on_tap(Some(&Target::ReadingRow("a".into())), now, wall, no_drain);
        s.render(wall);
        s.view.set_page(2);
        let a2 = anchor_at(s, 2);
        s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
        assert_eq!(item_id(s), "b");
        assert_eq!(note_anchor_of(s, "a"), a2, "next recorded the anchor left");
        s.render(wall);
        s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
        s.render(wall);
        assert_eq!((item_id(s), item_page(s)), ("a", 2));
        // Rotation records the anchor under the orientation that paginated it, and the new
        // layout lands on the page holding it.
        s.view.set_page(4);
        let a4 = anchor_at(s, 4);
        s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
        assert_eq!(s.orientation, Orientation::Landscape);
        assert_eq!(note_anchor_of(s, "a"), a4);
        s.render(wall);
        let l = s.layout().unwrap();
        assert_eq!(l.orientation(), Orientation::Landscape);
        assert_eq!(item_page(s), l.page_of(a4.0, a4.1));
        // A text size change (Settings) keeps the position too.
        let land = anchor_at(s, item_page(s));
        s.on_tap(Some(&Target::Settings), now, wall, no_drain);
        s.on_tap(
            Some(&Target::Set(Setting::ReaderSize(ui::ReaderSize::Large))),
            now,
            wall,
            no_drain,
        );
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        s.render(wall);
        let l = s.layout().unwrap();
        assert_eq!(l.preset(), 2);
        assert_eq!(item_page(s), l.page_of(land.0, land.1));
        assert!(
            l.anchor_of(item_page(s)).0 <= land.0,
            "the page starts at or before the block"
        );
    }

    /// The one freshness test clamps the preset: a layout built for an out-of-range preset (built
    /// as the last size) is fresh for it, so the position reads from it.
    #[test]
    fn freshness_clamps_the_preset_once() {
        let mut t = session("freshclamp");
        let s = &mut t.s;
        cache_item(s, "a");
        let (item, images) = s.open_cached("a").unwrap();
        s.open_item(item, images);
        s.prefs.reader_size = Some(9);
        s.render(0);
        let last = (ui::READER_SIZES.len() - 1) as u8;
        assert_eq!(s.layout().unwrap().preset(), last);
        let r = s.read.as_ref().unwrap();
        assert!(r.fresh(0, s.orientation, 9).is_some());
        assert!(r.fresh(0, s.orientation, last - 1).is_none());
        assert!(s.position().is_some());
    }

    #[test]
    fn reader_preset_change_rebuilds_the_layout() {
        let mut t = session("preset");
        let s = &mut t.s;
        let now = Instant::now();
        cache_item(s, "a");
        let (item, images) = s.open_cached("a").unwrap();
        s.open_item(item, images.clone());
        s.render(0);
        assert_eq!(s.layout().unwrap().preset(), 1);
        // Through Settings and back: the preset changed, so the layout is rebuilt for it.
        s.on_tap(Some(&Target::Settings), now, 0, no_drain);
        s.on_tap(
            Some(&Target::Set(Setting::ReaderSize(ui::ReaderSize::Large))),
            now,
            0,
            no_drain,
        );
        s.on_tap(Some(&Target::Back), now, 0, no_drain);
        assert!(matches!(s.view, View::Item { .. }));
        s.render(0);
        assert_eq!(s.layout().unwrap().preset(), 2);
    }

    #[test]
    fn open_cached_book_pins_and_records_the_read() {
        let (mut t, _root) = three_sections("bkopen");
        let s = &mut t.s;
        assert!(
            matches!(&s.view, View::Book { id, rev, section: 0, page: 0, origin: Origin::Index(0) }
            if id == "bk1" && rev == "r1")
        );
        assert!(s.prefs.book_reads.iter().any(|r| r.id == "bk1"));
        assert!(s.frame.as_ref().unwrap().pages > 1);
        // Back unpins and returns to the Bookshelf page it came from.
        tap(s, Target::Back);
        assert_eq!(
            s.view,
            View::Index {
                queue: QueueId::Bookshelf,
                page: 0
            }
        );
        assert!(s.open_book_src().is_none());
    }

    #[test]
    fn book_anchor_survives_size_and_orientation_changes_and_a_relaunch() {
        let (mut t, root) = three_sections("bkanchor");
        let wall = now_secs();
        let (sec, a) = {
            let s = &mut t.s;
            tap(s, Target::NextItem);
            tap(s, Target::NextItem);
            assert_eq!(at(s).0, 2);
            goto_page(s, 4);
            let (_, b, c, _) = s.position().unwrap();
            // Size change through Settings, then rotation, then back to the book.
            tap(s, Target::Settings);
            tap(s, Target::Set(Setting::ReaderSize(ui::ReaderSize::Large)));
            tap(s, Target::Back);
            assert_eq!(sec_layout(s).preset(), 2);
            let p = at(s).1;
            assert_eq!(p, sec_layout(s).page_of(b, c));
            assert!(
                sec_layout(s).anchor_of(p).0 <= b,
                "the page starts at or before the block"
            );
            // The anchor is the first char on the page it was taken from.
            let (_, b2, c2, _) = s.position().unwrap();
            tap(s, Target::Rotate);
            assert_eq!(sec_layout(s).orientation(), Orientation::Landscape);
            assert_eq!(at(s).1, sec_layout(s).page_of(b2, c2));
            let (_, b3, c3, _) = s.position().unwrap();
            s.on_exit();
            (2, (b3, c3))
        };
        // Relaunch: the stored anchor reopens on the page holding the same char.
        let mut s2 = relaunch(&t);
        s2.store = BookStore::new(&root);
        open_bk(&mut s2, "bk1");
        assert_eq!(at(&s2).0, sec);
        assert_eq!(s2.orientation, Orientation::Landscape);
        assert_eq!(at(&s2).1, sec_layout(&s2).page_of(a.0, a.1));
        // Another rev drops the anchor: the book opens at its start.
        s2.on_exit();
        put_book(
            &root,
            "bk1",
            "r2",
            &[text_section(0, 40)],
            json!([]),
            json!([]),
        );
        let mut s3 = relaunch(&t);
        s3.store = BookStore::new(&root);
        open_bk(&mut s3, "bk1");
        assert_eq!(at(&s3), (0, 0));
        let _ = wall;
    }

    #[test]
    fn reading_feed_is_read_once_until_a_refresh() {
        let mut t = session("memo-once");
        let s = &mut t.s;
        let now = now_secs();
        cache_index_sets(s, &[("a", &["today"])]);
        assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
        // A rewrite with no `Refreshed` is not seen: the memo answers.
        cache_index_sets(s, &[("a", &["today"]), ("b", &["today"])]);
        assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
        // Age is still computed from `now` on every call.
        let late = now + s.stale_after() + 10;
        assert!(matches!(s.reading_feed(late), ui::Feed::Stale(_)));
        assert!(matches!(s.reading_feed(now), ui::Feed::Fresh(_)));
        // Another feed: a corrupt rewrite is not seen either.
        s.cache.write(K_ASTRO, r#"{"days":[]}"#).unwrap();
        assert!(matches!(s.dashboard_input(now).astro, ui::Feed::Fresh(_)));
        s.cache.write(K_ASTRO, "[1]").unwrap();
        assert!(matches!(s.dashboard_input(now).astro, ui::Feed::Fresh(_)));
    }

    #[test]
    fn a_refresh_result_clears_the_memo() {
        for result in [Ok(()), Err("net down".to_string())] {
            let mut t = session("memo-refreshed");
            let s = &mut t.s;
            let now = now_secs();
            cache_index_sets(s, &[("a", &["today"])]);
            assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
            cache_index_sets(s, &[("a", &["today"]), ("b", &["today"])]);
            s.on_net(NetDone::Refreshed(result));
            assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 2);
        }
    }

    #[test]
    fn an_item_open_uses_the_memoised_index_rev() {
        let mut t = session("memo-open-rev");
        let s = &mut t.s;
        cache_index_sets(s, &[("a", &["today"])]);
        cache_item(s, "a");
        let mut req = Req::default();
        // Index without a rev: a cached item is current, nothing is prefetched.
        assert!(s.open_row("a", &mut req).is_some());
        assert!(req.net.is_empty(), "{:?}", req.net);
    }

    /// A note of `texts` paragraphs, an image block (declared `600x300`), as many paragraphs and a
    /// second image block; the files `0.pgm`/`1.pgm` hold `fill` rasters of `dims` (a file absent
    /// when `None`).
    fn cache_image_note(s: &Session, texts: usize, dims: [Option<(u32, u32)>; 2], fills: [u8; 2]) {
        let para = serde_json::json!({"kind": "paragraph", "text": "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor."});
        let image = |n: u32| {
            serde_json::json!({"kind": "image", "src": format!("img/img/{n}.pgm"),
                               "w": 600, "h": 300, "alt": "pic"})
        };
        let mut blocks = vec![para.clone(); texts];
        blocks.push(image(0));
        blocks.extend(vec![para; texts]);
        blocks.push(image(1));
        let body = serde_json::json!({"id": "img", "title": "t", "blocks": blocks}).to_string();
        s.cache.write(&item_key("img"), &body).unwrap();
        let dir = s.cache.dir().join("img/img");
        std::fs::create_dir_all(&dir).unwrap();
        for (n, d) in dims.iter().enumerate() {
            if let Some((w, h)) = *d {
                put_pgm(&dir.join(format!("{n}.pgm")), w, h, fills[n]);
            }
        }
    }

    fn put_pgm(path: &std::path::Path, w: u32, h: u32, v: u8) {
        let mut b = format!("P5\n{w} {h}\n255\n").into_bytes();
        b.extend(std::iter::repeat_n(v, (w * h) as usize));
        std::fs::write(path, b).unwrap();
    }

    /// Open the cached `img` note and lay it out (page 0 drawn).
    fn open_img(s: &mut Session) {
        let (item, heads) = s.open_cached("img").unwrap();
        s.open_item(item, heads);
        s.render(0);
    }

    /// Pages that carry a found image, with the page breaks as `(srcs per page)`.
    fn image_pages(s: &Session) -> (Vec<usize>, Vec<Vec<String>>) {
        let l = s.layout().unwrap();
        let per: Vec<Vec<String>> = (0..l.page_count())
            .map(|p| l.page_image_srcs(p).into_iter().map(String::from).collect())
            .collect();
        let with = (0..per.len()).filter(|&p| !per[p].is_empty()).collect();
        (with, per)
    }

    /// Pixels of `v` on the drawn frame.
    fn count(s: &Session, v: u8) -> usize {
        s.frame
            .as_ref()
            .unwrap()
            .surface
            .data()
            .iter()
            .filter(|&&p| p == v)
            .count()
    }

    fn show(s: &mut Session, page: usize) {
        s.view.set_page(page);
        s.render(0);
    }

    #[test]
    fn a_note_whose_first_page_has_no_image_reads_no_body() {
        let mut t = session("img-first");
        let s = &mut t.s;
        cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
        let before = crate::store::body_reads();
        open_img(s);
        let (with, _) = image_pages(s);
        assert!(with[0] > 0, "the fixture pushes the first image off page 0");
        assert_eq!(s.read.as_ref().unwrap().heads.len(), 2);
        assert_eq!(crate::store::body_reads(), before, "open + page 0: no body");
        assert!(s.read.as_ref().unwrap().images.is_empty());
    }

    #[test]
    fn drawing_an_image_page_reads_only_its_images_and_a_redraw_reads_none() {
        let mut t = session("img-page");
        let s = &mut t.s;
        cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
        open_img(s);
        let (with, per) = image_pages(s);
        let p = with[0];
        let before = crate::store::body_reads();
        show(s, p);
        assert_eq!(crate::store::body_reads() - before, per[p].len());
        assert!(count(s, 0x77) >= 600 * 300, "the page draws its raster");
        // The same page again, controls shown and hidden: nothing is read.
        s.controls = true;
        s.render(0);
        s.controls = false;
        s.render(0);
        assert_eq!(crate::store::body_reads() - before, per[p].len());
        assert_eq!(s.read.as_ref().unwrap().images.len(), per[p].len());
        // A page of the other image replaces it; a text-only page holds none.
        show(s, *with.last().unwrap());
        assert!(s.read.as_ref().unwrap().images.len() <= 1);
        show(s, 0);
        assert!(s.read.as_ref().unwrap().images.is_empty());
    }

    #[test]
    fn a_vanished_or_resized_file_draws_the_placeholder_without_reflow() {
        for scenario in ["deleted", "other-dims", "same-size"] {
            let mut t = session(&format!("img-{scenario}"));
            let s = &mut t.s;
            cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
            open_img(s);
            let (with, per) = image_pages(s);
            let count_before = s.layout().unwrap().page_count();
            let p = with[0];
            let path = s.cache.dir().join("img/img/0.pgm");
            match scenario {
                "deleted" => std::fs::remove_file(&path).unwrap(),
                "other-dims" => put_pgm(&path, 300, 300, 0x77),
                _ => put_pgm(&path, 600, 300, 0x22),
            }
            show(s, p);
            match scenario {
                "same-size" => {
                    assert!(count(s, 0x22) >= 600 * 300, "the new raster is drawn");
                    assert!(count(s, 0x77) < 600 * 300, "{}", count(s, 0x77));
                }
                _ => {
                    assert!(count(s, 0x77) < 600 * 300, "{scenario}: placeholder");
                    assert!(s.read.as_ref().unwrap().warned.contains("img/img/0.pgm"));
                }
            }
            // The layout is the one made at open, and a re-layout from the record equals it.
            assert_eq!(s.layout().unwrap().page_count(), count_before);
            s.drop_layouts();
            s.render(0);
            let (_, again) = image_pages(s);
            assert_eq!(again, per, "{scenario}: page breaks unchanged");
        }
    }

    #[test]
    fn a_pgm_whose_size_differs_from_its_block_lays_out_as_the_placeholder() {
        let mut t = session("img-mismatch");
        let s = &mut t.s;
        cache_image_note(s, 40, [Some((100, 50)), None], [0x77, 0x77]);
        let before = crate::store::body_reads();
        open_img(s);
        let (with, _) = image_pages(s);
        assert!(
            with.is_empty(),
            "no found image: every line is a placeholder"
        );
        for p in 0..s.layout().unwrap().page_count() {
            show(s, p);
        }
        assert_eq!(crate::store::body_reads(), before);
    }
}
