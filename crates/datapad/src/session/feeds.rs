//! Feed accessors, queue order and item navigation, and the dashboard, index and Settings inputs.

use crate::away;
use crate::books::BookStore;
use crate::clock;
use crate::config::AwayMode;
use crate::net;
use crate::session::Session;
use crate::store::{K_ASTRO, K_DAILY, K_RATE, K_READING, K_WEATHER};
use crate::view::View;
use feeds::cache::{Cache, Cached};
use feeds::models::{BookCollections, BookIndex, QuoteSet};
use serde::de::DeserializeOwned;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use ui::{
    Astro, AwayChoice, BarNav, CardId, Daily, DashboardInput, DeviceStatus, Feed, Forecast, Frame,
    IndexMarks, LightPreset, QueueId, RateLimits, ReadingIndex, SearchHit, SearchRow,
    SettingsInput, Target, REFRESH_CHOICES_MIN,
};

/// One cached feed read, before any `now`-dependent classification.
#[derive(Debug)]
pub(super) enum Outcome<T> {
    Found(Cached<T>),
    /// The file was never written.
    Absent,
    /// The read failed (the error text, as `Feed::Missing` carries it).
    Failed(String),
}

impl<T> Outcome<T> {
    fn read(cache: &Cache, key: &str) -> Outcome<T>
    where
        T: DeserializeOwned,
    {
        match cache.read_at::<T>(key, 0) {
            Ok(Some(c)) => Outcome::Found(c),
            Ok(None) => Outcome::Absent,
            Err(e) => Outcome::Failed(e.to_string()),
        }
    }

    /// The parsed value, if the read found one.
    pub(super) fn value(&self) -> Option<&T> {
        match self {
            Outcome::Found(c) => Some(&c.value),
            _ => None,
        }
    }

    /// The UI feed state at `now` (age and staleness are computed here, on every call).
    fn feed(&self, now: u64, stale_after: u64) -> Feed<T>
    where
        T: Clone,
    {
        match self {
            Outcome::Found(c) => {
                let c = Cached {
                    value: c.value.clone(),
                    fetched_at: c.fetched_at,
                    age_secs: now.saturating_sub(c.fetched_at),
                };
                if c.is_stale(stale_after) {
                    Feed::Stale(c)
                } else {
                    Feed::Fresh(c)
                }
            }
            Outcome::Absent => Feed::Missing(None),
            Outcome::Failed(e) => Feed::Missing(Some(e.clone())),
        }
    }
}

type Slot<T> = RefCell<Option<Rc<T>>>;

/// The slot's value, read from its file on first use.
fn fill<T>(slot: &Slot<T>, read: impl FnOnce() -> T) -> Rc<T> {
    slot.borrow_mut()
        .get_or_insert_with(|| Rc::new(read()))
        .clone()
}

/// The session's parsed cached files: each slot is filled on first use and emptied only at the net event that follows the worker's write of its file, so no render or tap parses a file twice. Errors and absences are memoised like values.
///
/// - `Refreshed`: the feeds and the quote sets ([`FeedMemo::clear`]).
/// - `BookOpened` and `BookIndex`: the book index ([`FeedMemo::clear_book_index`]).
/// - `BookIndex`: the collections too ([`FeedMemo::clear_collections`]). The book lookups run after `Refreshed`, which therefore leaves both book slots.
#[derive(Debug, Default)]
pub(super) struct FeedMemo {
    reading: Slot<Outcome<ReadingIndex>>,
    weather: Slot<Outcome<Forecast>>,
    astro: Slot<Outcome<Astro>>,
    rate: Slot<Outcome<RateLimits>>,
    daily: Slot<Outcome<Daily>>,
    quote_sets: Slot<Vec<QuoteSet>>,
    book_index: Slot<Option<BookIndex>>,
    collections: Slot<BookCollections>,
}

impl FeedMemo {
    pub(super) fn clear(&self) {
        self.reading.take();
        self.weather.take();
        self.astro.take();
        self.rate.take();
        self.daily.take();
        self.quote_sets.take();
    }

    pub(super) fn clear_book_index(&self) {
        self.book_index.take();
    }

    pub(super) fn clear_collections(&self) {
        self.collections.take();
    }

