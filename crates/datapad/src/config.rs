//! `/mnt/us/datapad/config.json`: every field optional, unknown fields ignored, malformed → defaults.
//! The file loads once into typed values ([`Config`]); the string forms live only in [`RawConfig`].

use std::path::Path;

use screen::{Orientation, Waveform};
use serde::Deserialize;
use ui::UnsupportedGlyphs;

pub const DEFAULT_PATH: &str = "/mnt/us/datapad/config.json";

/// What the away (power-key) screen shows: today's plain "Away" frame, a gallery image, a quote, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AwayMode {
    #[default]
    None,
    Gallery,
    Quote,
    GalleryQuote,
    /// Each entry resolves (reproducibly, from the rotation index) to `GalleryQuote` 50 %,
    /// `Gallery` 30 % or `Quote` 20 % of the time: see [`AwayMode::resolve`].
    Mixed,
}

impl AwayMode {
    pub fn parse(s: &str) -> Option<AwayMode> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "none" => AwayMode::None,
            "gallery" => AwayMode::Gallery,
            "quote" => AwayMode::Quote,
            "gallery+quote" => AwayMode::GalleryQuote,
            "mixed" => AwayMode::Mixed,
            _ => return None,
        })
    }

    pub fn wants_image(self) -> bool {
        matches!(
            self,
            AwayMode::Gallery | AwayMode::GalleryQuote | AwayMode::Mixed
        )
    }

    pub fn wants_quote(self) -> bool {
        matches!(
            self,
            AwayMode::Quote | AwayMode::GalleryQuote | AwayMode::Mixed
        )
    }

    /// The content mode for entry `next`: the four plain modes resolve to themselves; `Mixed` is a
    /// reproducible weighted pseudorandom pick (hash of `next`, bucket `h % 10`): 0-4 gallery+quote,
    /// 5-7 gallery, 8-9 quote. Not a fixed cycle, and the same `next` always gives the same pick.
    pub fn resolve(self, next: u32) -> AwayMode {
        if self != AwayMode::Mixed {
            return self;
        }
        match mix32(next) % 10 {
            0..=4 => AwayMode::GalleryQuote,
            5..=7 => AwayMode::Gallery,
            _ => AwayMode::Quote,
        }
    }

    /// The dashboard control's segment order: none, gallery, quote, gallery+quote, mixed.
    pub fn index(self) -> u8 {
        match self {
            AwayMode::None => 0,
            AwayMode::Gallery => 1,
            AwayMode::Quote => 2,
            AwayMode::GalleryQuote => 3,
            AwayMode::Mixed => 4,
        }
    }

    pub fn from_index(i: u8) -> Option<AwayMode> {
        Some(match i {
            0 => AwayMode::None,
            1 => AwayMode::Gallery,
            2 => AwayMode::Quote,
            3 => AwayMode::GalleryQuote,
            4 => AwayMode::Mixed,
            _ => return None,
        })
    }

    /// The persisted (`state.json`) name; the inverse of [`AwayMode::parse`].
    pub fn name(self) -> &'static str {
        match self {
            AwayMode::None => "none",
            AwayMode::Gallery => "gallery",
            AwayMode::Quote => "quote",
            AwayMode::GalleryQuote => "gallery+quote",
            AwayMode::Mixed => "mixed",
        }
    }
}

/// murmur3 32-bit finaliser: a bijective avalanche mix, so consecutive indices spread evenly.
fn mix32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

/// The `away` block: `{ "mode": "none", "suspend": true }` (defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Away {
    pub mode: AwayMode,
    /// Suspend to RAM while away and quiescent (radio off, net idle).
    pub suspend: bool,
}

