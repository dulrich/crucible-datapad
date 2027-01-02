//! The optional `tunnel` block of `config.json`: WireGuard to the feed servers. A block that is
//! there but not usable is its own state ([`TunnelMode::Bad`]), never "no tunnel": the bearer token
//! must not leave the device in the clear because of a typo.

use std::fmt;
use std::net::Ipv4Addr;
use std::ops::Deref;

use serde_json::Value;
use tunnel::Key;

/// What `config.json` says about the tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelMode {
    /// No `tunnel` key: plain HTTP.
    Off,
    /// A `tunnel` key that cannot be used: every feed call is refused.
    Bad,
    /// Every feed call goes through the tunnel or is refused.
    On(TunnelSettings),
}

/// A [`tunnel::Config`] (read through `Deref`) and the one thing it does not know: the subnet.
#[derive(Clone, PartialEq, Eq)]
pub struct TunnelSettings {
    config: tunnel::Config,
    /// With the config's `address` it defines the tunnel subnet.
    pub prefix: u8,
}

impl Deref for TunnelSettings {
    type Target = tunnel::Config;
    fn deref(&self) -> &tunnel::Config {
        &self.config
    }
}

/// Names the keys, which [`tunnel::Config`] leaves out; [`Key`] hides what they hold.
impl fmt::Debug for TunnelSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelSettings")
            .field("config", &self.config)
            .field("prefix", &self.prefix)
            .field("private", &self.private)
            .field("preshared", &self.preshared)
            .finish()
    }
}

impl TunnelSettings {
    /// Whether `ip` is in the tunnel subnet.
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let differing = u32::from(ip) ^ u32::from(self.address);
        differing.leading_zeros() >= u32::from(self.prefix)
    }
}

const FIELDS: [&str; 5] = [
    "endpoint",
    "server_public_key",
    "address",
    "private_key_file",
    "preshared_key_file",
];

/// Resolve the block; `None` = the key is absent. The key files are read here, once per launch.
/// Messages never repeat a value that could be a key pasted into the wrong field.
pub fn resolve(block: Option<&Value>, warnings: &mut Vec<String>) -> TunnelMode {
    let Some(v) = block else {
        return TunnelMode::Off;
    };
    match parse(v) {
        Ok(s) => TunnelMode::On(s),
        Err(e) => {
            warnings.push(format!("tunnel: {e}; every feed call is refused"));
            TunnelMode::Bad
        }
    }
}

fn parse(v: &Value) -> Result<TunnelSettings, String> {
    let m = v.as_object().ok_or("not an object")?;
    if let Some(k) = m.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(match tunnel::parse_key(k) {
            Some(_) => "unknown field (its name is a key)".into(),
            None => format!("unknown field {k:?}"),
        });
    }
    let text = |k: &str| match m.get(k) {
        None => Err(format!("{k} is missing")),
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(format!("{k} is not a string")),
    };
    let endpoint = text("endpoint")?
        .parse()
        .map_err(|_| "endpoint is not \"A.B.C.D:PORT\"")?;
    let server_public = tunnel::parse_key(text("server_public_key")?)
        .ok_or("server_public_key is not a base64 key")?;
    let (address, prefix) = text("address")?
        .split_once('/')
        .and_then(|(a, p)| Some((a.parse().ok()?, p.parse().ok()?)))
        .ok_or("address is not \"A.B.C.D/NN\"")?;
    if !(1..=30).contains(&prefix) {
        return Err(format!(
            "address prefix /{prefix} is not in 1..=30 (it defines the tunnel subnet)"
        ));
    }
    let config = tunnel::Config {
        endpoint,
        server_public,
        address,
        private: key_file("private_key_file", text("private_key_file")?)?,
        preshared: match m.contains_key("preshared_key_file") {
            true => Some(key_file("preshared_key_file", text("preshared_key_file")?)?),
            false => None,
        },
        mtu: tunnel::DEFAULT_MTU,
    };
    Ok(TunnelSettings { config, prefix })
}

