//! WireGuard initiator (Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s): handshake + transport crypto.
//! Input from the network is length-checked before any slice; what does not verify is `None`
//! and changes no state. No type here implements `Debug`: most of them hold keys.
use blake2::digest::{consts::U16, Digest, Mac};
use blake2::{Blake2s256, Blake2sMac};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, XChaCha20Poly1305};
use std::io::{self, Read};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};

pub(crate) type Key = [u8; 32];

/// Session limits from the WireGuard protocol; fields only so that tests can shorten them.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Start a new handshake once the session is this old...
    pub rekey_age: Duration,
    /// ...and never send or accept with one this old.
    pub reject_age: Duration,
    pub rekey_messages: u64,
    pub reject_messages: u64,
    /// First handshake retry; doubles up to the protocol's 5 s.
    pub retry: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            rekey_age: Duration::from_secs(120),
            reject_age: Duration::from_secs(180),
            rekey_messages: 1 << 60,
            reject_messages: u64::MAX - (1 << 13),
            // the protocol waits 5 s from the start; 1.5 s suits a short radio window
            retry: Duration::from_millis(1500),
        }
    }
}

pub(crate) fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

pub(crate) fn hash(parts: &[&[u8]]) -> Key {
    let mut h = Blake2s256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// `key` is always 16 or 32 bytes, both valid for BLAKE2s.
pub(crate) fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut m = <Blake2sMac<U16> as blake2::digest::KeyInit>::new_from_slice(key)
        .expect("BLAKE2s key length");
    for p in parts {
        Mac::update(&mut m, p);
    }
    m.finalize().into_bytes().into()
}

fn hmac(key: &Key, parts: &[&[u8]]) -> Key {
    let (mut i, mut o) = ([0x36u8; 64], [0x5cu8; 64]);
    for (n, k) in key.iter().enumerate() {
        i[n] ^= k;
        o[n] ^= k;
    }
    let mut v: Vec<&[u8]> = vec![&i];
    v.extend(parts);
    hash(&[&o, &hash(&v)])
}

pub(crate) fn kdf3(ck: &Key, input: &[u8]) -> (Key, Key, Key) {
    let t0 = hmac(ck, &[input]);
    let t1 = hmac(&t0, &[&[1]]);
    let t2 = hmac(&t0, &[&t1, &[2]]);
    let t3 = hmac(&t0, &[&t2, &[3]]);
    (t1, t2, t3)
}

fn nonce(n: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_le_bytes());
    b
}

/// AEAD for the handshake fields; each key seals exactly one message.
pub(crate) fn seal(k: &Key, aad: &[u8], msg: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(k.into())
        .encrypt(&nonce(0).into(), Payload { msg, aad })
        .expect("a handshake field is far below the AEAD length limit")
}

pub(crate) fn open(k: &Key, aad: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    ChaCha20Poly1305::new(k.into())
        .decrypt(&nonce(0).into(), Payload { msg, aad })
        .ok()
}

/// X25519; `None` for a low-order peer key, whose shared secret would be all zero.
pub(crate) fn dh(secret: &StaticSecret, public: &PublicKey) -> Option<Key> {
    let s = secret.diffie_hellman(public);
    s.was_contributory().then(|| s.to_bytes())
}

/// The chaining key and hash both sides start from.
pub(crate) fn start(server: &PublicKey) -> (Key, Key) {
    let ck = hash(&[b"Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s"]);
    let h = hash(&[&ck, b"WireGuard v1 zx2c4 Jason@zx2c4.com"]);
    (ck, hash(&[&h, server.as_bytes()]))
}

/// TAI64N timestamps that only ever increase, also when the system clock steps back: the server
/// refuses a handshake whose timestamp is not newer than the last one.
#[derive(Default)]
pub(crate) struct Clock {
    last: [u8; 12],
}

