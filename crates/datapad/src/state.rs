//! `/mnt/us/datapad/state.json`: session state and Settings overrides persisted across runs.
//! Loading is lenient per field ([`StateFile`] keeps raw values); saving is the derived
//! [`Serialize`] of [`State`] itself, whose field order is the file's key order.

use std::path::Path;

use screen::Orientation;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::config::{AwayMode, Config, UsbMode};

pub const STATE_PATH: &str = "/mnt/us/datapad/state.json";

/// Session state persisted across runs in `state.json`: `{"orientation":"portrait"|"landscape",
/// "light":0..=2}`. Missing or malformed → portrait, light 0 (Moon, the dark-room pick).
/// Field order is the written key order; an unset override or an empty list is not written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    #[serde(serialize_with = "ser_orientation")]
    pub orientation: Orientation,
    pub light: u8,
    /// Away rotation index: advances on every away entry that shows gallery/quote content.
    pub away_next: u32,
    /// The mode picked on the dashboard control; overrides `config.json` `away.mode` when set.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_away_mode"
    )]
    pub away_mode: Option<AwayMode>,
    /// Settings overrides and reading positions (written after the four session fields above).
    #[serde(flatten)]
    pub prefs: Prefs,
}

/// The part of `state.json` the session keeps as one value: the Settings overrides (each
/// `None` = the config / built-in default applies), the legacy page memory and the reading
/// lists. The session owns orientation, light and the away fields itself (see [`State`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Prefs {
    /// Reader text preset, an index into `ui::READER_SIZES` (default 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reader_size: Option<u8>,
    /// Dashboard density, an index into `ui::DENSITIES` (default 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub density: Option<u8>,
    /// Feed refresh interval in minutes, one of `ui::REFRESH_CHOICES_MIN`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_min: Option<u32>,
    /// Suspend while away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspend: Option<bool>,
    /// The `usb.mode` override; read once per launch (state wins, else `config.json`). An
    /// unknown name is dropped at load.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_usb_mode"
    )]
    pub usb_mode: Option<UsbMode>,
    /// Auto-away minutes on battery (`0` = off); beats `config.json` `away.auto_minutes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_away_min: Option<u8>,
    /// Token-burn style, an index into `ui::BurnStyle::ALL` (default 0, Arc).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burn_style: Option<u8>,
    /// What a prev / next item or section tap does to the reader controls, an index into
    /// `ui::AFTER_NAV` (default 0, stay shown). Stored and shown; the reader consults it from WP-3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_nav: Option<u8>,
    /// Legacy page memory (0.7.x): where each recently left item stood, oldest leave first (see
    /// [`PageMemo`]). A pass-through: written back unchanged on every save until an item's first
    /// open takes its memo ([`State::take_page_memo`]); never written to by new leaves.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<PageMemo>,
    /// Reading positions of books, oldest leave first (key `books`), one per book id.
    #[serde(rename = "books", skip_serializing_if = "Vec::is_empty")]
    pub book_anchors: Vec<BookAnchor>,
    /// Reading positions of notes (reading items), oldest leave first (key `notes`), one per id.
    #[serde(rename = "notes", skip_serializing_if = "Vec::is_empty")]
    pub note_anchors: Vec<NoteAnchor>,
    /// When a book was last opened in datapad (key `last_read`), oldest first, one per book id.
    #[serde(rename = "last_read", skip_serializing_if = "Vec::is_empty")]
    pub book_reads: Vec<BookRead>,
}

/// Anchors are kept separately per kind so note churn never evicts a book.
pub const BOOK_ANCHORS_MAX: usize = 64;
pub const NOTE_ANCHORS_MAX: usize = 64;
/// Bound of the datapad last-read list (the Bookshelf ordering).
pub const BOOK_READS_MAX: usize = 128;

// List entries: field order is alphabetical by key, the order the file has always had.

/// Where a book was left: a text anchor in the rev `rev` (`section`, source `block`, `char`
/// offset), plus the book-wide percent read when it was left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookAnchor {
    #[serde(rename = "b")]
    pub block: u32,
    #[serde(rename = "c")]
    pub char: u32,
    pub id: String,
    #[serde(rename = "pct")]
    pub percent: u8,
    pub rev: String,
    #[serde(rename = "s")]
    pub section: u32,
}

/// Where a note was left: a text anchor (`block`, `char`) and the percent read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteAnchor {
    #[serde(rename = "b")]
    pub block: u32,
    #[serde(rename = "c")]
    pub char: u32,
    pub id: String,
    #[serde(rename = "pct")]
    pub percent: u8,
}