fn key_file(field: &str, path: &str) -> Result<Key, String> {
    // The absolute-path rule also catches most of a key pasted here, which must not be logged.
    if !path.starts_with('/') || tunnel::parse_key(path).is_some() {
        return Err(format!("{field} is not an absolute path"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{field}: read {path}: {e}"))?;
    let key = tunnel::parse_key(&text).ok_or(format!("{field}: {path} holds no base64 key"))?;
    Ok(Key(key))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::Config;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// `key` as `wg genkey` writes it.
    pub fn base64(key: &[u8; 32]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in key.chunks(3) {
            let n = (0..3).fold(0, |n, i| n << 8 | u32::from(*c.get(i).unwrap_or(&0)));
            for i in 0..=c.len() {
                s.push(char::from(A[(n >> (18 - 6 * i)) as usize & 63]));
            }
        }
        s + "="
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-tuncfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn good(d: &Path) -> Value {
        std::fs::write(d.join("private"), base64(&[7; 32]) + "\n").unwrap();
        std::fs::write(d.join("psk"), base64(&[9; 32]) + "\n").unwrap();
        json!({
            "endpoint": "192.0.2.1:51820",
            "server_public_key": base64(&[5; 32]),
            "address": "198.51.100.2/24",
            "private_key_file": d.join("private"),
            "preshared_key_file": d.join("psk"),
        })
    }

    fn load(block: &Value) -> Config {
        let text = json!({
            "tunnel": block, "refresh_secs": 600, "tz": "CST6",
            "reading": { "url": "http://198.51.100.1:4791", "token": "t" },
        });
        let (c, e) = Config::parse(&text.to_string());
        assert_eq!(e, None);
        c
    }

    #[test]
    fn a_valid_block_resolves_and_hides_its_keys() {
        let d = tmp("good");
        let mut block = good(&d);
        let c = load(&block);
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        let TunnelMode::On(s) = &c.tunnel else {
            panic!("{:?}", c.tunnel)
        };
        assert_eq!(s.endpoint, "192.0.2.1:51820".parse().unwrap());
        assert_eq!((s.server_public, s.private.0), ([5; 32], [7; 32]));
        assert_eq!(s.preshared, Some(Key([9; 32])));
        assert!(s.contains(Ipv4Addr::new(198, 51, 100, 200)));
        assert!(!s.contains(Ipv4Addr::new(198, 51, 101, 1)));
        assert!(!s.contains(Ipv4Addr::new(192, 0, 2, 1)));
        let shown = format!("{c:?}");
        assert!(shown.contains("private: Key(..)"), "{shown}");
        assert!(shown.contains("preshared: Some(Key(..))"), "{shown}");

        block.as_object_mut().unwrap().remove("preshared_key_file");
        let TunnelMode::On(s) = load(&block).tunnel else {
            panic!("a missing field means no preshared key")
        };
        assert_eq!(s.preshared, None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_absent_block_changes_nothing() {
        let c = Config::parse(r#"{"refresh_secs":600}"#).0;
        let plain = Config {
            refresh_secs: 600,
            ..Config::default()
        };
        assert_eq!((&c.tunnel, &c), (&TunnelMode::Off, &plain));
    }

    #[test]
    fn a_bad_block_of_any_kind_is_bad_and_keeps_every_other_setting() {
        let d = tmp("bad");
        let block = good(&d);
        let secret = base64(&[7; 32]);
        std::fs::write(d.join("garbage"), "not-a-key-but-private").unwrap();
        let mut cases = vec![
            Value::Null,
            json!(false),
            json!(7),
            json!(secret),
            json!([]),
            json!({}),
            json!({ &secret: 1 }),
        ];
        let with = |k: &str, v: Value| {
            let mut b = block.clone();
            b[k] = v;
            b
        };
        for (k, v) in [
            ("preshared_key_fil", json!(d.join("psk"))), // unknown field
            ("endpoint", json!("hub.example:51820")),
            ("endpoint", json!("192.0.2.1")),
            ("server_public_key", json!("AAAA")),
            ("address", json!("198.51.100.2")),
            ("address", json!("198.51.100.2/0")),
            ("address", json!("198.51.100.2/32")),
            ("private_key_file", json!(d.join("missing"))),
            ("private_key_file", json!(d.join("garbage"))),
            ("private_key_file", json!(secret)),
            ("private_key_file", json!(7)),
            ("preshared_key_file", json!(d.join("missing"))),
            ("preshared_key_file", json!(d.join("garbage"))),
            ("preshared_key_file", Value::Null),
        ] {
            cases.push(with(k, v));
        }
        for k in &FIELDS[..4] {
            let mut b = block.clone();
            b.as_object_mut().unwrap().remove(*k);
            cases.push(b);
        }
        for b in cases {
            let c = load(&b);
            assert_eq!(c.tunnel, TunnelMode::Bad, "{b}");
            assert_eq!(c.warnings.len(), 1, "{b}");
            let w = &c.warnings[0];
            assert!(w.starts_with("tunnel: "), "{w}");
            assert!(!w.contains(&secret) && !w.contains("but-private"), "{w}");
            assert_eq!((c.refresh_secs, c.tz.as_deref()), (600, Some("CST6")));
            assert_eq!(c.reading.token.as_deref(), Some("t"));
        }
        let w = load(&with("private_key_file", json!(d.join("missing")))).warnings;
        assert!(w[0].contains("missing: No such file"), "{w:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