    fn get<T>(slot: &Slot<Outcome<T>>, cache: &Cache, key: &str) -> Rc<Outcome<T>>
    where
        T: DeserializeOwned,
    {
        fill(slot, || Outcome::read(cache, key))
    }

    /// The cached reading index outcome (not gated on the configured reading URL).
    pub(super) fn reading(&self, cache: &Cache) -> Rc<Outcome<ReadingIndex>> {
        Self::get(&self.reading, cache, K_READING)
    }

    /// The cached quote sets (empty on a miss or a parse error).
    pub(super) fn quote_sets(&self, cache: &Cache) -> Rc<Vec<QuoteSet>> {
        fill(&self.quote_sets, || away::cached_sets(cache))
    }

    /// The local book index (`None` = never fetched or unreadable).
    pub(super) fn book_index(&self, store: &BookStore) -> Rc<Option<BookIndex>> {
        fill(&self.book_index, || store.load_index())
    }

    /// The cached collections (none when never fetched or unreadable).
    pub(super) fn collections(&self, store: &BookStore) -> Rc<BookCollections> {
        fill(&self.collections, || {
            store.load_collections().unwrap_or_default()
        })
    }
}

/// The search view's memory: the last query and page as rendered (in memory only, so reopening
/// search shows them again) and the row set of the current search view.
#[derive(Debug, Default)]
pub(super) struct Search {
    /// The query and page last rendered (the page is clamped by then); blank before the first.
    last: (String, usize),
    /// Every searchable row, read once when the view opens (`None` = rebuild on the next render).
    /// The frame and the hit map both come from this one snapshot; a refresh or a Bookshelf read
    /// that lands while search is open changes nothing here until search is reopened.
    rows: Option<Vec<SearchRow>>,
}

impl Search {
    /// Remember `view` when it is the search view (called after each render).
    pub(super) fn keep(&mut self, view: &View) {
        if let View::Search { query, page, .. } = view {
            self.last = (query.clone(), *page);
        }
    }

    /// Search is entered again: the next render reads the row set anew.
    pub(super) fn reread(&mut self) {
        self.rows = None;
    }
}

/// Whether `c` is a key the search keyboard produces (a-z, 0-9, space).
fn is_search_key(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' '
}

impl Session {
    /// Open the search view over `from` (the dashboard or a list), at the remembered query and
    /// page; the row set is read again on the next render.
    pub(super) fn open_search(&mut self, from: View) {
        self.search.reread();
        let (query, page) = self.search.last.clone();
        self.go(View::Search {
            query,
            page,
            from: Box::new(from),
        });
    }

    /// The query and results page of the search view on screen (empty and 0 elsewhere).
    pub(super) fn search_state(&self) -> (String, usize) {
        match &self.view {
            View::Search { query, page, .. } => (query.clone(), *page),
            _ => (String::new(), 0),
        }
    }

    /// A search key or page edit of the view on screen: `true` when something changed (the page
    /// resets to 0 on a query edit).
    pub(super) fn search_key(&mut self, t: &Target) -> bool {
        let View::Search { query, page, .. } = &mut self.view else {
            return false;
        };
        let before = query.clone();
        match t {
            Target::Key(c) if is_search_key(*c) => query.push(*c),
            Target::KeyBackspace => {
                query.pop();
            }
            Target::KeyClear => query.clear(),
            _ => return false,
        }
        if *query == before {
            return false;
        }
        *page = 0;
        true
    }

    /// The queue the search row for reading item `id` showed (the first row of the snapshot with
    /// that id; the dashboard's selected tab when the id is not in it).
    pub(super) fn search_queue_of(&self, id: &str) -> QueueId {
        let rows = self.search.rows.as_deref().unwrap_or(&[]);
        ui::search_row_queue(rows, &Target::ReadingRow(id.to_string())).unwrap_or(self.queue_tab)
    }

    /// The frame of the search view: the snapshot rows that match `query`, page `page`.
    pub(super) fn search_frame(&mut self, query: &str, page: usize, now: u64) -> Frame {
        if self.search.rows.is_none() {
            self.search.rows = Some(self.search_rows(now));
        }
        let all = self.search.rows.as_deref().unwrap_or(&[]);
        let hits: Vec<SearchRow> = all
            .iter()
            .filter(|r| {
                let by = r.byline.as_deref().unwrap_or("");
                ui::search_match(query, &[&r.title, by])
            })
            .cloned()
            .collect();
        ui::search_view(
            &self.fonts,
            query,
            &hits,
            page,
            self.orientation,
            self.light.selected(),
        )
    }

