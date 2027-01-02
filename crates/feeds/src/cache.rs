//! Atomic per-feed file cache. Each key is stored as `<key>.json` holding the envelope
//! `{"fetchedAt":<unix secs>,"body":<raw JSON>}`, written via `<key>.json.tmp` + fsync + rename.

use serde::de::{DeserializeOwned, Deserializer, Error as _, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Device default cache directory.
pub const DEFAULT_DIR: &str = "/mnt/us/datapad/cache/";

#[derive(Debug)]
pub enum CacheError {
    BadKey(String),
    Io(std::io::Error),
    /// The stored file or body is not valid.
    Corrupt(String),
}

impl std::fmt::Display for CacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CacheError::BadKey(k) => write!(f, "bad cache key {k:?}"),
            CacheError::Io(e) => write!(f, "cache io: {e}"),
            CacheError::Corrupt(s) => write!(f, "cache corrupt: {s}"),
        }
    }
}

impl std::error::Error for CacheError {}

impl From<std::io::Error> for CacheError {
    fn from(e: std::io::Error) -> Self {
        CacheError::Io(e)
    }
}

/// A cached model plus when it was fetched.
#[derive(Debug, Clone, PartialEq)]
pub struct Cached<T> {
    pub value: T,
    /// Unix seconds when the body was fetched.
    pub fetched_at: u64,
    /// Seconds since `fetched_at` (0 if the clock went backwards).
    pub age_secs: u64,
}

impl<T> Cached<T> {
    /// Stale when strictly older than `max_age_secs` (age == max is still fresh).
    pub fn is_stale(&self, max_age_secs: u64) -> bool {
        is_stale(self.age_secs, max_age_secs)
    }
}