impl Default for Away {
    fn default() -> Self {
        Away {
            mode: AwayMode::None,
            suspend: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RawAway {
    mode: String,
    suspend: serde_json::Value,
}

impl Default for RawAway {
    fn default() -> Self {
        RawAway {
            mode: "none".into(),
            suspend: serde_json::Value::Bool(true),
        }
    }
}

/// How a USB host connection is handled (`usb.mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbMode {
    /// volumd frozen for the session; an online host shows the dashboard USB button (default).
    Button,
    /// volumd live; an online host hands storage back at once (0.5.x).
    Handback,
}

impl UsbMode {
    pub fn parse(s: &str) -> Option<UsbMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "button" => Some(UsbMode::Button),
            "handback" => Some(UsbMode::Handback),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct RawUsb {
    mode: String,
}

impl Default for RawUsb {
    fn default() -> Self {
        RawUsb {
            mode: "button".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reading {
    /// Exporter base URL (no default); `<url>/reading/index.json` and `<url>/reading/<id>.json`.
    pub url: Option<String>,
    pub token: Option<String>,
}

/// The loaded, resolved configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub weather_url: String,
    pub rate_limits_url: String,
    /// `?from=<today>&to=<today>` is appended.
    pub daily_url: String,
    /// The full `/api/forecast` document (sun and moon section); default beside `weather_url`.
    pub astro_url: String,
    pub reading: Reading,
    /// Feed refresh cadence, seconds (>= 60).
    pub refresh_secs: u64,
    /// GC16 full refresh after this many minute partials (>= 1).
    pub full_refresh_every: u32,
    /// POSIX TZ string applied as `TZ` at startup (e.g. `"CST6"` for Mexico City, no DST). `None` keeps the
    /// process environment / `/etc/localtime`, which on the Kindle has been observed to yield UTC.
    pub tz: Option<String>,
    /// `flIntensity` of the Moon / Contrast / Sun segments, clamped to `0..=flMaxIntensity` at start.
    pub light_levels: [u8; 3],
    pub waveforms: Waveforms,
    /// `"strip"` (default) or `"keep"` (case-insensitive): characters the font cannot draw are
    /// removed from drawn text, or left to render as the missing-glyph box. Unknown → strip.
    pub unsupported_glyphs: UnsupportedGlyphs,
    /// Index items prefetched after each refresh (clamped `0..=50`).
    pub prefetch_top: usize,
    /// Seconds a network window stays open waiting for more jobs (clamped `0..=120`).
    pub net_linger_secs: u64,
    /// The away screen content (`mode` none keeps the plain frame and fetches nothing).
    pub away: Away,
    /// The `usb` block: `{ "mode": "button" }` (default) or `"handback"` (the 0.5.x behaviour).
    pub usb: UsbMode,
    /// Fallback messages from resolving the values (unknown waveform / mode / glyph policy), in order.
    pub warnings: Vec<String>,
}

/// Per-change EPDC waveforms and redraw cadences, resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waveforms {
    /// View changes (and every `page_full_every`-th page turn). Defaults (REAGL, REAGL turns, partial nav)
    /// were chosen on the device: `references/kindle-pw3-qol-1b-acceptance-2026-11-13.md`.
    pub nav: Waveform,
    pub page_turn: Waveform,
    /// >= 1.
    pub page_full_every: u32,
    /// Touch-down highlight.
    pub highlight: Waveform,
    /// Minute clock partials.
    pub clock: Waveform,
    /// Nav redraws (view change, refresh landed, item open): `partial` (default) or `full`.
    pub nav_mode: NavMode,
    /// Under `partial`, every Nth nav redraw is a GC16 full (>= 1).
    pub nav_full_every: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Full,
    Partial,
}

/// The file as written: waveform and policy names are strings until [`RawConfig::resolve`].
#[derive(Deserialize)]
#[serde(default)]
struct RawConfig {
    weather_url: String,
    rate_limits_url: String,
    daily_url: String,
    astro_url: String,
    reading: Reading,
    refresh_secs: u64,
    full_refresh_every: u32,
    tz: Option<String>,
    light_levels: [u8; 3],
    waveforms: RawWaveforms,
    unsupported_glyphs: String,
    prefetch_top: usize,
    net_linger_secs: u64,
    away: RawAway,
    usb: RawUsb,
}

impl Default for RawConfig {
    fn default() -> Self {
        RawConfig {
            weather_url: "http://192.0.2.10:4770/api/forecast/summary".into(),
            rate_limits_url: "http://192.0.2.10:4710/api/rate-limits/current".into(),
            daily_url: "http://192.0.2.10:4710/api/daily".into(),
            astro_url: "http://192.0.2.10:4770/api/forecast".into(),
            reading: Reading::default(),
            refresh_secs: 1800,
            full_refresh_every: 10,
            tz: None,
            light_levels: [0, 4, 8],
            waveforms: RawWaveforms::default(),
            unsupported_glyphs: "strip".into(),
            prefetch_top: 10,
            net_linger_secs: 20,
            away: RawAway::default(),
            usb: RawUsb::default(),
        }
    }
}

/// Per-change EPDC waveform names (case-insensitive, see [`parse_waveform`]).
#[derive(Deserialize)]
#[serde(default)]
struct RawWaveforms {
    nav: String,
    page_turn: String,
    page_full_every: u32,
    highlight: String,
    clock: String,
    nav_mode: String,
    nav_full_every: u32,
}

impl Default for RawWaveforms {
    fn default() -> Self {
        RawWaveforms {
            nav: "REAGL".into(),
            page_turn: "REAGL".into(),
            page_full_every: 6,
            highlight: "A2".into(),
            clock: "DU".into(),
            nav_mode: "partial".into(),
            nav_full_every: 6,
        }
    }
}

impl RawWaveforms {
    /// Resolve the names; each unknown one falls back to its default and yields a message to log.
    fn resolve(&self, errs: &mut Vec<String>) -> Waveforms {
        let d = RawWaveforms::default();
        let mut one = |key: &str, v: &str, def: &str| {
            parse_waveform(v).unwrap_or_else(|| {
                errs.push(format!("waveforms.{key}: unknown {v:?}, using {def}"));
                parse_waveform(def).unwrap_or(Waveform::Gc16)
            })
        };
        let nav = one("nav", &self.nav, &d.nav);
        let page_turn = one("page_turn", &self.page_turn, &d.page_turn);
        let highlight = one("highlight", &self.highlight, &d.highlight);
        let clock = one("clock", &self.clock, &d.clock);
        let nav_mode = match self.nav_mode.trim().to_ascii_lowercase().as_str() {
            "full" => NavMode::Full,
            "partial" => NavMode::Partial,
            v => {
                errs.push(format!("waveforms.nav_mode: unknown {v:?}, using full"));
                NavMode::Full
            }
        };
        Waveforms {
            nav,
            page_turn,
            page_full_every: self.page_full_every.max(1),
            highlight,
            clock,
            nav_mode,
            nav_full_every: self.nav_full_every.max(1),
        }
    }
}

impl RawConfig {
    fn resolve(self) -> Config {
        let mut warnings = Vec::new();
        let waveforms = self.waveforms.resolve(&mut warnings);
        let unsupported_glyphs = match self.unsupported_glyphs.trim().to_ascii_lowercase().as_str()
        {
            "strip" => UnsupportedGlyphs::Strip,
            "keep" => UnsupportedGlyphs::Keep,
            v => {
                warnings.push(format!("unsupported_glyphs: unknown {v:?}, using strip"));
                UnsupportedGlyphs::Strip
            }
        };
        let away = Away {
            mode: AwayMode::parse(&self.away.mode).unwrap_or_else(|| {
                warnings.push(format!(
                    "away.mode: unknown {:?}, using none",
                    self.away.mode
                ));
                AwayMode::None
            }),
            suspend: match self.away.suspend {
                serde_json::Value::Bool(b) => b,
                v => {
                    warnings.push(format!("away.suspend: not a bool {v}, using true"));
                    true
                }
            },
        };
        let usb = UsbMode::parse(&self.usb.mode).unwrap_or_else(|| {
            warnings.push(format!(
                "usb.mode: unknown {:?}, using button",
                self.usb.mode
            ));
            UsbMode::Button
        });
        Config {
            weather_url: self.weather_url,
            rate_limits_url: self.rate_limits_url,
            daily_url: self.daily_url,
            astro_url: self.astro_url,
            reading: self.reading,
            refresh_secs: self.refresh_secs.max(60),
            full_refresh_every: self.full_refresh_every.max(1),
            tz: self.tz,
            light_levels: self.light_levels,
            waveforms,
            unsupported_glyphs,
            prefetch_top: self.prefetch_top.min(50),
            net_linger_secs: self.net_linger_secs.min(120),
            away,
            usb,
            warnings,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        RawConfig::default().resolve()
    }
}

impl Config {
    /// Parse `text`; on error return defaults plus the error message (the caller logs it).
    /// Value fallbacks (unknown names) are in [`Config::warnings`].
    pub fn parse(text: &str) -> (Config, Option<String>) {
        match serde_json::from_str::<RawConfig>(text) {
            Ok(raw) => (raw.resolve(), None),
            Err(e) => (Config::default(), Some(format!("malformed config: {e}"))),
        }
    }

    /// Load from `path`; a missing file is silent defaults, unreadable/malformed is defaults + message.
    pub fn load(path: &str) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(t) => Config::parse(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("read {path}: {e}"))),
        }
    }

    pub fn reading_base(&self) -> Option<&str> {
        self.reading
            .url
            .as_deref()
            .map(|u| u.trim_end_matches('/'))
            .filter(|u| !u.is_empty())
    }
}

pub fn parse_waveform(name: &str) -> Option<Waveform> {
    Some(match name.trim().to_ascii_uppercase().as_str() {
        "DU" => Waveform::Du,
        "GC16" => Waveform::Gc16,
        "GC16_FAST" => Waveform::Gc16Fast,
        "A2" => Waveform::A2,
        "GL16" => Waveform::Gl16,
        "GL16_FAST" => Waveform::Gl16Fast,
        "DU4" => Waveform::Du4,
        "REAGL" => Waveform::Reagl,
        "REAGLD" => Waveform::Reagld,
        _ => return None,
    })
}

/// Clamp each light level to `0..=max` (`max` from `flMaxIntensity`).
pub fn clamp_levels(levels: [u8; 3], max: u8) -> [u8; 3] {
    levels.map(|l| l.min(max))
}

pub const STATE_PATH: &str = "/mnt/us/datapad/state.json";

/// Queued mark-read writes: `{ "<id>": bool }`, latest value per id (see `net::Outbox`).
pub const OUTBOX_PATH: &str = "/mnt/us/datapad/outbox.json";

/// Session state persisted across runs in `state.json`: `{"orientation":"portrait"|"landscape",
/// "light":0..=2}`. Missing or malformed → portrait, light 0 (Moon, the dark-room pick).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub orientation: Orientation,
    pub light: u8,
    /// Away rotation index: advances on every away entry that shows gallery/quote content.
    pub away_next: u32,
    /// The mode picked on the dashboard control; overrides `config.json` `away.mode` when set.
    pub away_mode: Option<AwayMode>,
    /// Settings overrides; each `None` = the config / built-in default applies.
    /// Reader text preset, an index into `ui::READER_SIZES` (default 1).
    pub reader_size: Option<u8>,
    /// Dashboard density, an index into `ui::DENSITIES` (default 1).
    pub density: Option<u8>,
    /// Feed refresh interval in minutes, one of `ui::REFRESH_CHOICES_MIN`.
    pub refresh_min: Option<u32>,
    /// Suspend while away.
    pub suspend: Option<bool>,
    /// `"button"` or `"handback"` as in `config.json` (resolved once per launch, see [`resolve_usb`]).
    pub usb_mode: Option<String>,
    /// Token-burn style, an index into `ui::BurnStyle::ALL` (default 0, Arc).
    pub burn_style: Option<u8>,
    /// Legacy page memory (0.7.x): where each recently left item stood, oldest leave first (see
    /// [`PageMemo`]). Written back unchanged on every save until an item's first open converts
    /// (or drops) its memo; never written to by new leaves.
    pub pages: Vec<PageMemo>,
    /// Reading positions of books, oldest leave first (key `books`), one per book id.
    pub book_anchors: Vec<BookAnchor>,
    /// Reading positions of notes (reading items), oldest leave first (key `notes`), one per id.
    pub note_anchors: Vec<NoteAnchor>,
    /// When a book was last opened in datapad (key `last_read`), oldest first, one per book id.
    pub book_reads: Vec<BookRead>,
}

/// Anchors are kept separately per kind so note churn never evicts a book.
pub const BOOK_ANCHORS_MAX: usize = 64;
pub const NOTE_ANCHORS_MAX: usize = 64;
/// Bound of the datapad last-read list (the Bookshelf ordering).
pub const BOOK_READS_MAX: usize = 128;

/// Where a book was left: a text anchor in the rev `rev` (`section`, source `block`, `char`
/// offset), plus the book-wide percent read when it was left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookAnchor {
    pub id: String,
    pub rev: String,
    pub section: u32,
    pub block: u32,
    pub char: u32,
    pub percent: u8,
}