    /// Every searchable row, in order: the reading queue items (Today, Works, Backlog; one that is
    /// in several queues once, under the first), then the Bookshelf rows. Read marks are applied.
    fn search_rows(&self, _now: u64) -> Vec<SearchRow> {
        let read = self.read_set();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        let memo = self.reading_memo();
        if let Some(idx) = memo.as_deref().and_then(Outcome::value) {
            for queue in [QueueId::Today, QueueId::Works, QueueId::Backlog] {
                for e in ui::queue_entries(idx, queue) {
                    if seen.insert(e.id.clone()) {
                        rows.push(SearchRow {
                            title: e.title.clone(),
                            byline: e.publication.clone(),
                            hit: SearchHit::Reading {
                                id: e.id.clone(),
                                queue,
                            },
                            read: read.contains(&e.id),
                        });
                    }
                }
            }
        }
        for b in &self.books {
            rows.push(SearchRow {
                title: b.title.clone(),
                byline: b.author.clone(),
                hit: match &b.book {
                    Some(id) => SearchHit::OpenBook(id.clone()),
                    None => SearchHit::Book(b.path.clone()),
                },
                read: false,
            });
        }
        rows
    }

    /// The feed refresh interval in force (Settings override, else `config.json`).
    pub fn refresh_secs(&self) -> u64 {
        self.prefs.refresh_secs(&self.cfg)
    }

    /// Cached feeds older than this are Stale: twice the effective refresh interval, so a
    /// Settings change moves it too.
    pub fn stale_after(&self) -> u64 {
        self.refresh_secs() * 2
    }

    /// Suspend while away, as in force from the next away entry.
    pub fn suspend_enabled(&self) -> bool {
        self.prefs.suspend_enabled(&self.cfg)
    }

    pub fn reading_feed(&self, now: u64) -> Feed<ReadingIndex> {
        if self.cfg.reading_base().is_none() {
            return Feed::Missing(Some("not configured".into()));
        }
        self.memo.reading(&self.cache).feed(now, self.stale_after())
    }

    /// The memoised reading index outcome when reading is configured (no deep clone).
    fn reading_memo(&self) -> Option<Rc<Outcome<ReadingIndex>>> {
        self.cfg.reading_base()?;
        Some(self.memo.reading(&self.cache))
    }

    fn weather_feed(&self, now: u64) -> Feed<Forecast> {
        FeedMemo::get(&self.memo.weather, &self.cache, K_WEATHER).feed(now, self.stale_after())
    }

    fn astro_feed(&self, now: u64) -> Feed<Astro> {
        FeedMemo::get(&self.memo.astro, &self.cache, K_ASTRO).feed(now, self.stale_after())
    }

    fn rate_feed(&self, now: u64) -> Feed<RateLimits> {
        FeedMemo::get(&self.memo.rate, &self.cache, K_RATE).feed(now, self.stale_after())
    }

    fn daily_feed(&self, now: u64) -> Feed<Daily> {
        FeedMemo::get(&self.memo.daily, &self.cache, K_DAILY).feed(now, self.stale_after())
    }

