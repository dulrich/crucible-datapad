//! `/mnt/us/datapad/state.json`: session state and Settings overrides persisted across runs.
//! Loading is lenient per field ([`StateFile`] keeps raw values); saving is the derived
//! [`Serialize`] of [`State`] itself, whose field order is the file's key order.

use std::path::Path;

use screen::Orientation;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize, Serializer};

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
    /// The quote rotation's cursor and the Mixed estimator (each omitted while unset).
    #[serde(flatten)]
    pub rotation: Rotation,
    /// Settings overrides and reading positions (written after the session fields above).
    #[serde(flatten)]
    pub prefs: Prefs,
}

/// A position in the away quote order (`crate::away`): the FNV-1a 64 hash `h` of the trimmed quote
/// text and the text `t` itself, which orders distinct quotes with equal hashes. The cursor is the
/// last quote shown; the next entry takes the first quote after it, wrapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteCursor {
    pub h: u64,
    pub t: String,
}

/// Decayed counts of Mixed entries: `n` all of them, `q` those shown as a quote alone. Halved when
/// `n` passes [`MixedShare::WINDOW`], so the share follows the last ~100 entries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MixedShare {
    pub n: u16,
    pub q: u16,
}

impl MixedShare {
    pub const WINDOW: u16 = 100;

    /// One more Mixed entry, `quote_only` or not.
    pub fn record(self, quote_only: bool) -> MixedShare {
        let (mut n, mut q) = (self.n + 1, self.q + u16::from(quote_only));
        if n > Self::WINDOW {
            n -= n / 2;
            q -= q / 2;
        }
        MixedShare { n, q }
    }

    /// The realized quote-only share is below 20 % of the counted entries.
    pub fn deficit(self) -> bool {
        u32::from(self.q) * 5 < u32::from(self.n)
    }
}

/// The away rotation state persisted in `state.json` next to `away_next`. An unset cursor starts
/// the quote order; both fields are omitted while unset, so a file without them round-trips.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rotation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_cursor: Option<QuoteCursor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixed_share: Option<MixedShare>,
}

impl Rotation {
    pub fn share(&self) -> MixedShare {
        self.mixed_share.unwrap_or_default()
    }
}

/// The part of `state.json` the session keeps as one value: the Settings overrides (each
/// `None` = the config / built-in default applies), the reading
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
    /// Away quote size, an index into `ui::QUOTE_SIZES` (default 0, A); read at each away frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_size: Option<u8>,
    /// The enabled away quote-set ids (key `quote_sets`); `None` means `["321-quotes"]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_sets: Option<Vec<String>>,
    /// The Settings light-level override `[moon, contrast, sun]`; beats `config.json`
    /// `light_levels`. Strictly increasing and each at most `FL_MAX`, else dropped at load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light_levels: Option<[u8; 3]>,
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

pub const READER_DEFAULT: u8 = 1;
pub const DENSITY_DEFAULT: u8 = 1;

impl Default for State {
    fn default() -> Self {
        State {
            orientation: Orientation::Portrait,
            light: 0,
            away_next: 0,
            away_mode: None,
            rotation: Rotation::default(),
            prefs: Prefs::default(),
        }
    }
}