/// A book's last datapad open, epoch seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookRead {
    pub at: u64,
    pub id: String,
}

/// How many items the page memory keeps (the most recently left).
pub const PAGE_MEMORY_MAX: usize = 64;

/// Where an item was left: its page, under the orientation and reader preset that paginated it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMemo {
    pub id: String,
    #[serde(
        rename = "o",
        serialize_with = "ser_orientation",
        deserialize_with = "de_orientation"
    )]
    pub orientation: Orientation,
    pub page: usize,
    pub preset: u8,
}

pub const READER_DEFAULT: u8 = 1;
pub const DENSITY_DEFAULT: u8 = 1;

impl Default for State {
    fn default() -> Self {
        State {
            orientation: Orientation::Portrait,
            light: 0,
            away_next: 0,
            away_mode: None,
            prefs: Prefs::default(),
        }
    }
}

fn ser_orientation<S: Serializer>(o: &Orientation, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(o.name())
}

fn de_orientation<'de, D: Deserializer<'de>>(d: D) -> Result<Orientation, D::Error> {
    let name = String::deserialize(d)?;
    Orientation::parse(&name).ok_or_else(|| serde::de::Error::custom("unknown orientation"))
}

fn ser_away_mode<S: Serializer>(m: &Option<AwayMode>, s: S) -> Result<S::Ok, S::Error> {
    m.map(AwayMode::name).serialize(s)
}

fn ser_usb_mode<S: Serializer>(m: &Option<UsbMode>, s: S) -> Result<S::Ok, S::Error> {
    m.map(UsbMode::name).serialize(s)
}

#[derive(Deserialize)]
struct StateFile {
    orientation: String,
    light: u8,
    #[serde(default)]
    away_next: u32,
    #[serde(default)]
    away_mode: Option<String>,
    // Raw values: a wrong type or range in one override drops that field, never the file.
    #[serde(default)]
    reader_size: serde_json::Value,
    #[serde(default)]
    density: serde_json::Value,
    #[serde(default)]
    refresh_min: serde_json::Value,
    #[serde(default)]
    suspend: serde_json::Value,
    #[serde(default)]
    usb_mode: serde_json::Value,
    #[serde(default)]
    auto_away_min: serde_json::Value,
    #[serde(default)]
    burn_style: serde_json::Value,
    #[serde(default)]
    after_nav: serde_json::Value,
    // Raw: a malformed page map drops only the map, never the file.
    #[serde(default)]
    pages: serde_json::Value,
    #[serde(default)]
    books: serde_json::Value,
    #[serde(default)]
    notes: serde_json::Value,
    #[serde(default)]
    last_read: serde_json::Value,
}

/// An entry of a bounded keyed list (one entry per id).
trait Keyed {
    fn id(&self) -> &str;
}

impl Keyed for BookAnchor {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Keyed for NoteAnchor {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Keyed for BookRead {
    fn id(&self) -> &str {
        &self.id
    }
}

/// Record `e` in `list`: newest last, the same id replaces its older entry, the newest `max` kept.
fn push_bounded<T: Keyed>(list: &mut Vec<T>, e: T, max: usize) {
    list.retain(|x| x.id() != e.id());
    list.push(e);
    if list.len() > max {
        list.drain(..list.len() - max);
    }
}

/// A raw array's entries decoded one by one: a malformed (or `!valid`) entry drops only itself.
fn entries<'a, T: DeserializeOwned>(
    v: &'a serde_json::Value,
    valid: impl Fn(&T) -> bool + 'a,
) -> impl Iterator<Item = T> + 'a {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| T::deserialize(e).ok())
        .filter(move |e| valid(e))
}

/// A raw keyed list: entries in file order through [`push_bounded`] (oldest first, later
/// duplicates of an id replacing earlier ones, the newest `max` kept).
fn parse_keyed<T: Keyed + DeserializeOwned>(
    v: &serde_json::Value,
    max: usize,
    valid: impl Fn(&T) -> bool + 'static,
) -> Vec<T> {
    let mut out = Vec::new();
    for e in entries(v, valid) {
        push_bounded(&mut out, e, max);
    }
    out
}

/// A JSON number that is a valid index below `len`.
fn small_index(v: &serde_json::Value, len: usize) -> Option<u8> {
    v.as_u64()
        .filter(|n| (*n as usize) < len)
        .and_then(|n| u8::try_from(n).ok())
}