    /// The ids the queue's index lists, in index order: the queue's entries minus the locally
    /// read ones (what `reading_index` shows), plus `keep` (the open item, so marking it read
    /// does not lose its neighbours).
    pub(super) fn queue_order(&self, queue: QueueId, keep: Option<&str>, _now: u64) -> Vec<String> {
        let read = self.read_set();
        let memo = self.reading_memo();
        match memo.as_deref().and_then(Outcome::value) {
            Some(idx) if queue != QueueId::Bookshelf => ui::queue_entries(idx, queue)
                .into_iter()
                .filter(|e| !read.contains(&e.id) || keep == Some(e.id.as_str()))
                .map(|e| e.id.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The reader bar state of the open item: neighbours in its queue's filtered order. An item
    /// that is not in the queue at all (the index refreshed it away) has neither neighbour and
    /// no position.
    pub(super) fn item_nav(
        &self,
        queue: QueueId,
        id: &str,
        now: u64,
        progress: Option<u8>,
    ) -> BarNav {
        let order = self.queue_order(queue, Some(id), now);
        match order.iter().position(|x| x == id) {
            Some(i) => BarNav {
                prev: i > 0,
                next: i + 1 < order.len(),
                position: Some((i + 1, order.len())),
                progress,
            },
            None => BarNav {
                progress,
                ..BarNav::default()
            },
        }
    }

    /// The neighbour of the open item (`step` -1 / +1) in its queue's order.
    pub(super) fn neighbour(&self, step: i32, now: u64) -> Option<String> {
        let View::Item { item, queue, .. } = &self.view else {
            return None;
        };
        let order = self.queue_order(*queue, Some(&item.id), now);
        let i = order.iter().position(|x| *x == item.id)?;
        let j = if step < 0 { i.checked_sub(1)? } else { i + 1 };
        order.get(j).cloned()
    }

    /// The frame of one index page (a queue's reading rows, or the empty Bookshelf).
    pub(super) fn index_frame(&self, queue: QueueId, page: usize, now: u64) -> Frame {
        if queue == QueueId::Bookshelf {
            return ui::bookshelf_index(
                &self.fonts,
                &self.books,
                page,
                self.orientation,
                self.books_note.as_deref(),
                self.light.selected(),
            );
        }
        ui::reading_index(
            &self.fonts,
            &self.reading_feed(now),
            Some(queue),
            page,
            self.orientation,
            &IndexMarks {
                read: self.read_set(),
                pending: self.pending.clone(),
                progress: self.note_progress(),
            },
            self.light.selected(),
        )
    }

    /// The index page that lists `id` (Back from an item that next/prev moved); `fallback` when
    /// the id is not listed (marked read meanwhile).
    pub(super) fn index_page_of(
        &self,
        queue: QueueId,
        id: &str,
        fallback: usize,
        now: u64,
    ) -> usize {
        // Layout only: drawing every page to find the row took ~0.5 s a page on the device, and
        // the whole queue when the id is not listed (a minute for a 1000-item Backlog).
        if queue == QueueId::Bookshelf {
            return fallback.min(self.index_frame(queue, 0, now).pages.max(1) - 1);
        }
        let feed = self.reading_feed(now);
        let read = self.read_set();
        ui::reading_index_page_of(&self.fonts, &feed, Some(queue), self.orientation, &read, id)
            .unwrap_or_else(|| {
                ui::reading_index_clamp_page(
                    &self.fonts,
                    &feed,
                    Some(queue),
                    self.orientation,
                    &read,
                    fallback,
                )
            })
    }

    /// The index page `list` opens for the open note `id`: the page that lists it, also when it is
    /// marked read meanwhile (the lookup ignores the read mark for this one id); an id the feed no
    /// longer lists gives `fallback` (the page it was opened from, 0 from the dashboard) clamped.
    pub(super) fn list_page_of(
        &self,
        queue: QueueId,
        id: &str,
        fallback: usize,
        now: u64,
    ) -> usize {
        if queue == QueueId::Bookshelf {
            return self.index_page_of(queue, id, fallback, now);
        }
        let feed = self.reading_feed(now);
        let read = self.read_set();
        let mut unread = read.clone();
        unread.remove(id);
        ui::reading_index_page_of(
            &self.fonts,
            &feed,
            Some(queue),
            self.orientation,
            &unread,
            id,
        )
        .unwrap_or_else(|| {
            ui::reading_index_clamp_page(
                &self.fonts,
                &feed,
                Some(queue),
                self.orientation,
                &read,
                fallback,
            )
        })
    }

    pub(super) fn settings_input(&self) -> SettingsInput {
        let mins = self.refresh_secs() / 60;
        let refresh_min = REFRESH_CHOICES_MIN
            .into_iter()
            .min_by_key(|&m| u64::from(m).abs_diff(mins))
            .unwrap_or(REFRESH_CHOICES_MIN[0]);
        let light = usize::from(self.light.selected());
        let tab = match &self.view {
            View::Settings { tab, .. } => *tab,
            _ => self.settings_tab,
        };
        SettingsInput {
            away_mode: match self.effective_mode() {
                AwayMode::None => AwayChoice::None,
                AwayMode::Gallery => AwayChoice::Gallery,
                AwayMode::Quote => AwayChoice::Quote,
                AwayMode::GalleryQuote => AwayChoice::Both,
                AwayMode::Mixed => AwayChoice::Mixed,
            },
            light: LightPreset::ALL[light],
            light_level: self.light.levels()[light],
            light_down: self.light.can_step(-1),
            light_up: self.light.can_step(1),
            orientation: self.orientation,
            reader_size: self.prefs.reader_size(),
            density: self.prefs.density(),
            refresh_min,
            auto_away_min: self.auto_away_min(),
            suspend: self.suspend_enabled(),
            // The mode for the next launch (override, else the launch value).
            usb_mode: self.prefs.usb_mode(&self.cfg),
            burn_style: self.prefs.burn_style(),
            after_nav: self.prefs.after_nav(),
            quote_size: self.prefs.quote_size(),
            quote_sets: if tab == ui::SettingsTab::Away {
                away::set_rows(&self.prefs.quote_sets(), &self.memo.quote_sets(&self.cache))
                    .into_iter()
                    .map(|(_, label, on)| (label, on))
                    .collect()
            } else {
                Vec::new()
            },
            tab,
            version: version_label(env!("CARGO_PKG_VERSION"), env!("FLEET_BUILD_ID")),
        }
    }

    pub(super) fn dashboard_input(&self, now: u64) -> DashboardInput {
        let l = clock::local(now);
        DashboardInput {
            clock: clock::hhmm(&l),
            date: clock::long_date(&l),
            device: DeviceStatus {
                battery_pct: self.battery,
                wifi: self.wifi_note.clone(),
                last_refresh: self.last_refresh.clone(),
            },
            weather: self.weather_feed(now),
            rate_limits: self.rate_feed(now),
            astro: self.astro_feed(now),
            daily: self.daily_feed(now),
            reading: self.reading_feed(now),
            bookshelf: self.books.clone(),
            progress: self.note_progress(),
            read: self.read_set(),
            queue_tab: self.queue_tab,
            density: self.prefs.density_preset(),
            light: self.light.selected(),
            busy: self.busy,
            usb: crate::usb::link().control(self.cfg.usb),
            utc_offset: clock::utc_offset(now),
            burn_style: self.prefs.burn_style(),
        }
    }

    /// The away mode in force: the dashboard pick, else `config.json`'s default.
    pub fn effective_mode(&self) -> AwayMode {
        self.away_mode.unwrap_or(self.cfg.away.mode)
    }

    pub fn read_set(&self) -> HashSet<String> {
        net::lock(&self.outbox).read_set()
    }

    /// Only the feeds of `card` are read (a non-fresh one asks for a refresh).
    pub(super) fn card_needs_refresh(&self, card: &CardId, now: u64) -> bool {
        match card {
            CardId::Weather => self.weather_feed(now).note().is_some(),
            CardId::TokenBurn => {
                self.rate_feed(now).note().is_some() || self.daily_feed(now).note().is_some()
            }
            CardId::Clock => false,
        }
    }

    /// Item ids of the reading rows on the frame (the visible index page).
    pub fn visible_rows(&self) -> Vec<String> {
        self.frame
            .iter()
            .flat_map(|f| f.targets.iter())
            .filter_map(|(_, t)| match t {
                Target::ReadingRow(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }
}

/// The Settings version line: `datapad <semver> (<first 7 characters of the build id>)`.
pub(super) fn version_label(version: &str, build_id: &str) -> String {
    let short: String = build_id.chars().take(7).collect();
    format!("datapad {version} ({short})")
}

#[cfg(test)]
mod version_tests {
    use super::version_label;

    #[test]
    fn version_label_shortens_the_build_id() {
        let id = "0e6b320aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(version_label("0.9.0", id), "datapad 0.9.0 (0e6b320)");
        assert_eq!(
            version_label("0.9.0", "0e6b320aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-dirty"),
            "datapad 0.9.0 (0e6b320)"
        );
        assert_eq!(version_label("1.0.0", "abc"), "datapad 1.0.0 (abc)");
    }
}