/// Where a note was left: a text anchor (`block`, `char`) and the percent read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteAnchor {
    pub id: String,
    pub block: u32,
    pub char: u32,
    pub percent: u8,
}

/// A book's last datapad open, epoch seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookRead {
    pub id: String,
    pub at: u64,
}

/// How many items the page memory keeps (the most recently left).
pub const PAGE_MEMORY_MAX: usize = 64;

/// Where an item was left: its page, under the orientation and reader preset that paginated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageMemo {
    pub id: String,
    pub page: usize,
    pub orientation: Orientation,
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
            reader_size: None,
            density: None,
            refresh_min: None,
            suspend: None,
            usb_mode: None,
            burn_style: None,
            pages: Vec::new(),
            book_anchors: Vec::new(),
            note_anchors: Vec::new(),
            book_reads: Vec::new(),
        }
    }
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
    burn_style: serde_json::Value,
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

/// A raw array's entries parsed one by one (a malformed entry drops only itself), the newest
/// `max` kept (oldest first), later duplicates of an id replacing earlier ones.
fn parse_list<T>(
    v: &serde_json::Value,
    max: usize,
    one: impl Fn(&serde_json::Value) -> Option<T>,
    id: impl Fn(&T) -> &str,
) -> Vec<T> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<T> = Vec::new();
    for e in a.iter().filter_map(one) {
        out.retain(|x| id(x) != id(&e));
        out.push(e);
    }
    if out.len() > max {
        out.drain(..out.len() - max);
    }
    out
}

