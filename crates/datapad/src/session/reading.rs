//! The reading context: the open item or book, its layout cache, position and anchors.

use crate::books;
use crate::logf;
use crate::net;
use crate::net::Job;
use crate::sched::Wave;
use crate::session::{frac_percent, percent, NetCmd, Req, Resume, Session};
use crate::state::{BookAnchor, NoteAnchor};
use crate::store::{image_heads, item_images, needs_fetch_with, read_image_body, ImgHead};
use crate::view::View;
use feeds::cache::{CacheError, Cached};
use feeds::models::{item_key, Book};
use screen::Orientation;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;
use ui::{BarNav, Frame, ItemLayout, ReaderControls, ReadingItem, Source};

/// The images of an open note or book section: headers read at open, the pixel bytes of the drawn page read by [`Session::load_page_images`].
#[derive(Clone, Default)]
pub(super) struct PageImages {
    /// Every image's wire `src` and file, on disk or not.
    files: Vec<(String, PathBuf)>,
    /// Header size and readability, keyed by `src`.
    pub(super) heads: HashMap<String, ImgHead>,
    /// Raw PGMs of the drawn page, keyed by `src` (never more than that page's images).
    pub(super) bodies: HashMap<String, Vec<u8>>,
    /// The srcs whose bodies were last read (tried, readable or not).
    loaded: Vec<String>,
    /// Srcs whose draw-time read failed, already logged.
    pub(super) warned: HashSet<String>,
}

impl PageImages {
    /// The record of `files`: reads their headers, no body.
    fn open(files: Vec<(String, PathBuf)>) -> PageImages {
        PageImages {
            heads: image_heads(&files),
            files,
            ..PageImages::default()
        }
    }

    /// Images whose whole file is a readable PGM.
    fn readable(&self) -> usize {
        self.heads.values().filter(|h| h.readable).count()
    }

    /// The decoded size of a readable image, for the layout.
    fn dims(&self, src: &str) -> Option<(u32, u32)> {
        self.heads
            .get(src)
            .filter(|h| h.readable)
            .map(|h| (h.w, h.h))
    }

    /// The pixels of `src` on the drawn page (`None` = its placeholder).
    fn pixels(&self, src: &str) -> Option<ui::Gray<'_>> {
        let (w, h, data) = ui::parse_pgm(self.bodies.get(src)?)?;
        Some(ui::Gray { w, h, data })
    }

    /// While fewer than `want` images are readable, read the headers again; `true` = more have landed, and the new record is in place.
    pub(super) fn recheck(&mut self, want: usize) -> bool {
        let had = self.readable();
        if had >= want {
            return false;
        }
        let now = PageImages::open(self.files.clone());
        let landed = now.readable() > had;
        if landed {
            *self = now;
        }
        landed
    }
}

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
/// one image record.
pub(super) struct Reading {
    /// `None` = a note.
    pub(super) book: Option<BookSrc>,
    /// The laid-out section ([`Reading::fresh`] is the one freshness test).
    pub(super) sec: Option<SecLayout>,
    /// The images of section `images_for` (`None` = no section laid out yet).
    pub(super) images: PageImages,
    pub(super) images_for: Option<u32>,
}

