//! Exporter-internal helpers shared by more than one module: the file stamp, FNV-1a, percent
//! decoding and the byte-capped LRU.

use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;

/// File size + modification time: the change test for notes, their image files and books.
pub type Stamp = (u64, std::time::SystemTime);

/// The stamp of the file at `p`; `None` when it is missing or has no modification time.
pub fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The standard FNV-1a 64 offset basis.
pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64 of `data`, continuing from `seed` (start from [`FNV_OFFSET`] or a previous hash).
pub fn fnv1a(seed: u64, data: &[u8]) -> u64 {
    let mut h = seed;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Percent-decoding core. `hex` reads the escape at byte `i` of `s` (`b[i] == b'%'`). Strict:
/// a failed escape ends the decode (`None`). Lax: a failed escape, or a `%` with fewer than two
/// bytes after it, stays literal. Each public decoder passes the hex reader its caller always used.
fn decode_bytes(s: &str, strict: bool, hex: impl Fn(&str, usize) -> Option<u8>) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && (strict || i + 2 < b.len()) {
            match hex(s, i) {
                Some(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                None if strict => return None,
                None => {}
            }
        }
        out.push(b[i]);
        i += 1;
    }
    Some(out)
}

/// `u8::from_str_radix` over the two bytes after `i` (a non-boundary slice is `None`).
fn radix_pair(s: &str, i: usize) -> Option<u8> {
    u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()
}

/// Strict decode (annotator URL segments): `None` on a malformed escape or invalid UTF-8.
pub fn percent_decode_strict(s: &str) -> Option<String> {
    String::from_utf8(decode_bytes(s, true, radix_pair)?).ok()
}

/// Lax decode (EPUB hrefs): a malformed escape stays literal (two hex digits only), invalid
/// UTF-8 becomes U+FFFD.
pub fn percent_decode_lossy(s: &str) -> String {
    let b = s.as_bytes();
    let digit = |c: u8| (c as char).to_digit(16);
    let out = decode_bytes(s, false, |_, i| {
        let (h, l) = (digit(b[i + 1])?, digit(b[i + 2])?);
        Some((h * 16 + l) as u8)
    })
    .unwrap_or_default();
    String::from_utf8_lossy(&out).into_owned()
}

/// Lax decode (markdown image paths): a malformed escape stays literal, invalid UTF-8 returns
/// the input unchanged.
pub fn percent_decode_or_raw(s: &str) -> String {
    let out = decode_bytes(s, false, radix_pair).unwrap_or_default();
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// What a cached value counts toward the byte cap.
pub trait Weigh {
    fn weight(&self) -> usize;
}

impl Weigh for Vec<u8> {
    fn weight(&self) -> usize {
        self.len()
    }
}

/// Byte-capped LRU: the summed [`Weigh::weight`] of the values stays within `cap`, evicting the
/// least recently used first. Values are owned here only: eviction frees them.
#[derive(Debug)]
pub struct ByteLru<K, V> {
    cap: usize,
    bytes: usize,
    tick: u64,
    map: HashMap<K, (V, u64)>,
}

impl<K: Eq + Hash + Clone, V: Weigh + Clone> ByteLru<K, V> {
    pub fn new(cap: usize) -> Self {
        ByteLru {
            cap,
            bytes: 0,
            tick: 0,
            map: HashMap::new(),
        }
    }

    /// Resident bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    /// A copy of the cached value, marking the entry most recently used.
    pub fn get(&mut self, k: &K) -> Option<V> {
        self.tick += 1;
        let t = self.tick;
        self.map.get_mut(k).map(|(v, used)| {
            *used = t;
            v.clone()
        })
    }

    /// Inserts, evicting least recently used entries until the total fits the cap. A value
    /// larger than the cap is not kept.
    pub fn insert(&mut self, k: K, v: V) {
        let w = v.weight();
        if w > self.cap {
            return;
        }
        if let Some((old, _)) = self.map.remove(&k) {
            self.bytes -= old.weight();
        }
        while self.bytes + w > self.cap {
            let Some(lru) = self
                .map
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _)) = self.map.remove(&lru) {
                self.bytes -= old.weight();
            }
        }
        self.tick += 1;
        self.bytes += w;
        self.map.insert(k, (v, self.tick));
    }

    /// Drops every entry whose key fails `keep`.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let mut freed = 0;
        self.map.retain(|k, (v, _)| {
            let kept = keep(k);
            if !kept {
                freed += v.weight();
            }
            kept
        });
        self.bytes -= freed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoders_keep_each_callers_result() {
        assert_eq!(percent_decode_strict("a%20b"), Some("a b".into()));
        assert_eq!(percent_decode_strict("a%2"), None);
        assert_eq!(percent_decode_strict("a%zzb"), None);
        assert_eq!(percent_decode_lossy("a%2"), "a%2");
        assert_eq!(percent_decode_lossy("a%zzb%41"), "a%zzbA");
        assert_eq!(percent_decode_lossy("%ff"), "\u{fffd}");
        assert_eq!(percent_decode_or_raw("%ff"), "%ff");
        assert_eq!(percent_decode_or_raw("x%20y"), "x y");
    }

    #[test]
    fn fnv1a_matches_the_reference_vector() {
        assert_eq!(fnv1a(FNV_OFFSET, b""), FNV_OFFSET);
        assert_eq!(fnv1a(FNV_OFFSET, b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
