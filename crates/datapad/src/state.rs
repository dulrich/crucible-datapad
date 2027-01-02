//! `/mnt/us/datapad/state.json`: session state and Settings overrides persisted across runs.
//! [`State`], [`Rotation`] and [`Prefs`] are the one declaration of its keys: loading is lenient per override (a wrong type or range drops that field, never the file) and the field order is the written key order.

use std::path::Path;

use screen::Orientation;
use serde::de::value::{SeqAccessDeserializer, SeqDeserializer};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::config::{AwayMode, Config, UsbMode};

pub const STATE_PATH: &str = "/mnt/us/datapad/state.json";

/// Session state persisted across runs in `state.json`: `{"orientation":"portrait"|"landscape",
/// "light":0..=2}`. Missing or malformed → portrait, light 0 (Moon, the dark-room pick).
/// Field order is the written key order; an unset override or an empty list is not written.
/// Load with [`State::parse`], which also reads the two flattened parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(
        serialize_with = "ser_orientation",
        deserialize_with = "de_orientation"
    )]
    pub orientation: Orientation,
    pub light: u8,
    /// Away rotation index: advances on every away entry that shows gallery/quote content.
    #[serde(default)]
    pub away_next: u32,
    /// The mode picked on the dashboard control; overrides `config.json` `away.mode` when set.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_away_mode",
        deserialize_with = "de_away_mode"
    )]
    pub away_mode: Option<AwayMode>,
    /// The quote rotation's cursor and the Mixed estimator (each omitted while unset).
    #[serde(flatten, skip_deserializing)]
    pub rotation: Rotation,
    /// Settings overrides and reading positions (written after the session fields above).
    #[serde(flatten, skip_deserializing)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rotation {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub quote_cursor: Option<QuoteCursor>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_mixed_share"
    )]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Reader text preset, an index into `ui::READER_SIZES` (default 1).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_index::<_, { ui::READER_SIZES.len() }>"
    )]
    pub reader_size: Option<u8>,
    /// Dashboard density, an index into `ui::DENSITIES` (default 1).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_index::<_, { ui::DENSITIES.len() }>"
    )]
    pub density: Option<u8>,
    /// Feed refresh interval in minutes, one of `ui::REFRESH_CHOICES_MIN`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_refresh_min"
    )]
    pub refresh_min: Option<u32>,
    /// Suspend while away.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub suspend: Option<bool>,
    /// The `usb.mode` override; read once per launch (state wins, else `config.json`). An
    /// unknown name is dropped at load.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "ser_usb_mode",
        deserialize_with = "de_usb_mode"
    )]
    pub usb_mode: Option<UsbMode>,
    /// Auto-away minutes on battery (`0` = off); beats `config.json` `away.auto_minutes`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub auto_away_min: Option<u8>,
    /// Token-burn style, an index into `ui::BurnStyle::ALL` (default 0, Arc).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_index::<_, { ui::BurnStyle::ALL.len() }>"
    )]
    pub burn_style: Option<u8>,
    /// What a prev / next item or section tap does to the reader controls, an index into
    /// `ui::AFTER_NAV` (default 0, stay shown); the reader consults it on a prev / next tap.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_index::<_, { ui::AFTER_NAV.len() }>"
    )]
    pub after_nav: Option<u8>,
    /// Away quote size, an index into `ui::QuoteSize::ALL` (default 0, A); read at each away frame.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_index::<_, { ui::QuoteSize::ALL.len() }>"
    )]
    pub quote_size: Option<u8>,
    /// The enabled away quote-set ids (key `quote_sets`); `None` means `["321-quotes"]`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_quote_sets"
    )]
    pub quote_sets: Option<Vec<String>>,
    /// The Settings light-level override `[moon, contrast, sun]`; beats `config.json`
    /// `light_levels`. Strictly increasing and each at most `FL_MAX`, else dropped at load.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_light_levels"
    )]
    pub light_levels: Option<[u8; 3]>,
    /// Reading positions of books, oldest leave first (key `books`), one per book id.
    #[serde(
        rename = "books",
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_keyed"
    )]
    pub book_anchors: Vec<BookAnchor>,
    /// Reading positions of notes (reading items), oldest leave first (key `notes`), one per id.
    #[serde(
        rename = "notes",
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_keyed"
    )]
    pub note_anchors: Vec<NoteAnchor>,
    /// When a book was last opened in datapad (key `last_read`), oldest first, one per book id.
    #[serde(
        rename = "last_read",
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_keyed"
    )]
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

fn de_orientation<'de, D: Deserializer<'de>>(d: D) -> Result<Orientation, D::Error> {
    Orientation::parse(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("orientation"))
}

/// An unknown name is ignored (the config default applies), never a parse failure.
fn de_away_mode<'de, D: Deserializer<'de>>(d: D) -> Result<Option<AwayMode>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.and_then(|m| AwayMode::parse(&m)))
}

/// An override read through a raw value: one of a wrong type, or not `ok`, is unset.
fn keep_if<'de, D, T>(d: D, ok: impl FnOnce(&T) -> bool) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(T::deserialize(Value::deserialize(d)?).ok().filter(ok))
}

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Option<T>, D::Error> {
    keep_if(d, |_| true)
}