impl State {
    pub fn parse(text: &str) -> Option<State> {
        let f: StateFile = serde_json::from_str(text).ok()?;
        let orientation = Orientation::parse(&f.orientation)?;
        // The legacy page memory (an array, oldest first, the newest PAGE_MEMORY_MAX kept).
        let mut pages: Vec<PageMemo> = entries(&f.pages, |_| true).collect();
        if pages.len() > PAGE_MEMORY_MAX {
            pages.drain(..pages.len() - PAGE_MEMORY_MAX);
        }
        let percent_ok = |p: u8| p <= 100;
        let prefs = Prefs {
            reader_size: small_index(&f.reader_size, ui::READER_SIZES.len()),
            density: small_index(&f.density, ui::DENSITIES.len()),
            refresh_min: f
                .refresh_min
                .as_u64()
                .and_then(|m| u32::try_from(m).ok())
                .filter(|m| ui::REFRESH_CHOICES_MIN.contains(m)),
            suspend: f.suspend.as_bool(),
            auto_away_min: f.auto_away_min.as_u64().and_then(|m| u8::try_from(m).ok()),
            // An unknown name drops (the config value applies), like an unknown `away_mode`.
            usb_mode: f.usb_mode.as_str().and_then(UsbMode::parse),
            burn_style: small_index(&f.burn_style, ui::BurnStyle::ALL.len()),
            after_nav: small_index(&f.after_nav, ui::AFTER_NAV.len()),
            pages,
            book_anchors: parse_keyed(&f.books, BOOK_ANCHORS_MAX, move |a: &BookAnchor| {
                percent_ok(a.percent)
            }),
            note_anchors: parse_keyed(&f.notes, NOTE_ANCHORS_MAX, move |a: &NoteAnchor| {
                percent_ok(a.percent)
            }),
            book_reads: parse_keyed(&f.last_read, BOOK_READS_MAX, |_| true),
        };
        (f.light <= 2).then_some(State {
            orientation,
            light: f.light,
            away_next: f.away_next,
            // An unknown name is ignored (the config default applies), never a parse failure.
            away_mode: f.away_mode.as_deref().and_then(AwayMode::parse),
            prefs,
        })
    }

    /// The mode in force: the persisted pick, else the configured default.
    pub fn effective_mode(&self, cfg: &Config) -> AwayMode {
        self.away_mode.unwrap_or(cfg.away.mode)
    }

    /// Load from `path`; missing or malformed is defaults plus a message for the log.
    pub fn load(path: &Path) -> (State, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(t) => match State::parse(&t) {
                Some(s) => (s, None),
                None => (
                    State::default(),
                    Some(format!("{}: malformed", path.display())),
                ),
            },
            Err(e) => (State::default(), Some(format!("{}: {e}", path.display()))),
        }
    }

    pub fn to_json(&self) -> String {
        let mut j = serde_json::to_string(self).expect("state serializes");
        j.push('\n');
        j
    }

    /// Atomic save (tmp + fsync + rename).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        // Refused (handed back): a silent `Ok`, nothing written.
        crate::lifecycle::guarded_write(|| {
            feeds::cache::write_atomic(path, self.to_json().as_bytes())
                .map_err(|e| format!("write {}: {e}", path.display()))
        })
        .unwrap_or(Ok(()))
    }
}

impl Prefs {
    /// Record where a book was left (newest last, one per id, the newest [`BOOK_ANCHORS_MAX`]).
    pub fn remember_book(&mut self, a: BookAnchor) {
        push_bounded(&mut self.book_anchors, a, BOOK_ANCHORS_MAX);
    }

    /// The anchor of book `id`, only for the rev it was taken in.
    pub fn book_anchor(&self, id: &str, rev: &str) -> Option<&BookAnchor> {
        self.book_anchors
            .iter()
            .find(|a| a.id == id && a.rev == rev)
    }

    /// Record where a note was left (newest last, one per id, the newest [`NOTE_ANCHORS_MAX`]).
    pub fn remember_note(&mut self, a: NoteAnchor) {
        push_bounded(&mut self.note_anchors, a, NOTE_ANCHORS_MAX);
    }

    pub fn note_anchor(&self, id: &str) -> Option<&NoteAnchor> {
        self.note_anchors.iter().find(|a| a.id == id)
    }

    /// Record a datapad open of book `id` at `at` (epoch seconds).
    pub fn remember_read(&mut self, id: &str, at: u64) {
        let r = BookRead {
            at,
            id: id.to_string(),
        };
        push_bounded(&mut self.book_reads, r, BOOK_READS_MAX);
    }

    /// Remove and return the legacy page memo of `id` (its first open converts or drops it).
    pub fn take_page_memo(&mut self, id: &str) -> Option<PageMemo> {
        let i = self.pages.iter().position(|m| m.id == id)?;
        Some(self.pages.remove(i))
    }

