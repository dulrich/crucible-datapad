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
    /// `ui::AFTER_NAV` (default 0, stay shown); the reader consults it on a prev / next tap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_nav: Option<u8>,
    /// Away quote size, an index into `ui::QuoteSize::ALL` (default 0, A); read at each away frame.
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
            quote_size: small_index(&f.quote_size, ui::QuoteSize::ALL.len()),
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

    /// The reader text preset in force, typed.
    pub fn reader_size(&self) -> ui::ReaderSize {
        ui::ReaderSize::from_index(self.reader_preset()).unwrap_or(ui::ReaderSize::Medium)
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

    /// Dashboard density in force.
    pub fn density_preset(&self) -> u8 {
        self.density.unwrap_or(DENSITY_DEFAULT)
    }

    /// The dashboard density in force, typed.
    pub fn density(&self) -> ui::Density {
        ui::Density::from_index(self.density_preset()).unwrap_or(ui::Density::Comfortable)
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
mod tests;
