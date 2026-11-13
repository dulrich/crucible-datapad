//! `/mnt/us/datapad/config.json`: every field optional, unknown fields ignored, malformed → defaults.

use std::path::Path;

use screen::{Orientation, UpdateMode, Waveform};
use serde::Deserialize;
use ui::UnsupportedGlyphs;

pub const DEFAULT_PATH: &str = "/mnt/us/datapad/config.json";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reading {
    /// Exporter base URL (no default); `<url>/reading/index.json` and `<url>/reading/<id>.json`.
    pub url: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    pub weather_url: String,
    pub rate_limits_url: String,
    /// `?from=<today>&to=<today>` is appended.
    pub daily_url: String,
    pub status_url: String,
    pub reading: Reading,
    /// Feed refresh cadence, seconds.
    pub refresh_secs: u64,
    /// GC16 full refresh after this many DU partials.
    pub full_refresh_every: u32,
    /// Accepted and ignored: the powerd `state` poll was removed (the power key is read from event0).
    pub power_poll_secs: u64,
    /// POSIX TZ string applied as `TZ` at startup (e.g. `"CST6"` for Mexico City, no DST). `None` keeps the
    /// process environment / `/etc/localtime`, which on the Kindle has been observed to yield UTC.
    pub tz: Option<String>,
    /// `flIntensity` of the Moon / Contrast / Sun segments, clamped to `0..=flMaxIntensity` at start.
    pub light_levels: [u8; 3],
    pub waveforms: Waveforms,
    /// `"strip"` (default) or `"keep"` (case-insensitive): characters the font cannot draw are
    /// removed from drawn text, or left to render as the missing-glyph box. See [`Config::unsupported_glyphs_policy`].
    pub unsupported_glyphs: String,
    /// Index items prefetched after each refresh (clamped `0..=50`).
    pub prefetch_top: usize,
    /// Seconds a network window stays open waiting for more jobs (clamped `0..=120`).
    pub net_linger_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            weather_url: "http://192.0.2.10:4770/api/forecast/summary".into(),
            rate_limits_url: "http://192.0.2.10:4710/api/rate-limits/current".into(),
            daily_url: "http://192.0.2.10:4710/api/daily".into(),
            status_url: "http://192.0.2.10:4730/api/status".into(),
            reading: Reading::default(),
            refresh_secs: 1800,
            full_refresh_every: 10,
            power_poll_secs: 5,
            tz: None,
            light_levels: [0, 4, 8],
            waveforms: Waveforms::default(),
            unsupported_glyphs: "strip".into(),
            prefetch_top: 10,
            net_linger_secs: 20,
        }
    }
}