/// A valid index below `LEN`.
fn de_index<'de, D, const LEN: usize>(d: D) -> Result<Option<u8>, D::Error>
where
    D: Deserializer<'de>,
{
    keep_if(d, |i| usize::from(*i) < LEN)
}

fn de_refresh_min<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    keep_if(d, |m| ui::REFRESH_CHOICES_MIN.contains(m))
}

fn de_mixed_share<'de, D: Deserializer<'de>>(d: D) -> Result<Option<MixedShare>, D::Error> {
    keep_if(d, |m: &MixedShare| m.q <= m.n)
}

/// An unknown name drops (the config value applies), like an unknown `away_mode`.
fn de_usb_mode<'de, D: Deserializer<'de>>(d: D) -> Result<Option<UsbMode>, D::Error> {
    Ok(lenient::<_, String>(d)?.and_then(|m| UsbMode::parse(&m)))
}

/// A valid light triple: three numbers, strictly increasing, each at most `FL_MAX`.
fn de_light_levels<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[u8; 3]>, D::Error> {
    keep_if(d, |l: &[u8; 3]| {
        crate::light::ordered(*l) && l.iter().all(|&x| x <= crate::sysops::FL_MAX)
    })
}

/// An entry of a bounded keyed list (one entry per id).
trait Keyed {
    /// The most entries kept.
    const MAX: usize;
    fn id(&self) -> &str;
    fn valid(&self) -> bool {
        true
    }
}

impl Keyed for BookAnchor {
    const MAX: usize = BOOK_ANCHORS_MAX;
    fn id(&self) -> &str {
        &self.id
    }
    fn valid(&self) -> bool {
        self.percent <= 100
    }
}

impl Keyed for NoteAnchor {
    const MAX: usize = NOTE_ANCHORS_MAX;
    fn id(&self) -> &str {
        &self.id
    }
    fn valid(&self) -> bool {
        self.percent <= 100
    }
}

impl Keyed for BookRead {
    const MAX: usize = BOOK_READS_MAX;
    fn id(&self) -> &str {
        &self.id
    }
}

/// Record `e` in `list`: newest last, the same id replaces its older entry, the newest [`Keyed::MAX`] kept.
fn push_bounded<T: Keyed>(list: &mut Vec<T>, e: T) {
    list.retain(|x| x.id() != e.id());
    list.push(e);
    if list.len() > T::MAX {
        list.drain(..list.len() - T::MAX);
    }
}

/// A keyed list: entries in file order through [`push_bounded`] (oldest first, later duplicates of an id replacing earlier ones); a malformed or invalid entry drops only itself.
fn de_keyed<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Keyed + DeserializeOwned,
{
    let mut out = Vec::new();
    for v in lenient::<_, Vec<Value>>(d)?.unwrap_or_default() {
        if let Some(e) = T::deserialize(v).ok().filter(Keyed::valid) {
            push_bounded(&mut out, e);
        }
    }
    Ok(out)
}

/// Most enabled quote sets kept, and the longest id.
pub const QUOTE_SETS_MAX: usize = 8;
const QUOTE_SET_ID_MAX: usize = 64;

/// The persisted quote-set ids: strings only, non-empty, at most 64 bytes, first of a duplicate,
/// at most 8; `None` when nothing valid remains.
fn de_quote_sets<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    let mut out: Vec<String> = Vec::new();
    let raw = lenient::<_, Vec<Value>>(d)?.unwrap_or_default();
    for id in raw.iter().filter_map(Value::as_str) {
        if !id.is_empty()
            && id.len() <= QUOTE_SET_ID_MAX
            && !out.iter().any(|o| o == id)
            && out.len() < QUOTE_SETS_MAX
        {
            out.push(id.to_string());
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

impl State {
    /// Each part reads its own keys of the one text; `None` = malformed.
    pub fn parse(text: &str) -> Option<State> {
        let s = if let Ok(a) = serde_json::from_str::<Vec<Value>>(text) {
            State::from_array(a).ok()?
        } else {
            State {
                rotation: serde_json::from_str(text).ok()?,
                prefs: serde_json::from_str(text).ok()?,
                ..serde_json::from_str(text).ok()?
            }
        };
        (s.light <= 2).then_some(s)
    }

    /// The values alone, in key order: never written, but a file of that shape has always loaded.
    fn from_array(items: Vec<Value>) -> Result<State, serde_json::Error> {
        let mut seq = SeqDeserializer::new(items.into_iter());
        let mut s = State::deserialize(SeqAccessDeserializer::new(&mut seq))?;
        s.rotation = Rotation::deserialize(SeqAccessDeserializer::new(&mut seq))?;
        s.prefs = Prefs::deserialize(SeqAccessDeserializer::new(&mut seq))?;
        seq.end()?;
        Ok(s)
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
        push_bounded(&mut self.book_anchors, a);
    }

    /// The anchor of book `id`, only for the rev it was taken in.
    pub fn book_anchor(&self, id: &str, rev: &str) -> Option<&BookAnchor> {
        self.book_anchors
            .iter()
            .find(|a| a.id == id && a.rev == rev)
    }

    /// Record where a note was left (newest last, one per id, the newest [`NOTE_ANCHORS_MAX`]).
    pub fn remember_note(&mut self, a: NoteAnchor) {
        push_bounded(&mut self.note_anchors, a);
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
        push_bounded(&mut self.book_reads, r);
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
