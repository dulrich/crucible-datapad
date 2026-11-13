//! `/mnt/us/datapad/config.json`: every field optional, unknown fields ignored, malformed → defaults.

use serde::Deserialize;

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
    /// powerd `state` poll cadence, seconds.
    pub power_poll_secs: u64,
    /// POSIX TZ string applied as `TZ` at startup (e.g. `"CST6"` for Mexico City, no DST). `None` keeps the
    /// process environment / `/etc/localtime`, which on the Kindle has been observed to yield UTC.
    pub tz: Option<String>,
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
}