fn num_u32(e: &serde_json::Value, k: &str) -> Option<u32> {
    u32::try_from(e.get(k)?.as_u64()?).ok()
}

fn percent_of(e: &serde_json::Value) -> Option<u8> {
    u8::try_from(e.get("pct")?.as_u64()?)
        .ok()
        .filter(|p| *p <= 100)
}

fn parse_books(v: &serde_json::Value) -> Vec<BookAnchor> {
    parse_list(
        v,
        BOOK_ANCHORS_MAX,
        |e| {
            Some(BookAnchor {
                id: e.get("id")?.as_str()?.to_string(),
                rev: e.get("rev")?.as_str()?.to_string(),
                section: num_u32(e, "s")?,
                block: num_u32(e, "b")?,
                char: num_u32(e, "c")?,
                percent: percent_of(e)?,
            })
        },
        |a| &a.id,
    )
}

fn parse_notes(v: &serde_json::Value) -> Vec<NoteAnchor> {
    parse_list(
        v,
        NOTE_ANCHORS_MAX,
        |e| {
            Some(NoteAnchor {
                id: e.get("id")?.as_str()?.to_string(),
                block: num_u32(e, "b")?,
                char: num_u32(e, "c")?,
                percent: percent_of(e)?,
            })
        },
        |a| &a.id,
    )
}

fn parse_reads(v: &serde_json::Value) -> Vec<BookRead> {
    parse_list(
        v,
        BOOK_READS_MAX,
        |e| {
            Some(BookRead {
                id: e.get("id")?.as_str()?.to_string(),
                at: e.get("at")?.as_u64()?,
            })
        },
        |a| &a.id,
    )
}

/// The page memory of a raw `pages` value (an array, oldest first); anything else, and any
/// malformed entry, is dropped. The newest [`PAGE_MEMORY_MAX`] are kept.
fn parse_pages(v: &serde_json::Value) -> Vec<PageMemo> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<PageMemo> = a
        .iter()
        .filter_map(|e| {
            Some(PageMemo {
                id: e.get("id")?.as_str()?.to_string(),
                page: usize::try_from(e.get("page")?.as_u64()?).ok()?,
                orientation: match e.get("o")?.as_str()? {
                    "portrait" => Orientation::Portrait,
                    "landscape" => Orientation::Landscape,
                    _ => return None,
                },
                preset: u8::try_from(e.get("preset")?.as_u64()?).ok()?,
            })
        })
        .collect();
    if out.len() > PAGE_MEMORY_MAX {
        out.drain(..out.len() - PAGE_MEMORY_MAX);
    }
    out
}

/// A JSON number that is a valid index below `len`.
fn small_index(v: &serde_json::Value, len: usize) -> Option<u8> {
    v.as_u64()
        .filter(|n| (*n as usize) < len)
        .and_then(|n| u8::try_from(n).ok())
}

/// Where the launch's USB mode came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbSource {
    Config,
    Override,
}

/// The USB mode for this launch: the `state.json` override when it names a mode, else the
/// config value. An unknown override string falls back to the config value plus one warning.
pub fn resolve_usb(cfg: UsbMode, over: Option<&str>) -> (UsbMode, UsbSource, Option<String>) {
    match over {
        None => (cfg, UsbSource::Config, None),
        Some(s) => match UsbMode::parse(s) {
            Some(m) => (m, UsbSource::Override, None),
            None => (
                cfg,
                UsbSource::Config,
                Some(format!(
                    "state usb_mode: unknown {s:?}, using the config value"
                )),
            ),
        },
    }
}

impl State {
    pub fn parse(text: &str) -> Option<State> {
        let f: StateFile = serde_json::from_str(text).ok()?;
        let orientation = match f.orientation.as_str() {
            "portrait" => Orientation::Portrait,
            "landscape" => Orientation::Landscape,
            _ => return None,
        };
        (f.light <= 2).then_some(State {
            orientation,
            light: f.light,
            away_next: f.away_next,
            // An unknown name is ignored (the config default applies), never a parse failure.
            away_mode: f.away_mode.as_deref().and_then(AwayMode::parse),
            reader_size: small_index(&f.reader_size, ui::READER_SIZES.len()),
            density: small_index(&f.density, ui::DENSITIES.len()),
            refresh_min: f
                .refresh_min
                .as_u64()
                .and_then(|m| u32::try_from(m).ok())
                .filter(|m| ui::REFRESH_CHOICES_MIN.contains(m)),
            suspend: f.suspend.as_bool(),
            usb_mode: f.usb_mode.as_str().map(str::to_string),
            burn_style: small_index(&f.burn_style, ui::BurnStyle::ALL.len()),
            pages: parse_pages(&f.pages),
            book_anchors: parse_books(&f.books),
            note_anchors: parse_notes(&f.notes),
            book_reads: parse_reads(&f.last_read),
        })
    }

    /// Record where a book was left: newest last, one entry per id, the newest
    /// [`BOOK_ANCHORS_MAX`] kept.
    pub fn remember_book(&mut self, a: BookAnchor) {
        self.book_anchors.retain(|m| m.id != a.id);
        self.book_anchors.push(a);
        let n = self.book_anchors.len();
        if n > BOOK_ANCHORS_MAX {
            self.book_anchors.drain(..n - BOOK_ANCHORS_MAX);
        }
    }