    /// The USB mode for this launch: the Settings override, else the config value.
    pub fn usb_mode(&self, cfg: &Config) -> UsbMode {
        self.usb_mode.unwrap_or(cfg.usb)
    }

    /// Reader text preset in force.
    pub fn reader_preset(&self) -> u8 {
        self.reader_size.unwrap_or(READER_DEFAULT)
    }

    /// Token-burn style in force.
    pub fn burn_style(&self) -> ui::BurnStyle {
        self.burn_style
            .and_then(ui::BurnStyle::from_index)
            .unwrap_or_default()
    }

    /// The after-prev/next choice in force: an index into `ui::AFTER_NAV` (0 stay shown).
    pub fn after_nav_preset(&self) -> u8 {
        self.after_nav.unwrap_or(0)
    }

    /// Dashboard density in force.
    pub fn density_preset(&self) -> u8 {
        self.density.unwrap_or(DENSITY_DEFAULT)
    }

    /// Feed refresh interval in force, seconds.
    pub fn refresh_secs(&self, cfg: &Config) -> u64 {
        self.refresh_min
            .map_or(cfg.refresh_secs, |m| u64::from(m) * 60)
    }

    /// Auto-away minutes in force (`0` = off): the override, else `config.json`.
    pub fn auto_away_min(&self, cfg: &Config) -> u8 {
        self.auto_away_min.unwrap_or(cfg.away.auto_minutes)
    }