impl Clock {
    pub fn next(&mut self, now: SystemTime) -> [u8; 12] {
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut ts = [0u8; 12];
        ts[..8].copy_from_slice(&(now.as_secs() + 0x4000_0000_0000_000a).to_be_bytes());
        ts[8..].copy_from_slice(&now.subsec_nanos().to_be_bytes());
        if ts <= self.last {
            ts = self.last;
            for b in ts.iter_mut().rev() {
                *b = b.wrapping_add(1);
                if *b != 0 {
                    break;
                }
            }
        }
        self.last = ts;
        ts
    }
}

pub(crate) struct Peer {
    pub secret: StaticSecret,
    pub public: PublicKey,
    pub server: PublicKey,
    /// All zero when there is none, as the protocol defines it.
    pub psk: Key,
}

pub(crate) struct Handshake {
    idx: u32,
    eph: StaticSecret,
    ck: Key,
    h: Key,
    mac1: [u8; 16],
}

pub(crate) struct Session {
    tx_key: ChaCha20Poly1305,
    rx_key: ChaCha20Poly1305,
    pub idx: u32,
    peer_idx: u32,
    /// Next counter to send with; it only grows, so a nonce is never used twice.
    pub tx_n: u64,
    rx_top: u64,
    /// Bit `i` = counter `rx_top - i` was accepted.
    rx_seen: u64,
    pub born: Instant,
}

/// Message 1. `cookie` = the last cookie the server sent (it was under load).
/// `Ok(None)` = the server's public key is not usable.
pub(crate) fn initiate(
    p: &Peer,
    cookie: Option<&[u8; 16]>,
    timestamp: &[u8; 12],
) -> io::Result<Option<(Vec<u8>, Handshake)>> {
    let eph = StaticSecret::from(random::<32>()?);
    let idx = u32::from_le_bytes(random()?);
    Ok(message1(p, cookie, timestamp, eph, idx))
}

fn message1(
    p: &Peer,
    cookie: Option<&[u8; 16]>,
    timestamp: &[u8; 12],
    eph: StaticSecret,
    idx: u32,
) -> Option<(Vec<u8>, Handshake)> {
    let epub = PublicKey::from(&eph);
    let (ck, h) = start(&p.server);
    let h = hash(&[&h, epub.as_bytes()]);
    let ck = kdf3(&ck, epub.as_bytes()).0;
    let (ck, k, _) = kdf3(&ck, &dh(&eph, &p.server)?);
    let es = seal(&k, &h, p.public.as_bytes());
    let h = hash(&[&h, &es]);
    let (ck, k, _) = kdf3(&ck, &dh(&p.secret, &p.server)?);
    let et = seal(&k, &h, timestamp);
    let h = hash(&[&h, &et]);
    let mut m = vec![1, 0, 0, 0];
    m.extend(idx.to_le_bytes());
    m.extend(epub.as_bytes());
    m.extend(&es);
    m.extend(&et);
    let mac1 = mac(&hash(&[b"mac1----", p.server.as_bytes()]), &[&m]);
    m.extend(mac1);
    let mac2 = cookie.map_or([0; 16], |c| mac(c, &[&m]));
    m.extend(mac2);
    let hs = Handshake {
        idx,
        eph,
        ck,
        h,
        mac1,
    };
    Some((m, hs))
}

impl Handshake {
    /// Message 2 -> transport keys.
    pub fn finish(&self, p: &Peer, m: &[u8]) -> Option<Session> {
        if m.len() != 92 || m[..4] != [2, 0, 0, 0] || m[8..12] != self.idx.to_le_bytes() {
            return None;
        }
        let mac1 = mac(&hash(&[b"mac1----", p.public.as_bytes()]), &[&m[..60]]);
        if mac1 != m[60..76] {
            return None;
        }
        let er: [u8; 32] = m[12..44].try_into().ok()?;
        let er_pub = PublicKey::from(er);
        let h = hash(&[&self.h, &er]);
        let ck = kdf3(&self.ck, &er).0;
        let ck = kdf3(&ck, &dh(&self.eph, &er_pub)?).0;
        let ck = kdf3(&ck, &dh(&p.secret, &er_pub)?).0;
        let (ck, t, k) = kdf3(&ck, &p.psk);
        let h = hash(&[&h, &t]);
        open(&k, &h, &m[44..60])?;
        let (tx, rx, _) = kdf3(&ck, &[]);
        let peer_idx = u32::from_le_bytes(m[4..8].try_into().ok()?);
        Some(Session::new(&tx, &rx, self.idx, peer_idx))
    }