    /// The anchor of book `id`, only for the rev it was taken in.
    pub fn book_anchor(&self, id: &str, rev: &str) -> Option<&BookAnchor> {
        self.book_anchors
            .iter()
            .find(|a| a.id == id && a.rev == rev)
    }

    /// Record where a note was left (newest last, one per id, the newest [`NOTE_ANCHORS_MAX`]).
    pub fn remember_note(&mut self, a: NoteAnchor) {
        self.note_anchors.retain(|m| m.id != a.id);
        self.note_anchors.push(a);
        let n = self.note_anchors.len();
        if n > NOTE_ANCHORS_MAX {
            self.note_anchors.drain(..n - NOTE_ANCHORS_MAX);
        }
    }

    pub fn note_anchor(&self, id: &str) -> Option<&NoteAnchor> {
        self.note_anchors.iter().find(|a| a.id == id)
    }

    /// Record a datapad open of book `id` at `at` (epoch seconds).
    pub fn remember_read(&mut self, id: &str, at: u64) {
        self.book_reads.retain(|m| m.id != id);
        self.book_reads.push(BookRead {
            id: id.to_string(),
            at,
        });
        let n = self.book_reads.len();
        if n > BOOK_READS_MAX {
            self.book_reads.drain(..n - BOOK_READS_MAX);
        }
    }

    /// Remove and return the legacy page memo of `id` (its first open converts or drops it).
    pub fn take_page_memo(&mut self, id: &str) -> Option<PageMemo> {
        let i = self.pages.iter().position(|m| m.id == id)?;
        Some(self.pages.remove(i))
    }

    /// Record where an item was left: the newest leave goes last, the same id replaces its older
    /// entry, and only the newest [`PAGE_MEMORY_MAX`] are kept.
    #[cfg(test)]
    pub fn remember_page(&mut self, memo: PageMemo) {
        self.pages.retain(|m| m.id != memo.id);
        self.pages.push(memo);
        if self.pages.len() > PAGE_MEMORY_MAX {
            self.pages.drain(..self.pages.len() - PAGE_MEMORY_MAX);
        }
    }