fn is_stale(age_secs: u64, max_age_secs: u64) -> bool {
    age_secs > max_age_secs
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Write `bytes` to `path` atomically: tmp sibling, fsync, rename, best-effort parent-directory fsync.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let mut f = File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// The stored `{fetchedAt, body}` envelope, decoded in one pass (object only; unknown fields ignored).
struct Envelope<T> {
    fetched_at: Option<u64>,
    body: Option<T>,
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Envelope<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: serde::Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Envelope<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a cache envelope object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Envelope<T>, A::Error> {
                let mut fetched_at = None;
                let mut body = None;
                while let Some(k) = m.next_key::<std::borrow::Cow<'de, str>>()? {
                    match &*k {
                        "fetchedAt" => {
                            if fetched_at.is_some() {
                                return Err(A::Error::duplicate_field("fetchedAt"));
                            }
                            fetched_at = Some(m.next_value::<u64>()?);
                        }
                        "body" => {
                            if body.is_some() {
                                return Err(A::Error::duplicate_field("body"));
                            }
                            body = Some(m.next_value::<T>()?);
                        }
                        _ => {
                            m.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(Envelope { fetched_at, body })
            }
        }
        d.deserialize_map(V(std::marker::PhantomData))
    }
}

/// Longest cache key (`[0-9A-Za-z_-]`, non-empty) accepted by [`Cache`].
pub const MAX_KEY_LEN: usize = 64;

pub struct Cache {
    dir: PathBuf,
    /// "Writes allowed" check (false once storage was handed to USB); `None` = always allowed.
    guard: Option<fn() -> bool>,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Cache {
        Cache {
            dir: dir.into(),
            guard: None,
        }
    }

    /// Refuse every write while `guard()` is false (the write fails with `PermissionDenied`).
    #[must_use]
    pub fn with_write_guard(mut self, guard: fn() -> bool) -> Cache {
        self.guard = Some(guard);
        self
    }

    /// Whether the guard (if any) currently allows writes.
    pub fn writes_allowed(&self) -> bool {
        self.guard.is_none_or(|g| g())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, key: &str) -> Result<PathBuf, CacheError> {
        let ok = !key.is_empty()
            && key.len() <= MAX_KEY_LEN
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(CacheError::BadKey(key.to_string()));
        }
        Ok(self.dir.join(format!("{key}.json")))
    }

    /// Store `raw_body` (must be valid JSON) with the current time.
    pub fn write(&self, key: &str, raw_body: &str) -> Result<(), CacheError> {
        self.write_at(key, raw_body, now_secs())
    }

    pub fn write_at(&self, key: &str, raw_body: &str, fetched_at: u64) -> Result<(), CacheError> {
        let real = self.path(key)?;
        if !self.writes_allowed() {
            return Err(CacheError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "writes suspended",
            )));
        }
        let body: Value =
            serde_json::from_str(raw_body).map_err(|e| CacheError::Corrupt(e.to_string()))?;
        let env = serde_json::json!({ "fetchedAt": fetched_at, "body": body });
        fs::create_dir_all(&self.dir)?;
        write_atomic(&real, env.to_string().as_bytes())?;
        Ok(())
    }

    /// Read and parse a cached model; `Ok(None)` when the key was never written.
    pub fn read<T: DeserializeOwned>(&self, key: &str) -> Result<Option<Cached<T>>, CacheError> {
        self.read_at(key, now_secs())
    }

    /// The cached model alone; `None` on a miss or any read or parse error.
    pub fn value<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.read(key).ok().flatten().map(|c| c.value)
    }

    pub fn read_at<T: DeserializeOwned>(
        &self,
        key: &str,
        now: u64,
    ) -> Result<Option<Cached<T>>, CacheError> {
        let p = self.path(key)?;
        let text = match fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let env: Envelope<T> =
            serde_json::from_str(&text).map_err(|e| CacheError::Corrupt(e.to_string()))?;
        let fetched_at = env
            .fetched_at
            .ok_or_else(|| CacheError::Corrupt("missing fetchedAt".into()))?;
        let value = env
            .body
            .ok_or_else(|| CacheError::Corrupt("missing body".into()))?;
        Ok(Some(Cached {
            value,
            fetched_at,
            age_secs: now.saturating_sub(fetched_at),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RateLimits;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("feeds-cache-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    const BODY: &str = r#"{"sources":[{"source":"a","extra":1}]}"#;

    #[test]
    fn round_trip_with_age() {
        let c = Cache::new(tmp("rt"));
        assert!(c.read_at::<RateLimits>("status", 0).unwrap().is_none());
        c.write_at("status", BODY, 1000).unwrap();
        let r = c.read_at::<RateLimits>("status", 1090).unwrap().unwrap();
        assert_eq!(r.value.sources[0].source, "a");
        assert_eq!((r.fetched_at, r.age_secs), (1000, 90));
        assert!(!c.dir().join("status.json.tmp").exists());
        // clock going backwards never underflows
        assert_eq!(
            c.read_at::<RateLimits>("status", 5)
                .unwrap()
                .unwrap()
                .age_secs,
            0
        );
    }

    #[test]
    fn write_guard_refuses_writes_and_creates_nothing() {
        let dir = tmp("guard");
        let c = Cache::new(dir.clone()).with_write_guard(|| false);
        assert!(matches!(c.write_at("k", "{}", 1), Err(CacheError::Io(_))));
        assert!(!dir.exists(), "no directory or file created");
        let c = Cache::new(dir.clone()).with_write_guard(|| true);
        c.write_at("k", "{}", 1).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftover_tmp_never_shadows() {
        let c = Cache::new(tmp("tmp"));
        c.write_at("status", BODY, 10).unwrap();
        fs::write(c.dir().join("status.json.tmp"), b"{ half written").unwrap();
        let r = c.read_at::<RateLimits>("status", 11).unwrap().unwrap();
        assert_eq!(r.fetched_at, 10);
        // a tmp with no real file reads as absent
        fs::write(c.dir().join("other.json.tmp"), b"{}").unwrap();
        assert!(c.read_at::<RateLimits>("other", 11).unwrap().is_none());
        // and a later write replaces the stale tmp
        c.write_at("status", BODY, 20).unwrap();
        assert_eq!(
            c.read_at::<RateLimits>("status", 21)
                .unwrap()
                .unwrap()
                .fetched_at,
            20
        );
    }

    #[test]
    fn staleness_boundary() {
        let c = Cache::new(tmp("stale"));
        c.write_at("status", BODY, 100).unwrap();
        let at = |now| c.read_at::<RateLimits>("status", now).unwrap().unwrap();
        assert!(!at(160).is_stale(60));
        assert!(at(161).is_stale(60));
    }

    #[test]
    fn rejects_bad_keys_and_bodies() {
        let c = Cache::new(tmp("bad"));
        for k in ["", "../x", "a/b", "a.b", "a b"] {
            assert!(
                matches!(c.write_at(k, "{}", 1), Err(CacheError::BadKey(_))),
                "{k}"
            );
        }
        assert!(matches!(
            c.write_at("k", "not json", 1),
            Err(CacheError::Corrupt(_))
        ));
        fs::create_dir_all(c.dir()).unwrap();
        fs::write(c.dir().join("k.json"), b"garbage").unwrap();
        assert!(matches!(
            c.read_at::<RateLimits>("k", 1),
            Err(CacheError::Corrupt(_))
        ));
    }

    fn raw(c: &Cache, key: &str, text: &str) {
        fs::create_dir_all(c.dir()).unwrap();
        fs::write(c.dir().join(format!("{key}.json")), text).unwrap();
    }

    #[test]
    fn envelope_decode_rules() {
        type O = Option<RateLimits>;
        let c = Cache::new(tmp("env"));
        let corrupt = |r: Result<Option<Cached<O>>, CacheError>, msg: Option<&str>| match r {
            Err(CacheError::Corrupt(m)) => msg.is_none_or(|x| x == m),
            _ => false,
        };
        raw(&c, "a", r#"{"fetchedAt":5}"#);
        assert!(corrupt(c.read_at("a", 6), Some("missing body")));
        raw(&c, "a", r#"{"fetchedAt":5,"body":null,"x":[1]}"#);
        let r = c.read_at::<O>("a", 6).unwrap().unwrap();
        assert_eq!((r.value.is_none(), r.fetched_at, r.age_secs), (true, 5, 1));
        raw(&c, "a", r#"{"body":null}"#);
        assert!(corrupt(c.read_at("a", 6), Some("missing fetchedAt")));
        raw(&c, "a", "[5,null]");
        assert!(corrupt(c.read_at("a", 6), None));
        for f in ["1.5", "-1", "\"5\""] {
            raw(&c, "a", &format!(r#"{{"fetchedAt":{f},"body":null}}"#));
            assert!(corrupt(c.read_at("a", 6), None), "{f}");
        }
        raw(&c, "a", r#"{"fetchedAt":5,"body":null}"#);
        assert!(matches!(
            c.read_at::<RateLimits>("a", 6),
            Err(CacheError::Corrupt(_))
        ));
    }
}