    /// Cookie reply (type 3): the server is under load and wants message 1 again, with mac2.
    pub fn cookie(&self, p: &Peer, m: &[u8]) -> Option<[u8; 16]> {
        if m.len() != 64 || m[..4] != [3, 0, 0, 0] || m[4..8] != self.idx.to_le_bytes() {
            return None;
        }
        let k = hash(&[b"cookie--", p.server.as_bytes()]);
        let n: [u8; 24] = m[8..32].try_into().ok()?;
        let sealed = Payload {
            msg: &m[32..],
            aad: &self.mac1,
        };
        XChaCha20Poly1305::new((&k).into())
            .decrypt(&n.into(), sealed)
            .ok()?
            .try_into()
            .ok()
    }
}

impl Session {
    pub fn new(tx: &Key, rx: &Key, idx: u32, peer_idx: u32) -> Session {
        Session {
            tx_key: ChaCha20Poly1305::new(tx.into()),
            rx_key: ChaCha20Poly1305::new(rx.into()),
            idx,
            peer_idx,
            tx_n: 0,
            rx_top: 0,
            rx_seen: 0,
            born: Instant::now(),
        }
    }

    pub fn expired(&self, l: &Limits) -> bool {
        self.born.elapsed() >= l.reject_age || self.tx_n >= l.reject_messages
    }

    pub fn wants_rekey(&self, l: &Limits) -> bool {
        self.born.elapsed() >= l.rekey_age || self.tx_n >= l.rekey_messages
    }

    /// Encrypt one inner packet (empty = keepalive), padded to 16 bytes but never past `mtu`.
    pub fn seal(&mut self, ip: &[u8], mtu: usize) -> Option<Vec<u8>> {
        let padded = ip.len().next_multiple_of(16).min(mtu).max(ip.len());
        let mut pt = ip.to_vec();
        pt.resize(padded, 0);
        let n = self.tx_n;
        self.tx_n = n.checked_add(1)?;
        let sealed = self.tx_key.encrypt(&nonce(n).into(), pt.as_slice()).ok()?;
        let mut m = Vec::with_capacity(16 + sealed.len());
        m.extend([4, 0, 0, 0]);
        m.extend(self.peer_idx.to_le_bytes());
        m.extend(n.to_le_bytes());
        m.extend(sealed);
        Some(m)
    }