    /// The remembered page of `id`, only when it was left under this orientation and preset.
    #[cfg(test)]
    pub fn recall_page(&self, id: &str, orientation: Orientation, preset: u8) -> Option<usize> {
        self.pages
            .iter()
            .find(|m| m.id == id && m.orientation == orientation && m.preset == preset)
            .map(|m| m.page)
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
        let o = match self.orientation {
            Orientation::Portrait => "portrait",
            Orientation::Landscape => "landscape",
        };
        let mode = self.away_mode.map_or(String::new(), |m| {
            format!(",\"away_mode\":\"{}\"", m.name())
        });
        let mut extra = String::new();
        if let Some(v) = self.reader_size {
            extra += &format!(",\"reader_size\":{v}");
        }
        if let Some(v) = self.density {
            extra += &format!(",\"density\":{v}");
        }
        if let Some(v) = self.refresh_min {
            extra += &format!(",\"refresh_min\":{v}");
        }
        if let Some(v) = self.suspend {
            extra += &format!(",\"suspend\":{v}");
        }
        if let Some(v) = &self.usb_mode {
            extra += &format!(",\"usb_mode\":{}", serde_json::Value::from(v.as_str()));
        }
        if let Some(v) = self.burn_style {
            extra += &format!(",\"burn_style\":{v}");
        }
        if !self.pages.is_empty() {
            let a: Vec<serde_json::Value> = self
                .pages
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id,
                        "page": m.page,
                        "o": match m.orientation {
                            Orientation::Portrait => "portrait",
                            Orientation::Landscape => "landscape",
                        },
                        "preset": m.preset,
                    })
                })
                .collect();
            extra += &format!(",\"pages\":{}", serde_json::Value::from(a));
        }
        if !self.book_anchors.is_empty() {
            let a: Vec<serde_json::Value> = self
                .book_anchors
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id, "rev": m.rev, "s": m.section, "b": m.block, "c": m.char,
                        "pct": m.percent,
                    })
                })
                .collect();
            extra += &format!(",\"books\":{}", serde_json::Value::from(a));
        }
        if !self.note_anchors.is_empty() {
            let a: Vec<serde_json::Value> = self
                .note_anchors
                .iter()
                .map(|m| serde_json::json!({"id": m.id, "b": m.block, "c": m.char, "pct": m.percent}))
                .collect();
            extra += &format!(",\"notes\":{}", serde_json::Value::from(a));
        }
        if !self.book_reads.is_empty() {
            let a: Vec<serde_json::Value> = self
                .book_reads
                .iter()
                .map(|m| serde_json::json!({"id": m.id, "at": m.at}))
                .collect();
            extra += &format!(",\"last_read\":{}", serde_json::Value::from(a));
        }
        format!(
            "{{\"orientation\":\"{o}\",\"light\":{},\"away_next\":{}{mode}{extra}}}\n",
            self.light, self.away_next
        )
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

    /// Dashboard density in force.
    pub fn density_preset(&self) -> u8 {
        self.density.unwrap_or(DENSITY_DEFAULT)
    }

    /// Feed refresh interval in force, seconds.
    pub fn refresh_secs(&self, cfg: &Config) -> u64 {
        self.refresh_min
            .map_or(cfg.refresh_secs, |m| u64::from(m) * 60)
    }

    /// Suspend-while-away in force.
    pub fn suspend_enabled(&self, cfg: &Config) -> bool {
        self.suspend.unwrap_or(cfg.away.suspend)
    }

    /// Atomic save (tmp + fsync + rename).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if crate::lifecycle::handed_back() {
            return Ok(());
        }
        feeds::cache::write_atomic(path, self.to_json().as_bytes())
            .map_err(|e| format!("write {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_is_defaults() {
        let (c, e) = Config::parse("{}");
        assert_eq!(e, None);
        assert_eq!(c, Config::default());
        assert_eq!(c.refresh_secs, 1800);
        assert_eq!(c.full_refresh_every, 10);
        assert_eq!(c.reading_base(), None);
    }

    #[test]
    fn unsupported_glyphs_parses() {
        let pol = |t: &str| {
            let c = Config::parse(t).0;
            (c.unsupported_glyphs, c.warnings.first().cloned())
        };
        assert_eq!(pol("{}"), (UnsupportedGlyphs::Strip, None));
        assert_eq!(
            pol(r#"{"unsupported_glyphs":"keep"}"#),
            (UnsupportedGlyphs::Keep, None)
        );
        assert_eq!(
            pol(r#"{"unsupported_glyphs":"KEEP"}"#),
            (UnsupportedGlyphs::Keep, None)
        );
        let (p, m) = pol(r#"{"unsupported_glyphs":"maybe"}"#);
        assert_eq!(p, UnsupportedGlyphs::Strip);
        assert!(m.unwrap().contains("maybe"));
    }

    #[test]
    fn tz_is_optional_and_parsed() {
        assert_eq!(Config::default().tz, None);
        let (c, e) = Config::parse(r#"{"tz":"CST6"}"#);
        assert_eq!(e, None);
        assert_eq!(c.tz.as_deref(), Some("CST6"));
    }

    #[test]
    fn partial_file_overrides_only_given_fields() {
        let (c, e) = Config::parse(
            r#"{"refresh_secs":600,"reading":{"url":"http://h:1/","token":"t"},"bogus":1}"#,
        );
        assert_eq!(e, None);
        assert_eq!(c.refresh_secs, 600);
        assert_eq!(c.reading_base(), Some("http://h:1"));
        assert_eq!(c.reading.token.as_deref(), Some("t"));
        assert_eq!(c.weather_url, Config::default().weather_url);
    }

    #[test]
    fn malformed_file_falls_back_to_defaults() {
        let (c, e) = Config::parse("{ not json");
        assert!(e.unwrap().contains("malformed"));
        assert_eq!(c, Config::default());
        let (c, e) = Config::parse(r#"{"refresh_secs":"soon"}"#);
        assert!(e.is_some());
        assert_eq!(c, Config::default());
    }

    #[test]
    fn missing_file_is_silent_defaults() {
        let (c, e) = Config::load("/nonexistent/datapad/config.json");
        assert_eq!(e, None);
        assert_eq!(c, Config::default());
    }

    #[test]
    fn net_keys_default_and_clamp() {
        let (c, _) = Config::parse("{}");
        assert_eq!((c.prefetch_top, c.net_linger_secs), (10, 20));
        let (c, _) = Config::parse(r#"{"prefetch_top":99,"net_linger_secs":999}"#);
        assert_eq!((c.prefetch_top, c.net_linger_secs), (50, 120));
        let (c, _) = Config::parse(r#"{"prefetch_top":0,"net_linger_secs":0}"#);
        assert_eq!((c.prefetch_top, c.net_linger_secs), (0, 0));
    }

    #[test]
    fn light_and_waveform_defaults_and_clamp() {
        let (c, _) = Config::parse(r#"{"power_poll_secs":5}"#);
        assert_eq!(c.light_levels, [0, 4, 8]);
        assert_eq!(clamp_levels([0, 30, 8], 25), [0, 25, 8]);
        assert_eq!(clamp_levels([0, 4, 8], 5), [0, 4, 5]);
        assert!(c.warnings.is_empty());
        assert_eq!(
            c.waveforms,
            Waveforms {
                nav: Waveform::Reagl,
                page_turn: Waveform::Reagl,
                page_full_every: 6,
                highlight: Waveform::A2,
                clock: Waveform::Du,
                nav_mode: NavMode::Partial,
                nav_full_every: 6,
            }
        );
    }

    #[test]
    fn nav_mode_parse() {
        let wf = |j: &str| {
            let c = Config::parse(j).0;
            (c.waveforms, c.warnings)
        };
        let (w, e) = wf(r#"{"waveforms":{"nav_mode":"partial","nav_full_every":0}}"#);
        assert_eq!(
            (w.nav_mode, w.nav_full_every, e.len()),
            (NavMode::Partial, 1, 0)
        );
        let (w, e) = wf(r#"{"waveforms":{"nav_mode":"PARTIAL","nav_full_every":4}}"#);
        assert_eq!(
            (w.nav_mode, w.nav_full_every, e.len()),
            (NavMode::Partial, 4, 0)
        );
        let (w, e) = wf(r#"{"waveforms":{"nav_mode":"sparkle"}}"#);
        assert_eq!(w.nav_mode, NavMode::Full);
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("nav_mode"));
    }

    #[test]
    fn waveform_names_and_unknown_fallback() {
        assert_eq!(parse_waveform("gc16_fast"), Some(Waveform::Gc16Fast));
        assert_eq!(parse_waveform("Reagld"), Some(Waveform::Reagld));
        assert_eq!(parse_waveform("du4"), Some(Waveform::Du4));
        assert_eq!(parse_waveform("GL16_FAST"), Some(Waveform::Gl16Fast));
        assert_eq!(parse_waveform("sparkle"), None);
        let (c, e) = Config::parse(
            r#"{"waveforms":{"nav":"gc16_fast","clock":"sparkle","page_full_every":0}}"#,
        );
        assert_eq!(e, None);
        let (wf, errs) = (c.waveforms, c.warnings);
        assert_eq!(wf.nav, Waveform::Gc16Fast);
        assert_eq!(wf.clock, Waveform::Du, "unknown falls back to the default");
        assert_eq!(wf.page_turn, Waveform::Reagl, "unset keeps the default");
        assert_eq!(wf.page_full_every, 1);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("clock"));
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
            reader_size: Some(2),
            density: Some(0),
            refresh_min: Some(15),
            suspend: Some(false),
            usb_mode: Some("handback".into()),
            burn_style: Some(2),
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
            st.remember_page(memo(&format!("i{i}"), i, Orientation::Portrait, 1));
        }
        assert_eq!(st.pages.len(), PAGE_MEMORY_MAX);
        assert_eq!(st.pages[0].id, "i5", "the oldest leaves are evicted");
        // Leaving an id again moves it to the newest slot and replaces its page.
        st.remember_page(memo("i5", 99, Orientation::Landscape, 2));
        assert_eq!(st.pages.len(), PAGE_MEMORY_MAX);
        assert_eq!(st.pages.last().unwrap().page, 99);
        assert_eq!(st.pages[0].id, "i6");
        assert_eq!(st.recall_page("i5", Orientation::Landscape, 2), Some(99));
        assert_eq!(st.recall_page("i5", Orientation::Portrait, 2), None);
        assert_eq!(st.recall_page("i5", Orientation::Landscape, 1), None);
        assert_eq!(st.recall_page("zzz", Orientation::Landscape, 2), None);
        assert_eq!(State::parse(&st.to_json()), Some(st));
    }

    #[test]
    fn old_state_without_a_page_map_loads_and_a_bad_map_drops_only_the_map() {
        let old =
            State::parse(r#"{"orientation":"landscape","light":1,"away_next":3,"reader_size":2}"#)
                .unwrap();
        assert_eq!(old.pages, Vec::new());
        assert_eq!((old.light, old.away_next, old.reader_size), (1, 3, Some(2)));
        for bad in [r#""x""#, "5", r#"{"a":1}"#, r#"[1,"a",{"id":"q"}]"#] {
            let t = format!(
                r#"{{"orientation":"portrait","light":2,"away_next":9,"density":0,"pages":{bad}}}"#
            );
            let s = State::parse(&t).unwrap();
            assert_eq!(s.pages, Vec::new(), "{bad}");
            assert_eq!((s.light, s.away_next, s.density), (2, 9, Some(0)), "{bad}");
        }
        // A good entry beside a malformed one survives.
        let s = State::parse(
            r#"{"orientation":"portrait","light":0,"pages":[{"id":"a"},
            {"id":"b","page":2,"o":"landscape","preset":1}]}"#,
        )
        .unwrap();
        assert_eq!(s.pages, vec![memo("b", 2, Orientation::Landscape, 1)]);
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
                s.reader_size,
                s.density,
                s.refresh_min,
                s.suspend,
                s.usb_mode
            ),
            (None, None, None, None, None)
        );
        let ok = State::parse(
            r#"{"orientation":"portrait","light":0,"reader_size":0,"density":1,
            "refresh_min":60,"suspend":true,"usb_mode":"button"}"#,
        )
        .unwrap();
        assert_eq!(
            (ok.reader_size, ok.density, ok.refresh_min, ok.suspend),
            (Some(0), Some(1), Some(60), Some(true))
        );
        assert_eq!(ok.usb_mode.as_deref(), Some("button"));
        // The burn style: a valid index loads, a wrong value drops only that field.
        let b =
            State::parse(r#"{"orientation":"portrait","light":0,"burn_style":1,"reader_size":2}"#)
                .unwrap();
        assert_eq!((b.burn_style, b.reader_size), (Some(1), Some(2)));
        assert_eq!(b.burn_style(), ui::BurnStyle::Ring);
        for bad in ["3", "-1", "\"ring\"", "1.5", "null", "true"] {
            let t =
                format!(r#"{{"orientation":"portrait","light":0,"burn_style":{bad},"density":0}}"#);
            let s = State::parse(&t).unwrap();
            assert_eq!((s.burn_style, s.density), (None, Some(0)), "{bad}");
            assert_eq!(s.burn_style(), ui::BurnStyle::Arc);
        }
        // An old file (no burn_style, with a page map) loads unchanged.
        let old = State::parse(
            r#"{"orientation":"landscape","light":1,"pages":[{"id":"a","page":2,"o":"portrait","preset":1}]}"#,
        )
        .unwrap();
        assert_eq!((old.burn_style, old.pages.len()), (None, 1));
        // Unset overrides are not written.
        let j = State::default().to_json();
        assert!(
            !j.contains("reader_size") && !j.contains("usb_mode") && !j.contains("burn_style"),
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
        assert_eq!((s.reader_preset(), s.density_preset()), (1, 1));
        assert_eq!(s.refresh_secs(&cfg), 1800);
        assert!(s.suspend_enabled(&cfg));
        s.reader_size = Some(2);
        s.density = Some(0);
        s.refresh_min = Some(15);
        s.suspend = Some(false);
        assert_eq!((s.reader_preset(), s.density_preset()), (2, 0));
        assert_eq!(s.refresh_secs(&cfg), 900);
        assert!(!s.suspend_enabled(&cfg));
    }

    #[test]
    fn usb_resolution_override_config_garbage() {
        let b = UsbMode::Button;
        assert_eq!(resolve_usb(b, None), (b, UsbSource::Config, None));
        assert_eq!(
            resolve_usb(b, Some("handback")),
            (UsbMode::Handback, UsbSource::Override, None)
        );
        assert_eq!(
            resolve_usb(UsbMode::Handback, Some("Button")),
            (UsbMode::Button, UsbSource::Override, None)
        );
        let (m, src, warn) = resolve_usb(UsbMode::Handback, Some("garbage"));
        assert_eq!((m, src), (UsbMode::Handback, UsbSource::Config));
        assert!(warn.unwrap().contains("garbage"));
    }

    #[test]
    fn old_config_with_status_url_parses_clean() {
        let (c, e) = Config::parse(
            r#"{"status_url":"http://x/api/status","astro_url":"http://a/api/forecast"}"#,
        );
        assert_eq!((e, c.warnings), (None, vec![]));
        assert_eq!(c.astro_url, "http://a/api/forecast");
        assert_eq!(
            Config::default().astro_url,
            "http://192.0.2.10:4770/api/forecast"
        );
    }

    #[test]
    fn away_suspend_default_false_and_malformed() {
        let sus = |j: &str| {
            let c = Config::parse(j).0;
            (c.away.suspend, c.warnings.len())
        };
        assert!(Config::default().away.suspend);
        assert_eq!(sus("{}"), (true, 0));
        assert_eq!(sus(r#"{"away":{"mode":"none"}}"#), (true, 0));
        assert_eq!(sus(r#"{"away":{"suspend":false}}"#), (false, 0));
        assert_eq!(sus(r#"{"away":{"suspend":"no"}}"#), (true, 1));
    }

    #[test]
    fn usb_mode_default_handback_and_unknown() {
        let m = |j: &str| {
            let c = Config::parse(j).0;
            (c.usb, c.warnings)
        };
        assert_eq!(Config::default().usb, UsbMode::Button);
        assert_eq!(m("{}"), (UsbMode::Button, vec![]));
        assert_eq!(
            m(r#"{"usb":{"mode":"handback"}}"#),
            (UsbMode::Handback, vec![])
        );
        assert_eq!(m(r#"{"usb":{"mode":"Button"}}"#).0, UsbMode::Button);
        let (u, w) = m(r#"{"usb":{"mode":"eject"}}"#);
        assert_eq!(u, UsbMode::Button);
        assert!(w.len() == 1 && w[0].contains("usb.mode"));
    }

    #[test]
    fn away_mode_parse_and_unknown_fallback() {
        assert_eq!(Config::default().away.mode, AwayMode::None);
        let mode = |j: &str| {
            let c = Config::parse(j).0;
            (c.away.mode, c.warnings)
        };
        assert_eq!(mode("{}"), (AwayMode::None, vec![]));
        assert_eq!(mode(r#"{"away":{"mode":"none"}}"#).0, AwayMode::None);
        assert_eq!(mode(r#"{"away":{"mode":"Gallery"}}"#).0, AwayMode::Gallery);
        assert_eq!(mode(r#"{"away":{"mode":"QUOTE"}}"#).0, AwayMode::Quote);
        assert_eq!(
            mode(r#"{"away":{"mode":"gallery+quote"}}"#),
            (AwayMode::GalleryQuote, vec![])
        );
        let (m, w) = mode(r#"{"away":{"mode":"slideshow"}}"#);
        assert_eq!(m, AwayMode::None);
        assert!(w.len() == 1 && w[0].contains("slideshow"));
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
    fn mixed_resolves_reproducibly_near_50_30_20_and_is_not_a_cycle() {
        for m in [
            AwayMode::None,
            AwayMode::Gallery,
            AwayMode::Quote,
            AwayMode::GalleryQuote,
        ] {
            assert_eq!(m.resolve(3), m, "plain modes resolve to themselves");
        }
        assert!(AwayMode::Mixed.wants_image() && AwayMode::Mixed.wants_quote());
        let kind = |n: u32| AwayMode::Mixed.resolve(n);
        assert_eq!(kind(77), kind(77), "reproducible");
        let n = 10_000u32;
        let count =
            |m: AwayMode| (0..n).filter(|&i| kind(i) == m).count() as f64 * 100.0 / n as f64;
        for (m, want) in [
            (AwayMode::GalleryQuote, 50.0),
            (AwayMode::Gallery, 30.0),
            (AwayMode::Quote, 20.0),
        ] {
            assert!((count(m) - want).abs() <= 3.0, "{m:?} share {}", count(m));
        }
        assert_eq!(count(AwayMode::Mixed), 0.0, "resolve never returns mixed");
        let windows_differ = (0..n - 10).any(|s| {
            let c = |m: AwayMode| (s..s + 10).filter(|&i| kind(i) == m).count();
            (
                c(AwayMode::GalleryQuote),
                c(AwayMode::Gallery),
                c(AwayMode::Quote),
            ) != (5, 3, 2)
        });
        assert!(windows_differ, "not a fixed 5/3/2 period-10 cycle");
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
        st.remember_book(book(0));
        // Note churn never evicts a book.
        for i in 0..(NOTE_ANCHORS_MAX + 30) {
            st.remember_note(note(i));
        }
        assert_eq!(st.note_anchors.len(), NOTE_ANCHORS_MAX);
        assert_eq!(
            st.note_anchors.last().unwrap().id,
            format!("n{}", NOTE_ANCHORS_MAX + 29)
        );
        assert!(st.book_anchor("b0", "r").is_some());
        assert_eq!(st.book_anchor("b0", "other"), None, "rev must match");
        // The newest books are kept; one entry per id.
        for i in 1..(BOOK_ANCHORS_MAX + 10) {
            st.remember_book(book(i));
        }
        st.remember_book(book(5));
        assert_eq!(st.book_anchors.len(), BOOK_ANCHORS_MAX);
        assert_eq!(st.book_anchors.last().unwrap().id, "b5");
        assert!(st.book_anchor("b0", "r").is_none(), "oldest book aged out");
        for i in 0..(BOOK_READS_MAX + 5) {
            st.remember_read(&format!("b{i}"), 100 + i as u64);
        }
        assert_eq!(st.book_reads.len(), BOOK_READS_MAX);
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
        let ids: Vec<_> = st.book_anchors.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a", "e"]);
        assert_eq!(st.note_anchors.len(), 1);
        assert_eq!(st.book_reads.len(), 1);
        assert_eq!(st.pages.len(), 1, "legacy memos load beside anchors");
        // Not a list at all: dropped without failing the file.
        let st =
            State::parse(r#"{"orientation":"portrait","light":0,"books":5,"notes":{}}"#).unwrap();
        assert!(st.book_anchors.is_empty() && st.note_anchors.is_empty());
        // Legacy memos are written back unchanged beside the anchors.
        let st = State {
            pages: vec![PageMemo {
                id: "i".into(),
                page: 4,
                orientation: Orientation::Landscape,
                preset: 2,
            }],
            ..State::default()
        };
        assert_eq!(State::parse(&st.to_json()), Some(st));
    }
}