fn ser_orientation<S: Serializer>(o: &Orientation, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(o.name())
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
    #[serde(default)]
    quote_cursor: serde_json::Value,
    #[serde(default)]
    mixed_share: serde_json::Value,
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
    #[serde(default)]
    quote_size: serde_json::Value,
    #[serde(default)]
    quote_sets: serde_json::Value,
    #[serde(default)]
    light_levels: serde_json::Value,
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

/// Most enabled quote sets kept, and the longest id.
pub const QUOTE_SETS_MAX: usize = 8;
const QUOTE_SET_ID_MAX: usize = 64;

/// The persisted quote-set ids: strings only, non-empty, at most 64 bytes, first of a duplicate,
/// at most 8; `None` when nothing valid remains.
fn quote_sets_override(v: &serde_json::Value) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for id in v.as_array()?.iter().filter_map(|e| e.as_str()) {
        if !id.is_empty()
            && id.len() <= QUOTE_SET_ID_MAX
            && !out.iter().any(|o| o == id)
            && out.len() < QUOTE_SETS_MAX
        {
            out.push(id.to_string());
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A valid persisted light triple: three numbers, strictly increasing, each at most `FL_MAX`.
fn light_levels_override(v: &serde_json::Value) -> Option<[u8; 3]> {
    let a = v.as_array()?;
    let l: [u8; 3] = a
        .iter()
        .map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect::<Option<Vec<u8>>>()?
        .try_into()
        .ok()?;
    (crate::light::ordered(l) && l.iter().all(|&x| x <= crate::sysops::FL_MAX)).then_some(l)
}

impl State {
    pub fn parse(text: &str) -> Option<State> {
        let f: StateFile = serde_json::from_str(text).ok()?;
        let orientation = Orientation::parse(&f.orientation)?;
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
            quote_size: small_index(&f.quote_size, ui::QUOTE_SIZES.len()),
            quote_sets: quote_sets_override(&f.quote_sets),
            light_levels: light_levels_override(&f.light_levels),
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
            // A malformed cursor or share drops only itself (the order starts over).
            rotation: Rotation {
                quote_cursor: QuoteCursor::deserialize(&f.quote_cursor).ok(),
                mixed_share: MixedShare::deserialize(&f.mixed_share)
                    .ok()
                    .filter(|m| m.q <= m.n),
            },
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
    /// The light levels at launch: the override, else the configured ones.
    pub fn light_levels_or(&self, cfg: &Config) -> [u8; 3] {
        self.light_levels.unwrap_or(cfg.light_levels)
    }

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

    /// The enabled quote-set ids in force (default `["321-quotes"]`).
    pub fn quote_sets(&self) -> Vec<String> {
        self.quote_sets
            .clone()
            .unwrap_or_else(|| vec![feeds::models::SET_321_QUOTES.to_string()])
    }

    /// The after-prev/next choice in force (default stay shown).
    pub fn after_nav(&self) -> ui::AfterNav {
        self.after_nav
            .and_then(ui::AfterNav::from_index)
            .unwrap_or_default()
    }

    /// The away quote size in force (default A).
    pub fn quote_size(&self) -> ui::QuoteSize {
        self.quote_size
            .and_then(ui::QuoteSize::from_index)
            .unwrap_or_default()
    }

    /// The after-prev/next choice in force: an index into `ui::AFTER_NAV` (0 stay shown).
    pub fn after_nav_preset(&self) -> u8 {
        self.after_nav().index()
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

    #[test]
    fn legacy_pages_key_loads_and_the_next_save_drops_it() {
        let st = State::parse(
            r#"{"orientation":"portrait","light":2,"pages":[{"id":"a","page":2,"o":"portrait","preset":1}]}"#,
        )
        .unwrap();
        assert_eq!(st.light, 2);
        assert!(!st.to_json().contains("pages"));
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
        // An old file (no burn_style) loads unchanged.
        let old = State::parse(r#"{"orientation":"landscape","light":1}"#).unwrap();
        assert_eq!(old.prefs.burn_style, None);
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
        // The quote size: a valid index loads and round-trips, an old file has none (size A), a
        // wrong value drops only that field.
        let z = State::parse(r#"{"orientation":"portrait","light":0,"quote_size":2,"density":0}"#)
            .unwrap();
        assert_eq!(z.prefs.quote_size, Some(2));
        assert_eq!(z.prefs.quote_size(), ui::QuoteSize::C);
        assert!(z.to_json().contains(r#""quote_size":2"#));
        assert_eq!(
            State::parse(&z.to_json()).unwrap().prefs.quote_size,
            Some(2)
        );
        assert_eq!(
            (old.prefs.quote_size, old.prefs.quote_size()),
            (None, ui::QuoteSize::A)
        );
        for bad in ["3", "-1", "\"b\"", "0.5", "null", "false"] {
            let t =
                format!(r#"{{"orientation":"portrait","light":0,"quote_size":{bad},"density":0}}"#);
            let s = State::parse(&t).unwrap();
            assert_eq!(
                (s.prefs.quote_size, s.prefs.density),
                (None, Some(0)),
                "{bad}"
            );
            assert_eq!(s.prefs.quote_size(), ui::QuoteSize::A);
        }
        // Unset overrides are not written.
        let j = State::default().to_json();
        assert!(
            !j.contains("reader_size")
                && !j.contains("usb_mode")
                && !j.contains("burn_style")
                && !j.contains("after_nav")
                && !j.contains("quote_size"),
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
            "last_read":[{"id":"a","at":5},{"id":"b","at":"no"}]}"#,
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
        // Not a list at all: dropped without failing the file.
        let st =
            State::parse(r#"{"orientation":"portrait","light":0,"books":5,"notes":{}}"#).unwrap();
        assert!(st.prefs.book_anchors.is_empty() && st.prefs.note_anchors.is_empty());
    }

    fn pinned_full_state() -> State {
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
            rotation: Rotation::default(),
            prefs: Prefs {
                reader_size: Some(2),
                density: Some(0),
                refresh_min: Some(15),
                suspend: Some(false),
                auto_away_min: None,
                usb_mode: Some(UsbMode::Handback),
                burn_style: Some(1),
                after_nav: None,
                quote_size: None,
                quote_sets: None,
                light_levels: None,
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
    fn light_levels_override_round_trips_and_invalid_is_dropped() {
        let mut st = pinned_full_state();
        st.prefs.light_levels = Some([3, 4, 8]);
        let j = st.to_json();
        assert!(
            j.contains(r#""burn_style":1,"light_levels":[3,4,8],"books""#),
            "{j}"
        );
        assert_eq!(State::parse(&j), Some(st));
        let base = |l: &str| {
            State::parse(&format!(
                r#"{{"orientation":"portrait","light":0,"light_levels":{l}}}"#
            ))
            .unwrap()
            .prefs
            .light_levels
        };
        assert_eq!(base("[0,1,25]"), Some([0, 1, 25]));
        for bad in [
            "[4,4,8]",
            "[8,4,0]",
            "[0,4,26]",
            "[0,4]",
            "[0,4,8,9]",
            "[0,4,-1]",
            "[0,4,300]",
            "\"x\"",
            "5",
            "null",
        ] {
            assert_eq!(base(bad), None, "{bad}");
        }
        let none = State::parse(r#"{"orientation":"portrait","light":0}"#).unwrap();
        assert_eq!(none.prefs.light_levels, None);
        assert!(!none.to_json().contains("light_levels"));
    }

    #[test]
    fn light_override_beats_config() {
        let cfg = Config::default();
        let mut p = Prefs::default();
        assert_eq!(p.light_levels_or(&cfg), cfg.light_levels);
        p.light_levels = Some([1, 2, 3]);
        assert_eq!(p.light_levels_or(&cfg), [1, 2, 3]);
    }

    #[test]
    fn quote_sets_round_trip_and_sanitize() {
        let st = |v: &str| {
            State::parse(&format!(
                r#"{{"orientation":"portrait","light":0,"quote_sets":{v}}}"#
            ))
            .unwrap()
            .prefs
        };
        let p = st(r#"["321-ideas","wisdom"]"#);
        assert_eq!(
            p.quote_sets,
            Some(vec!["321-ideas".into(), "wisdom".into()])
        );
        assert_eq!(p.quote_sets(), vec!["321-ideas", "wisdom"]);
        let j = State {
            prefs: p,
            ..State::default()
        }
        .to_json();
        assert!(j.contains(r#""quote_sets":["321-ideas","wisdom"]"#), "{j}");
        assert_eq!(
            State::parse(&j).unwrap().prefs.quote_sets,
            Some(vec!["321-ideas".into(), "wisdom".into()])
        );
        // invalid entries drop; first of a duplicate stays
        let long = "x".repeat(65);
        let p = st(&format!(r#"["a",1,"",null,"a","{long}","b",["c"]]"#));
        assert_eq!(p.quote_sets, Some(vec!["a".into(), "b".into()]));
        let ok64 = "y".repeat(64);
        assert_eq!(st(&format!(r#"["{ok64}"]"#)).quote_sets, Some(vec![ok64]));
        // at most 8 kept
        let many: Vec<String> = (0..12).map(|i| format!("\"s{i}\"")).collect();
        let p = st(&format!("[{}]", many.join(",")));
        assert_eq!(p.quote_sets.as_ref().map(Vec::len), Some(8));
        assert_eq!(p.quote_sets.unwrap()[7], "s7");
        // absent, empty, all-invalid or a wrong type: the default
        for v in ["[]", r#"[1,""]"#, "\"321-ideas\"", "null", "3"] {
            let p = st(v);
            assert_eq!(p.quote_sets, None, "{v}");
            assert_eq!(p.quote_sets(), vec!["321-quotes"], "{v}");
        }
        // a 0.18 file (no key) round-trips byte-identically: nothing is written for `None`
        let old = State::default().to_json();
        assert!(!old.contains("quote_sets"), "{old}");
        assert_eq!(State::parse(&old).unwrap().to_json(), old);
        assert_eq!(State::default().prefs.quote_sets(), vec!["321-quotes"]);
    }

    #[test]
    fn state_bytes_pinned_full() {
        let want = concat!(
            r#"{"orientation":"landscape","light":2,"away_next":41,"away_mode":"gallery+quote","#,
            r#""reader_size":2,"density":0,"refresh_min":15,"suspend":false,"usb_mode":"handback","#,
            r#""burn_style":1,"#,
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

    #[test]
    fn rotation_round_trips_and_a_016_file_is_unchanged() {
        let old =
            "{\"orientation\":\"portrait\",\"light\":1,\"away_next\":4,\"away_mode\":\"mixed\"}\n";
        let s = State::parse(old).unwrap();
        assert_eq!(s.rotation, Rotation::default());
        assert_eq!(s.to_json(), old, "no cursor keys written while unset");
        let mut st = s;
        st.rotation = Rotation {
            quote_cursor: Some(QuoteCursor {
                h: u64::MAX,
                t: "a \"quote\"".into(),
            }),
            mixed_share: Some(MixedShare { n: 40, q: 9 }),
        };
        let j = st.to_json();
        assert!(
            j.contains(r#""quote_cursor":{"h":18446744073709551615,"t":"a \"quote\""},"mixed_share":{"n":40,"q":9}"#),
            "{j}"
        );
        assert_eq!(State::parse(&j), Some(st.clone()));
        // Malformed values drop only themselves.
        let bad = r#"{"orientation":"portrait","light":2,"quote_cursor":{"h":"x"},"mixed_share":{"n":1,"q":5}}"#;
        let s = State::parse(bad).unwrap();
        assert_eq!((s.light, s.rotation), (2, Rotation::default()));
    }
}