impl Config {
    /// Parse `text`; on error return defaults plus the error message (the caller logs it).
    pub fn parse(text: &str) -> (Config, Option<String>) {
        match serde_json::from_str::<Config>(text) {
            Ok(mut c) => {
                c.full_refresh_every = c.full_refresh_every.max(1);
                c.refresh_secs = c.refresh_secs.max(60);
                c.power_poll_secs = c.power_poll_secs.max(1);
                c.prefetch_top = c.prefetch_top.min(50);
                c.net_linger_secs = c.net_linger_secs.min(120);
                (c, None)
            }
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

    /// Resolved `unsupported_glyphs`; an unknown value falls back to `Strip` with a message to log.
    pub fn unsupported_glyphs_policy(&self) -> (UnsupportedGlyphs, Option<String>) {
        match self.unsupported_glyphs.trim().to_ascii_lowercase().as_str() {
            "strip" => (UnsupportedGlyphs::Strip, None),
            "keep" => (UnsupportedGlyphs::Keep, None),
            v => (
                UnsupportedGlyphs::Strip,
                Some(format!("unsupported_glyphs: unknown {v:?}, using strip")),
            ),
        }
    }

    /// Cached feeds older than this are Stale.
    pub fn stale_after(&self) -> u64 {
        self.refresh_secs * 2
    }

    pub fn reading_base(&self) -> Option<&str> {
        self.reading
            .url
            .as_deref()
            .map(|u| u.trim_end_matches('/'))
            .filter(|u| !u.is_empty())
    }
}

/// Per-change EPDC waveform names (case-insensitive, see [`parse_waveform`]).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Waveforms {
    /// View changes (and every `page_full_every`-th page turn). Defaults (REAGL, REAGL turns, partial nav)
    /// were chosen on the device: `references/kindle-pw3-qol-1b-acceptance-2026-11-13.md`.
    pub nav: String,
    pub page_turn: String,
    pub page_full_every: u32,
    /// Touch-down highlight.
    pub highlight: String,
    /// Minute clock partials.
    pub clock: String,
    /// Nav redraws (view change, refresh landed, item open): `partial` (default) or `full`.
    pub nav_mode: String,
    /// Under `partial`, every Nth nav redraw is a GC16 full (clamped to >= 1).
    pub nav_full_every: u32,
}

impl Default for Waveforms {
    fn default() -> Self {
        Waveforms {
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

/// Resolved [`Waveforms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wf {
    pub nav: Waveform,
    pub page_turn: Waveform,
    pub page_full_every: u32,
    pub highlight: Waveform,
    pub clock: Waveform,
    pub nav_mode: NavMode,
    pub nav_full_every: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Full,
    Partial,
}

/// Nav redraw policy: which waveform and update mode the next nav redraw uses.
#[derive(Debug)]
pub struct NavPolicy {
    wf: Waveform,
    mode: NavMode,
    every: u32,
    n: u32,
}

impl NavPolicy {
    pub fn new(wf: &Wf) -> NavPolicy {
        NavPolicy {
            wf: wf.nav,
            mode: wf.nav_mode,
            every: wf.nav_full_every.max(1),
            n: 0,
        }
    }

    /// The waveform and mode of the next nav redraw. Only nav-classified redraws call this.
    pub fn next(&mut self) -> (Waveform, UpdateMode) {
        if self.mode == NavMode::Full {
            return (self.wf, UpdateMode::Full);
        }
        self.n += 1;
        if self.n >= self.every {
            self.n = 0;
            (Waveform::Gc16, UpdateMode::Full)
        } else {
            (self.wf, UpdateMode::Partial)
        }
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

impl Waveforms {
    /// Resolve the names; each unknown one falls back to its default and yields a message to log.
    pub fn resolve(&self) -> (Wf, Vec<String>) {
        let d = Waveforms::default();
        let mut errs = Vec::new();
        let mut one = |key: &str, v: &str, def: &str| {
            parse_waveform(v).unwrap_or_else(|| {
                errs.push(format!("waveforms.{key}: unknown {v:?}, using {def}"));
                parse_waveform(def).unwrap_or(Waveform::Gc16)
            })
        };
        let wf = Wf {
            nav: one("nav", &self.nav, &d.nav),
            page_turn: one("page_turn", &self.page_turn, &d.page_turn),
            page_full_every: self.page_full_every.max(1),
            highlight: one("highlight", &self.highlight, &d.highlight),
            clock: one("clock", &self.clock, &d.clock),
            nav_mode: match self.nav_mode.trim().to_ascii_lowercase().as_str() {
                "full" => NavMode::Full,
                "partial" => NavMode::Partial,
                v => {
                    errs.push(format!("waveforms.nav_mode: unknown {v:?}, using full"));
                    NavMode::Full
                }
            },
            nav_full_every: self.nav_full_every.max(1),
        };
        (wf, errs)
    }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub orientation: Orientation,
    pub light: u8,
}

impl Default for State {
    fn default() -> Self {
        State {
            orientation: Orientation::Portrait,
            light: 0,
        }
    }
}

#[derive(Deserialize)]
struct StateFile {
    orientation: String,
    light: u8,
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
        })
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

    pub fn to_json(self) -> String {
        let o = match self.orientation {
            Orientation::Portrait => "portrait",
            Orientation::Landscape => "landscape",
        };
        format!("{{\"orientation\":\"{o}\",\"light\":{}}}\n", self.light)
    }

    /// Atomic save (tmp + fsync + rename).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::sysops::write_atomic(path, self.to_json().as_bytes())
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
        let pol = |t: &str| Config::parse(t).0.unsupported_glyphs_policy();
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
        assert_eq!(c.stale_after(), 1200);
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
        let (wf, errs) = c.waveforms.resolve();
        assert!(errs.is_empty());
        assert_eq!(
            wf,
            Wf {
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
        let wf = |j: &str| Config::parse(j).0.waveforms.resolve();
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
    fn nav_policy_sequences() {
        let mut wf = Waveforms::default().resolve().0;
        wf.nav = Waveform::Reagl;
        wf.nav_mode = NavMode::Full;
        let mut p = NavPolicy::new(&wf);
        for _ in 0..7 {
            assert_eq!(p.next(), (Waveform::Reagl, UpdateMode::Full));
        }
        wf.nav_mode = NavMode::Partial;
        wf.nav_full_every = 3;
        let mut p = NavPolicy::new(&wf);
        let part = (Waveform::Reagl, UpdateMode::Partial);
        let full = (Waveform::Gc16, UpdateMode::Full);
        let got: Vec<_> = (0..7).map(|_| p.next()).collect();
        assert_eq!(got, vec![part, part, full, part, part, full, part]);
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
        let (wf, errs) = c.waveforms.resolve();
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
        };
        st.save(&p).unwrap();
        assert_eq!(State::load(&p), (st, None));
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
}