    /// Suspend-while-away in force.
    pub fn suspend_enabled(&self, cfg: &Config) -> bool {
        self.suspend.unwrap_or(cfg.away.suspend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-only writers/readers of the legacy page memory (production never writes it).
    impl Prefs {
        /// Record where an item was left: the newest leave goes last, the same id replaces its
        /// older entry, and only the newest [`PAGE_MEMORY_MAX`] are kept.
        pub fn remember_page(&mut self, memo: PageMemo) {
            self.pages.retain(|m| m.id != memo.id);
            self.pages.push(memo);
            if self.pages.len() > PAGE_MEMORY_MAX {
                self.pages.drain(..self.pages.len() - PAGE_MEMORY_MAX);
            }
        }

        /// The remembered page of `id`, only when it was left under this orientation and preset.
        pub fn recall_page(&self, id: &str, orientation: Orientation, preset: u8) -> Option<usize> {
            self.pages
                .iter()
                .find(|m| m.id == id && m.orientation == orientation && m.preset == preset)
                .map(|m| m.page)
        }
    }

    #[test]
    fn state_round_trip_missing_and_malformed() {
        let d = std::env::temp_dir().join(format!("datapad-state-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("state.json");
        let (s, e) = State::load(&p);
        assert_eq!(s, State::default());
        assert!(e.is_some());
        let st = State {
            orientation: Orientation::Landscape,
            light: 2,
            away_next: 7,
            away_mode: Some(AwayMode::Mixed),
            ..State::default()
        };
        st.save(&p).unwrap();
        assert_eq!(State::load(&p), (st, None));
        let full = State {
            prefs: Prefs {
                reader_size: Some(2),
                density: Some(0),
                refresh_min: Some(15),
                suspend: Some(false),
                auto_away_min: Some(5),
                usb_mode: Some(UsbMode::Handback),
                burn_style: Some(2),
                after_nav: Some(1),
                ..Prefs::default()
            },
            ..State::default()
        };
        full.save(&p).unwrap();
        assert_eq!(State::load(&p), (full, None));
        for bad in [
            "{",
            r#"{"orientation":"sideways","light":0}"#,
            r#"{"orientation":"portrait","light":3}"#,
        ] {
            std::fs::write(&p, bad).unwrap();
            let (s, e) = State::load(&p);
            assert_eq!(s, State::default());
            assert!(e.is_some());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    fn memo(id: &str, page: usize, o: Orientation, preset: u8) -> PageMemo {
        PageMemo {
            id: id.into(),
            page,
            orientation: o,
            preset,
        }
    }

    #[test]
    fn page_memory_is_lru_bounded_and_round_trips() {
        let mut st = State::default();
        for i in 0..(PAGE_MEMORY_MAX + 5) {
            st.prefs
                .remember_page(memo(&format!("i{i}"), i, Orientation::Portrait, 1));
        }
        assert_eq!(st.prefs.pages.len(), PAGE_MEMORY_MAX);
        assert_eq!(st.prefs.pages[0].id, "i5", "the oldest leaves are evicted");
        // Leaving an id again moves it to the newest slot and replaces its page.
        st.prefs
            .remember_page(memo("i5", 99, Orientation::Landscape, 2));
        assert_eq!(st.prefs.pages.len(), PAGE_MEMORY_MAX);
        assert_eq!(st.prefs.pages.last().unwrap().page, 99);
        assert_eq!(st.prefs.pages[0].id, "i6");
        assert_eq!(
            st.prefs.recall_page("i5", Orientation::Landscape, 2),
            Some(99)
        );
        assert_eq!(st.prefs.recall_page("i5", Orientation::Portrait, 2), None);
        assert_eq!(st.prefs.recall_page("i5", Orientation::Landscape, 1), None);
        assert_eq!(st.prefs.recall_page("zzz", Orientation::Landscape, 2), None);
        assert_eq!(State::parse(&st.to_json()), Some(st));
    }

    #[test]
    fn old_state_without_a_page_map_loads_and_a_bad_map_drops_only_the_map() {
        let old =
            State::parse(r#"{"orientation":"landscape","light":1,"away_next":3,"reader_size":2}"#)
                .unwrap();
        assert_eq!(old.prefs.pages, Vec::new());
        assert_eq!(
            (old.light, old.away_next, old.prefs.reader_size),
            (1, 3, Some(2))
        );
        for bad in [r#""x""#, "5", r#"{"a":1}"#, r#"[1,"a",{"id":"q"}]"#] {
            let t = format!(
                r#"{{"orientation":"portrait","light":2,"away_next":9,"density":0,"pages":{bad}}}"#
            );
            let s = State::parse(&t).unwrap();
            assert_eq!(s.prefs.pages, Vec::new(), "{bad}");
            assert_eq!(
                (s.light, s.away_next, s.prefs.density),
                (2, 9, Some(0)),
                "{bad}"
            );
        }
        // A good entry beside a malformed one survives.
        let s = State::parse(
            r#"{"orientation":"portrait","light":0,"pages":[{"id":"a"},
            {"id":"b","page":2,"o":"landscape","preset":1}]}"#,
        )
        .unwrap();
        assert_eq!(s.prefs.pages, vec![memo("b", 2, Orientation::Landscape, 1)]);
    }

    #[test]
    fn state_overrides_old_file_and_garbage_fields() {
        // An old file without the new fields parses with every override unset.
        let old = State::parse(r#"{"orientation":"landscape","light":1,"away_next":3}"#).unwrap();
        assert_eq!(
            old,
            State {
                orientation: Orientation::Landscape,
                light: 1,
                away_next: 3,
                ..State::default()
            }
        );
        // Garbage in a new field drops only that field; the rest is kept.
        let s = State::parse(
            r#"{"orientation":"portrait","light":2,"away_next":9,"reader_size":7,
            "density":"wide","refresh_min":20,"suspend":"yes","usb_mode":5}"#,
        )
        .unwrap();
        assert_eq!((s.light, s.away_next), (2, 9));
        assert_eq!(
            (
                s.prefs.reader_size,
                s.prefs.density,
                s.prefs.refresh_min,
                s.prefs.suspend,
                s.prefs.usb_mode
            ),
            (None, None, None, None, None)
        );
        let ok = State::parse(
            r#"{"orientation":"portrait","light":0,"reader_size":0,"density":1,
            "refresh_min":60,"suspend":true,"usb_mode":"button"}"#,
        )
        .unwrap();
        assert_eq!(
            (
                ok.prefs.reader_size,
                ok.prefs.density,
                ok.prefs.refresh_min,
                ok.prefs.suspend
            ),
            (Some(0), Some(1), Some(60), Some(true))
        );
        assert_eq!(ok.prefs.usb_mode, Some(UsbMode::Button));
        // The burn style: a valid index loads, a wrong value drops only that field.
        let b =
            State::parse(r#"{"orientation":"portrait","light":0,"burn_style":1,"reader_size":2}"#)
                .unwrap();
        assert_eq!(
            (b.prefs.burn_style, b.prefs.reader_size),
            (Some(1), Some(2))
        );
        assert_eq!(b.prefs.burn_style(), ui::BurnStyle::Ring);
        for bad in ["3", "-1", "\"ring\"", "1.5", "null", "true"] {
            let t =
                format!(r#"{{"orientation":"portrait","light":0,"burn_style":{bad},"density":0}}"#);
            let s = State::parse(&t).unwrap();
            assert_eq!(
                (s.prefs.burn_style, s.prefs.density),
                (None, Some(0)),
                "{bad}"
            );
            assert_eq!(s.prefs.burn_style(), ui::BurnStyle::Arc);
        }
        // An old file (no burn_style, with a page map) loads unchanged.
        let old = State::parse(
            r#"{"orientation":"landscape","light":1,"pages":[{"id":"a","page":2,"o":"portrait","preset":1}]}"#,
        )
        .unwrap();
        assert_eq!((old.prefs.burn_style, old.prefs.pages.len()), (None, 1));
        // The after-prev/next choice: a valid index loads, an old file has none (stay shown),
        // a wrong value drops only that field.
        let n = State::parse(r#"{"orientation":"portrait","light":0,"after_nav":1,"density":0}"#)
            .unwrap();
        assert_eq!(
            (n.prefs.after_nav, n.prefs.after_nav_preset()),
            (Some(1), 1)
        );
        assert_eq!(
            (old.prefs.after_nav, old.prefs.after_nav_preset()),
            (None, 0)
        );
        for bad in ["2", "-1", "\"hide\"", "0.5", "null", "false"] {
            let t =
                format!(r#"{{"orientation":"portrait","light":0,"after_nav":{bad},"density":0}}"#);
            let s = State::parse(&t).unwrap();
            assert_eq!(
                (s.prefs.after_nav, s.prefs.density),
                (None, Some(0)),
                "{bad}"
            );
            assert_eq!(s.prefs.after_nav_preset(), 0);
        }
        assert!(n.to_json().contains(r#""after_nav":1"#));
        // Unset overrides are not written.
        let j = State::default().to_json();
        assert!(
            !j.contains("reader_size")
                && !j.contains("usb_mode")
                && !j.contains("burn_style")
                && !j.contains("after_nav"),
            "{j}"
        );
    }

    #[test]
    fn effective_values_override_else_config() {
        let cfg = Config {
            refresh_secs: 1800,
            ..Config::default()
        };
        assert!(cfg.away.suspend, "config default");
        let mut s = State::default();
        assert_eq!((s.prefs.reader_preset(), s.prefs.density_preset()), (1, 1));
        assert_eq!(s.prefs.refresh_secs(&cfg), 1800);
        assert!(s.prefs.suspend_enabled(&cfg));
        s.prefs.reader_size = Some(2);
        s.prefs.density = Some(0);
        s.prefs.refresh_min = Some(15);
        s.prefs.suspend = Some(false);
        assert_eq!((s.prefs.reader_preset(), s.prefs.density_preset()), (2, 0));
        assert_eq!(s.prefs.refresh_secs(&cfg), 900);
        assert!(!s.prefs.suspend_enabled(&cfg));
    }

    #[test]
    fn usb_resolution_override_config_garbage() {
        let cfg = |usb| Config {
            usb,
            ..Config::default()
        };
        let over = |s: &str| {
            State::parse(&format!(
                r#"{{"orientation":"portrait","light":0,"usb_mode":{s}}}"#
            ))
            .unwrap()
        };
        let b = cfg(UsbMode::Button);
        assert_eq!(State::default().prefs.usb_mode(&b), UsbMode::Button);
        assert_eq!(over("\"handback\"").prefs.usb_mode(&b), UsbMode::Handback);
        // Any spelling loads; the canonical lowercase name is what is saved.
        let st = over("\"Button\"");
        assert_eq!(st.prefs.usb_mode(&cfg(UsbMode::Handback)), UsbMode::Button);
        assert!(st.to_json().contains(r#""usb_mode":"button""#));
        // An unknown override drops at load (like an unknown away_mode): the config value applies.
        let st = over("\"garbage\"");
        assert_eq!(st.prefs.usb_mode, None);
        assert_eq!(
            st.prefs.usb_mode(&cfg(UsbMode::Handback)),
            UsbMode::Handback
        );
        assert!(!st.to_json().contains("usb_mode"));
    }

    #[test]
    fn state_old_file_without_away_next_loads() {
        let old = r#"{"orientation":"landscape","light":1}"#;
        let s = State::parse(old).unwrap();
        assert_eq!(
            (s.orientation, s.light, s.away_next),
            (Orientation::Landscape, 1, 0)
        );
        assert_eq!(s.away_mode, None);
        let new = State { away_next: 9, ..s };
        assert_eq!(State::parse(&new.to_json()), Some(new));
        // An unchanged old state round-trips textually (no away_mode key written).
        let text = "{\"orientation\":\"landscape\",\"light\":1,\"away_next\":4}\n";
        assert_eq!(State::parse(text).unwrap().to_json(), text);
    }

    #[test]
    fn away_mode_persists_and_overrides_config() {
        let mut cfg = Config::default();
        cfg.away.mode = AwayMode::Gallery;
        assert_eq!(State::default().effective_mode(&cfg), AwayMode::Gallery);
        for m in [
            AwayMode::None,
            AwayMode::Gallery,
            AwayMode::Quote,
            AwayMode::GalleryQuote,
            AwayMode::Mixed,
        ] {
            let st = State {
                away_mode: Some(m),
                ..State::default()
            };
            assert_eq!(State::parse(&st.to_json()), Some(st.clone()));
            assert_eq!(st.effective_mode(&cfg), m, "state overrides config");
            assert_eq!(AwayMode::from_index(m.index()), Some(m));
            assert_eq!(AwayMode::parse(m.name()), Some(m));
        }
        let bad = r#"{"orientation":"portrait","light":0,"away_mode":"slideshow"}"#;
        assert_eq!(State::parse(bad).unwrap().away_mode, None);
        assert_eq!(AwayMode::from_index(5), None);
        assert_eq!(
            Config::parse(r#"{"away":{"mode":"mixed"}}"#).0.away.mode,
            AwayMode::Mixed
        );
    }

    #[test]
    fn anchors_are_bounded_separately_and_round_trip() {
        let mut st = State::default();
        let book = |i: usize| BookAnchor {
            id: format!("b{i}"),
            rev: "r".into(),
            section: i as u32,
            block: 2,
            char: 3,
            percent: 50,
        };
        let note = |i: usize| NoteAnchor {
            id: format!("n{i}"),
            block: 1,
            char: 0,
            percent: 7,
        };
        st.prefs.remember_book(book(0));
        // Note churn never evicts a book.
        for i in 0..(NOTE_ANCHORS_MAX + 30) {
            st.prefs.remember_note(note(i));
        }
        assert_eq!(st.prefs.note_anchors.len(), NOTE_ANCHORS_MAX);
        assert_eq!(
            st.prefs.note_anchors.last().unwrap().id,
            format!("n{}", NOTE_ANCHORS_MAX + 29)
        );
        assert!(st.prefs.book_anchor("b0", "r").is_some());
        assert_eq!(st.prefs.book_anchor("b0", "other"), None, "rev must match");
        // The newest books are kept; one entry per id.
        for i in 1..(BOOK_ANCHORS_MAX + 10) {
            st.prefs.remember_book(book(i));
        }
        st.prefs.remember_book(book(5));
        assert_eq!(st.prefs.book_anchors.len(), BOOK_ANCHORS_MAX);
        assert_eq!(st.prefs.book_anchors.last().unwrap().id, "b5");
        assert!(
            st.prefs.book_anchor("b0", "r").is_none(),
            "oldest book aged out"
        );
        for i in 0..(BOOK_READS_MAX + 5) {
            st.prefs.remember_read(&format!("b{i}"), 100 + i as u64);
        }
        assert_eq!(st.prefs.book_reads.len(), BOOK_READS_MAX);
        assert_eq!(State::parse(&st.to_json()), Some(st));
    }

    #[test]
    fn malformed_anchor_entries_drop_only_themselves() {
        let st = State::parse(
            r#"{"orientation":"portrait","light":0,
            "books":[{"id":"a","rev":"r","s":1,"b":2,"c":3,"pct":40},{"id":1,"rev":"r","s":1,"b":2,"c":3,"pct":4},
                     {"id":"c","rev":"r","s":1,"b":2,"c":3,"pct":101},{"id":"d","rev":"r","s":1,"b":-2,"c":3,"pct":4},
                     {"id":"e","rev":"r","s":0,"b":0,"c":0,"pct":0}],
            "notes":[{"id":"n","b":1,"c":2,"pct":9},{"id":"bad"},"x"],
            "last_read":[{"id":"a","at":5},{"id":"b","at":"no"}],
            "pages":[{"id":"legacy","page":2,"o":"portrait","preset":1}]}"#,
        )
        .unwrap();
        let ids: Vec<_> = st
            .prefs
            .book_anchors
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "e"]);
        assert_eq!(st.prefs.note_anchors.len(), 1);
        assert_eq!(st.prefs.book_reads.len(), 1);
        assert_eq!(st.prefs.pages.len(), 1, "legacy memos load beside anchors");
        // Not a list at all: dropped without failing the file.
        let st =
            State::parse(r#"{"orientation":"portrait","light":0,"books":5,"notes":{}}"#).unwrap();
        assert!(st.prefs.book_anchors.is_empty() && st.prefs.note_anchors.is_empty());
        // Legacy memos are written back unchanged beside the anchors.
        let st = State {
            prefs: Prefs {
                pages: vec![PageMemo {
                    id: "i".into(),
                    page: 4,
                    orientation: Orientation::Landscape,
                    preset: 2,
                }],
                ..Prefs::default()
            },
            ..State::default()
        };
        assert_eq!(State::parse(&st.to_json()), Some(st));
    }

    fn pinned_full_state() -> State {
        let memo = |id: &str, page, orientation, preset| PageMemo {
            id: id.into(),
            page,
            orientation,
            preset,
        };
        let book = |id: &str, rev: &str, section, percent| BookAnchor {
            id: id.into(),
            rev: rev.into(),
            section,
            block: 12,
            char: 345,
            percent,
        };
        let note = |id: &str, block, percent| NoteAnchor {
            id: id.into(),
            block,
            char: 7,
            percent,
        };
        State {
            orientation: Orientation::Landscape,
            light: 2,
            away_next: 41,
            away_mode: Some(AwayMode::GalleryQuote),
            prefs: Prefs {
                reader_size: Some(2),
                density: Some(0),
                refresh_min: Some(15),
                suspend: Some(false),
                auto_away_min: None,
                usb_mode: Some(UsbMode::Handback),
                burn_style: Some(1),
                after_nav: None,
                pages: vec![
                    memo("p \"one\"", 3, Orientation::Portrait, 1),
                    memo("p2", 0, Orientation::Landscape, 2),
                ],
                book_anchors: vec![book("b1", "r1", 4, 0), book("b2", "r9", 0, 100)],
                note_anchors: vec![note("n1", 0, 0), note("n/2", 9, 63)],
                book_reads: vec![
                    BookRead {
                        id: "b2".into(),
                        at: 1_763_400_000,
                    },
                    BookRead {
                        id: "b1".into(),
                        at: 1_763_499_999,
                    },
                ],
            },
        }
    }

    #[test]
    fn state_bytes_pinned_full() {
        let want = concat!(
            r#"{"orientation":"landscape","light":2,"away_next":41,"away_mode":"gallery+quote","#,
            r#""reader_size":2,"density":0,"refresh_min":15,"suspend":false,"usb_mode":"handback","#,
            r#""burn_style":1,"pages":[{"id":"p \"one\"","o":"portrait","page":3,"preset":1},"#,
            r#"{"id":"p2","o":"landscape","page":0,"preset":2}],"#,
            r#""books":[{"b":12,"c":345,"id":"b1","pct":0,"rev":"r1","s":4},"#,
            r#"{"b":12,"c":345,"id":"b2","pct":100,"rev":"r9","s":0}],"#,
            r#""notes":[{"b":0,"c":7,"id":"n1","pct":0},{"b":9,"c":7,"id":"n/2","pct":63}],"#,
            r#""last_read":[{"at":1763400000,"id":"b2"},{"at":1763499999,"id":"b1"}]}"#,
            "\n"
        );
        let st = pinned_full_state();
        assert_eq!(st.to_json(), want);
        assert_eq!(State::parse(want), Some(st));
    }

    #[test]
    fn auto_away_pref_round_trips_and_resolves() {
        let cfg = Config::default();
        let mut p = Prefs::default();
        assert_eq!(p.auto_away_min(&cfg), 10, "config default");
        p.auto_away_min = Some(0);
        assert_eq!(p.auto_away_min(&cfg), 0, "override beats config; 0 is off");
        let st = State {
            prefs: Prefs {
                auto_away_min: Some(15),
                ..Prefs::default()
            },
            ..State::default()
        };
        let json = st.to_json();
        assert!(json.contains(r#""auto_away_min":15"#));
        assert_eq!(State::parse(&json), Some(st));
        // An old file without the key loads as None; garbage drops only the field.
        let old = State::parse(r#"{"orientation":"portrait","light":0}"#).unwrap();
        assert_eq!(old.prefs.auto_away_min, None);
        for bad in ["\"x\"", "-1", "300", "2.5", "true"] {
            let t = format!(r#"{{"orientation":"portrait","light":1,"auto_away_min":{bad}}}"#);
            let s = State::parse(&t).unwrap();
            assert_eq!((s.light, s.prefs.auto_away_min), (1, None), "{bad}");
        }
    }

    #[test]
    fn state_bytes_pinned_default() {
        let want = "{\"orientation\":\"portrait\",\"light\":0,\"away_next\":0}\n";
        assert_eq!(State::default().to_json(), want);
    }
}