    /// A transport packet -> the inner IPv4 packet (`Some(empty)` = keepalive).
    pub fn open(&mut self, m: &[u8], l: &Limits) -> Option<Vec<u8>> {
        if m.len() < 32 || m[..4] != [4, 0, 0, 0] || m[4..8] != self.idx.to_le_bytes() {
            return None;
        }
        let n = u64::from_le_bytes(m[8..16].try_into().ok()?);
        if n >= l.reject_messages {
            return None;
        }
        let old = self.rx_top.saturating_sub(n);
        if n <= self.rx_top && (old >= 64 || self.rx_seen >> old & 1 == 1) {
            return None; // replayed or too old
        }
        let mut pt = self.rx_key.decrypt(&nonce(n).into(), &m[16..]).ok()?;
        // authentic from here on: only now may the window move
        if n > self.rx_top {
            let shift = (n - self.rx_top).min(64) as u32;
            self.rx_seen = self.rx_seen.checked_shl(shift).unwrap_or(0);
            self.rx_top = n;
        }
        self.rx_seen |= 1 << (self.rx_top - n);
        if pt.is_empty() {
            return Some(pt);
        }
        if pt.len() < 20 || pt[0] >> 4 != 4 {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([pt[2], pt[3]]));
        if len < 20 || len > pt.len() {
            return None;
        }
        pt.truncate(len);
        Some(pt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Session, Session) {
        let (a, b) = ([1; 32], [2; 32]);
        (Session::new(&a, &b, 1, 2), Session::new(&b, &a, 2, 1))
    }

    fn packet(tag: u8) -> Vec<u8> {
        let mut p = vec![0u8; 21];
        (p[0], p[3], p[20]) = (0x45, 21, tag);
        p
    }

    #[test]
    fn replayed_reordered_and_too_old_packets() {
        let l = Limits::default();
        let (mut tx, mut rx) = pair();
        let m: Vec<_> = (0..200)
            .map(|i| tx.seal(&packet(i), 1280).unwrap())
            .collect();
        for i in [0usize, 2, 1, 70, 69, 7] {
            assert_eq!(rx.open(&m[i], &l), Some(packet(i as u8)), "{i} is new");
            assert_eq!(rx.open(&m[i], &l), None, "{i} is a replay");
        }
        assert_eq!(rx.open(&m[6], &l), None, "64 behind the newest");
        assert!(rx.open(&m[199], &l).is_some());
        assert_eq!(rx.open(&m[70], &l), None, "replay behind a large jump");
        assert!(rx.open(&m[136], &l).is_some());
    }

    #[test]
    fn a_forged_packet_changes_no_state() {
        let l = Limits::default();
        let (mut tx, mut rx) = pair();
        let good = tx.seal(&packet(1), 1280).unwrap();
        let mut forged = good.clone();
        forged[8..16].copy_from_slice(&5000u64.to_le_bytes()); // would move the window
        assert!(rx.open(&forged, &l).is_none());
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(rx.open(&bad, &l).is_none(), "flipped byte {i}");
            assert!(rx.open(&good[..i], &l).is_none(), "cut at {i}");
        }
        assert_eq!((rx.rx_top, rx.rx_seen), (0, 0));
        assert_eq!(rx.open(&good, &l), Some(packet(1)));
    }

    #[test]
    fn inner_length_lies_are_dropped() {
        let l = Limits::default();
        let (mut tx, mut rx) = pair();
        for (len, first) in [(4000u16, 0x45), (5, 0x45), (21, 0x65)] {
            let mut p = packet(0);
            p[0] = first;
            p[2..4].copy_from_slice(&len.to_be_bytes());
            assert!(rx.open(&tx.seal(&p, 1280).unwrap(), &l).is_none());
        }
        assert!(rx.open(&tx.seal(&[0x45; 3], 1280).unwrap(), &l).is_none());
        assert_eq!(rx.open(&tx.seal(&[], 1280).unwrap(), &l), Some(vec![]));
    }

    #[test]
    fn limits_and_padding() {
        let l = Limits::default();
        let (mut s, _) = pair();
        assert_eq!(s.seal(&[0; 1276], 1276).unwrap().len(), 1276 + 32);
        assert_eq!(s.seal(&[0; 21], 1276).unwrap().len(), 32 + 32);
        assert!(!s.wants_rekey(&l) && !s.expired(&l));
        s.tx_n = l.rekey_messages;
        assert!(s.wants_rekey(&l) && !s.expired(&l));
        s.tx_n = l.reject_messages;
        assert!(s.expired(&l));
        s.tx_n = u64::MAX;
        assert!(s.seal(&[], 1280).is_none(), "a counter never wraps");
    }

    #[test]
    fn timestamps_never_go_back() {
        let mut c = Clock::default();
        let t = UNIX_EPOCH + Duration::new(1_800_000_000, 255);
        let a = c.next(t);
        assert_eq!(
            a[..8],
            (1_800_000_000 + 0x4000_0000_0000_000au64).to_be_bytes()
        );
        let b = c.next(t);
        let d = c.next(t - Duration::from_secs(3600));
        assert!(a < b && b < d);
        assert!(d < c.next(t + Duration::from_secs(1)));
    }
}