impl Reading {
    /// A note with its image record (made when it was opened).
    fn note(images: PageImages) -> Reading {
        Reading {
            book: None,
            sec: None,
            images,
            images_for: Some(0),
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
        let look = |src: &str| r.images.pixels(src);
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
                Some(l.page_frame(&self.fonts, *page, &nav, c.as_ref(), &look))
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
                Some(l.page_frame(&self.fonts, *page, &nav, c.as_ref(), &look))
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
            self.read = Some(Reading::note(PageImages::default()));
        }
        let preset = self.prefs.reader_preset();
        let r = self.read.as_mut()?;
        if r.fresh(section, self.orientation, preset).is_none() {
            let layout = match (&self.view, &r.book) {
                (View::Item { item, .. }, None) => {
                    let dims = |src: &str| r.images.dims(src);
                    ItemLayout::new(&self.fonts, item, self.orientation, preset, &dims)
                }
                (View::Book { .. }, Some(b)) => {
                    let sec = self.store.load_section(&b.book.id, &b.rev, section)?;
                    if r.images_for != Some(section) {
                        let files = self.store.section_images(&b.book.id, &b.rev, &sec);
                        r.images = PageImages::open(files);
                        r.images_for = Some(section);
                    }
                    let dims = |src: &str| r.images.dims(src);
                    ItemLayout::from_blocks(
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
    /// are placeholders. The item and its image record; `None` = not cached.
    pub(super) fn open_cached(&self, id: &str) -> Option<(ReadingItem, PageImages)> {
        self.open_read(id, self.cache.read::<ReadingItem>(&item_key(id)))
    }

    /// [`Self::open_cached`] on an item read already made.
    fn open_read(
        &self,
        id: &str,
        read: Result<Option<Cached<ReadingItem>>, CacheError>,
    ) -> Option<(ReadingItem, PageImages)> {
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
        let images = if item.id == id {
            let t = Instant::now();
            let images = PageImages::open(item_images(self.cache.dir(), &item));
            logf!(
                "item {id}: images {} headers in {:.1} ms",
                images.heads.len(),
                t.elapsed().as_secs_f64() * 1e3
            );
            images
        } else {
            logf!("item {id}: payload id {:?} differs; no images", item.id);
            PageImages::default()
        };
        Some((item, images))
    }

    /// Read the pixel bytes of the found images on the note or book page about to be drawn into its [`PageImages`], replacing the previous page's. A redraw of the same page reads nothing; a
    /// body that cannot be read, is short, or whose header size differs from the open-time record
    /// is left out (the page draws its placeholder at the laid-out height) and logged once.
    pub(super) fn load_page_images(&mut self) {
        let (kind, id, page) = match &self.view {
            View::Item { item, page, .. } => ("item", &item.id, page),
            View::Book { id, page, .. } => ("book", id, page),
            _ => return,
        };
        let Some(r) = self.read.as_mut() else {
            return;
        };
        let images = &mut r.images;
        let Some(l) = r.sec.as_ref().map(|s| &s.layout) else {
            return;
        };
        let mut srcs: Vec<String> = Vec::new();
        for s in l.page_image_srcs(*page) {
            if !srcs.iter().any(|x| x == s) {
                srcs.push(s.to_string());
            }
        }
        if srcs == images.loaded {
            return;
        }
        images.bodies.clear();
        let t = Instant::now();
        let mut bytes = 0usize;
        for src in &srcs {
            let file = images.files.iter().find(|(s, _)| s == src);
            let body = file.and_then(|(_, path)| read_image_body(path));
            let why = match (&body, images.heads.get(src)) {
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
                images.bodies.insert(src.clone(), b);
            } else if images.warned.insert(src.clone()) {
                logf!("{kind} {id}: image {src}: {why}; placeholder");
            }
        }
        if !srcs.is_empty() {
            logf!(
                "{kind} {id}: page {page} images {} ({bytes} bytes) in {:.1} ms",
                srcs.len(),
                t.elapsed().as_secs_f64() * 1e3
            );
        }
        images.loaded = srcs;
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
    pub(super) fn open_item(&mut self, item: ReadingItem, images: PageImages) {
        let queue = match &self.view {
            View::Index { queue, .. } | View::Item { queue, .. } => *queue,
            // A search row opens under the queue its row showed (prev/next walks that queue).
            View::Search { .. } => self.search_queue_of(&item.id),
            _ => self.queue_tab,
        };
        let from = self.view.opener();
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
        self.read = Some(Reading::note(images));
        self.go(View::Item {
            item: Box::new(item),
            page: 0,
            from,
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
        if let Some((item, images)) = self.open_read(id, read) {
            if stale {
                // Shown as cached now; refreshed in the background (no hot swap).
                req.net
                    .push(NetCmd::Job(Job::Prefetch(vec![id.to_string()])));
            }
            self.open_item(item, images);
            Some(Wave::Nav)
        } else if self.cfg.reading_base().is_some() {
            self.pending = Some(id.to_string());
            req.net.push(NetCmd::Job(Job::Fetch(id.to_string())));
            Some(Wave::Nav)
        } else {
            logf!("item {id}: not cached and reading not configured");
            None
        }
    }
}

#[cfg(test)]
mod tests;
