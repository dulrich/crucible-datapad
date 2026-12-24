//! The client against an in-process WireGuard responder over loopback UDP. The responder shares
//! the primitives in `noise.rs`; that those are right is what the kernel test bed shows.
use super::noise::{dh, hash, kdf3, mac, open, random, seal, start, Key};
use super::*;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use x25519_dalek::{PublicKey, StaticSecret};

const SERVER_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const CLIENT_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 2);
static NEVER: AtomicBool = AtomicBool::new(false);
/// For calls that must succeed: long, because the machine may be busy.
const LONG: Duration = Duration::from_secs(10);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Switches and counters the test and the responder share.
#[derive(Default)]
struct Ctl {
    quit: AtomicBool,
    /// Ignore handshakes / everything.
    refuse_handshakes: AtomicBool,
    mute: AtomicBool,
    /// Drop all sessions, once.
    forget: AtomicBool,
    want_cookie: AtomicBool,
    /// Lose every nth datagram, each way.
    lose: AtomicU32,
    /// Send every packet twice and swap neighbours.
    shuffle: AtomicBool,
    handshakes: AtomicU32,
    cookies: AtomicU32,
    /// Age in ms of the oldest session a data packet arrived on.
    oldest: AtomicU64,
    received: AtomicU64,
    client: Mutex<Option<SocketAddr>>,
}

struct Server {
    ctl: Arc<Ctl>,
    udp: UdpSocket,
    config: Config,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.ctl.quit.store(true, Ordering::Relaxed);
        let r = self.thread.take().unwrap().join();
        if !thread::panicking() {
            r.unwrap();
        }
    }
}

fn server(preshared: Option<Key>) -> Server {
    let secret = StaticSecret::from(random::<32>().unwrap());
    let client = StaticSecret::from(random::<32>().unwrap());
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let SocketAddr::V4(endpoint) = udp.local_addr().unwrap() else {
        unreachable!()
    };
    let config = Config {
        server_public: PublicKey::from(&secret).to_bytes(),
        private: client.to_bytes(),
        preshared,
        endpoint,
        address: CLIENT_IP,
        mtu: DEFAULT_MTU,
    };
    let ctl = Arc::new(Ctl::default());
    let mut q = Queues::new(DEFAULT_MTU);
    let responder = Responder {
        ctl: ctl.clone(),
        udp: udp.try_clone().unwrap(),
        secret,
        client: PublicKey::from(&client),
        psk: preshared.unwrap_or_default(),
        cookie: random().unwrap(),
        last_ts: [0; 12],
        sessions: vec![],
        confirmed: None,
        iface: interface(SERVER_IP, &mut q).unwrap(),
        q,
        socks: SocketSet::new(vec![]),
        conns: vec![],
        count: 0,
        held: None,
    };
    let thread = Some(thread::spawn(move || responder.run()));
    Server {
        ctl,
        udp,
        config,
        thread,
    }
}

struct Conn {
    h: SocketHandle,
    request: Vec<u8>,
    sent: usize,
    last: Instant,
}

struct Responder {
    ctl: Arc<Ctl>,
    udp: UdpSocket,
    secret: StaticSecret,
    client: PublicKey,
    psk: Key,
    cookie: [u8; 16],
    last_ts: [u8; 12],
    sessions: Vec<Session>,
    /// The newest session the client has used: only that one may carry our packets.
    confirmed: Option<usize>,
    q: Queues,
    iface: Interface,
    socks: SocketSet<'static>,
    conns: Vec<Conn>,
    count: u32,
    held: Option<Vec<u8>>,
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
}

impl Responder {
    fn lost(&mut self) -> bool {
        self.count += 1;
        let nth = self.ctl.lose.load(Ordering::Relaxed);
        self.ctl.mute.load(Ordering::Relaxed) || nth > 0 && self.count.is_multiple_of(nth)
    }

    fn send(&mut self, m: Vec<u8>) {
        let Some(to) = *self.ctl.client.lock().unwrap() else {
            return;
        };
        if self.lost() {
            return;
        }
        if !self.ctl.shuffle.load(Ordering::Relaxed) {
            self.udp.send_to(&m, to).ok();
        } else if let Some(earlier) = self.held.take() {
            for p in [&m, &earlier, &m] {
                self.udp.send_to(p, to).ok();
            }
        } else {
            self.held = Some(m);
        }
    }

    fn run(mut self) {
        let t0 = Instant::now();
        self.udp.set_read_timeout(Some(ms(1))).unwrap();
        let mut buf = [0u8; 2048];
        self.serve(); // listen before the first packet
        while !self.ctl.quit.load(Ordering::Relaxed) {
            if self.ctl.forget.swap(false, Ordering::Relaxed) {
                self.sessions.clear();
                self.confirmed = None;
            }
            for _ in 0..BATCH {
                let Ok((n, from)) = self.udp.recv_from(&mut buf) else {
                    break;
                };
                *self.ctl.client.lock().unwrap() = Some(from);
                self.ctl.received.fetch_add(1, Ordering::Relaxed);
                if !self.lost() {
                    self.packet(&buf[..n]);
                }
            }
            let now = SInstant::from_micros(t0.elapsed().as_micros() as i64);
            self.iface.poll(now, &mut self.q, &mut self.socks);
            self.serve();
            self.iface.poll(now, &mut self.q, &mut self.socks);
            while let Some(p) = self.q.tx.pop_front() {
                if let Some(i) = self.confirmed {
                    let m = self.sessions[i].seal(&p, DEFAULT_MTU).unwrap();
                    self.send(m);
                }
            }
            if let Some(m) = self.held.take() {
                let to = self.ctl.client.lock().unwrap().unwrap();
                self.udp.send_to(&m, to).ok();
            }
        }
    }

    fn packet(&mut self, m: &[u8]) {
        if m[0] == 4 {
            for (i, s) in self.sessions.iter_mut().enumerate() {
                let age = s.born.elapsed().as_millis() as u64;
                if let Some(ip) = s.open(m, &Limits::default()) {
                    self.ctl.oldest.fetch_max(age, Ordering::Relaxed);
                    self.confirmed = self.confirmed.max(Some(i));
                    if !ip.is_empty() {
                        self.q.rx.push_back(ip);
                    }
                }
            }
        } else if m[0] == 1 && !self.ctl.refuse_handshakes.load(Ordering::Relaxed) {
            let mac1 = &m[116..132];
            if self.ctl.want_cookie.load(Ordering::Relaxed)
                && mac(&self.cookie, &[&m[..132]]) != m[132..148]
            {
                let k = hash(&[b"cookie--", PublicKey::from(&self.secret).as_bytes()]);
                let n: [u8; 24] = random().unwrap();
                let msg = &self.cookie;
                let sealed = XChaCha20Poly1305::new((&k).into())
                    .encrypt(&n.into(), Payload { msg, aad: mac1 })
                    .unwrap();
                self.ctl.cookies.fetch_add(1, Ordering::Relaxed);
                self.send([&[3, 0, 0, 0], &m[4..8], &n, &sealed].concat());
            } else if let Some(reply) = self.respond(m) {
                self.ctl.handshakes.fetch_add(1, Ordering::Relaxed);
                self.send(reply);
            }
        }
    }

    /// Message 1 -> message 2 and a session, as the WireGuard paper has it.
    fn respond(&mut self, m: &[u8]) -> Option<Vec<u8>> {
        assert_eq!(m.len(), 148);
        let own = PublicKey::from(&self.secret);
        let mac1 = mac(&hash(&[b"mac1----", own.as_bytes()]), &[&m[..116]]);
        assert_eq!(mac1, m[116..132]);
        let ei: Key = m[8..40].try_into().unwrap();
        let (ck, h) = start(&own);
        let h = hash(&[&h, &ei]);
        let ck = kdf3(&ck, &ei).0;
        let (ck, k, _) = kdf3(&ck, &dh(&self.secret, &ei.into())?);
        if open(&k, &h, &m[40..88])? != self.client.as_bytes() {
            return None;
        }
        let h = hash(&[&h, &m[40..88]]);
        let (ck, k, _) = kdf3(&ck, &dh(&self.secret, &self.client)?);
        let ts: [u8; 12] = open(&k, &h, &m[88..116])?.try_into().ok()?;
        assert!(ts > self.last_ts, "the kernel refuses this timestamp");
        self.last_ts = ts;
        let h = hash(&[&h, &m[88..116]]);

        let er = StaticSecret::from(random::<32>().unwrap());
        let er_pub = PublicKey::from(&er);
        let h = hash(&[&h, er_pub.as_bytes()]);
        let ck = kdf3(&ck, er_pub.as_bytes()).0;
        let ck = kdf3(&ck, &dh(&er, &ei.into())?).0;
        let ck = kdf3(&ck, &dh(&er, &self.client)?).0;
        let (ck, t, k) = kdf3(&ck, &self.psk);
        let h = hash(&[&h, &t]);
        let idx: [u8; 4] = random().unwrap();
        let empty = seal(&k, &h, &[]);
        let mut r = [&[2, 0, 0, 0], &idx, &m[4..8], er_pub.as_bytes(), &empty].concat();
        let mac1 = mac(&hash(&[b"mac1----", self.client.as_bytes()]), &[&r]);
        r.extend(mac1);
        r.extend([0; 16]);
        let (rx, tx, _) = kdf3(&ck, &[]);
        let peer = u32::from_le_bytes(m[4..8].try_into().unwrap());
        self.sessions
            .push(Session::new(&tx, &rx, u32::from_le_bytes(idx), peer));
        Some(r)
    }

    /// The application on port 80: one request line `<what> <n>`, then the answer.
    fn serve(&mut self) {
        let socks = &mut self.socks;
        self.conns.retain(|c| {
            let open = socks.get::<tcp::Socket>(c.h).is_open();
            if !open {
                socks.remove(c.h);
            }
            open
        });
        let idle = |c: &Conn| socks.get::<tcp::Socket>(c.h).is_listening();
        if !self.conns.iter().any(idle) {
            let buffer = || tcp::SocketBuffer::new(vec![0; 64 * 1024]);
            let mut s = tcp::Socket::new(buffer(), buffer());
            s.listen(80).unwrap();
            self.conns.push(Conn {
                h: socks.add(s),
                request: vec![],
                sent: 0,
                last: Instant::now(),
            });
        }
        for c in &mut self.conns {
            let s = socks.get_mut::<tcp::Socket>(c.h);
            while s.can_recv() {
                s.recv(|b| (b.len(), c.request.extend_from_slice(b)))
                    .unwrap();
            }
            let Some(eol) = c.request.iter().position(|b| *b == b'\n') else {
                continue;
            };
            let line = std::str::from_utf8(&c.request[..eol]).unwrap();
            let (what, n) = line.split_once(' ').unwrap();
            let n: usize = n.parse().unwrap();
            if what == "upload" {
                if c.request.len() == eol + 1 + n && s.may_send() {
                    assert!(c.request[eol + 1..] == pattern(n));
                    s.send_slice(b"stored").unwrap();
                    s.close();
                }
                continue;
            }
            if c.sent < n && s.may_send() {
                let mut chunk = n - c.sent;
                if what == "slow" {
                    if c.last.elapsed() < ms(40) {
                        continue;
                    }
                    chunk = chunk.min(100);
                    c.last = Instant::now();
                }
                let body = pattern(n);
                c.sent += s.send_slice(&body[c.sent..c.sent + chunk]).unwrap();
            } else if s.send_queue() == 0 {
                match what {
                    "hang" => {}
                    "reset" => s.abort(),
                    // an orderly end, and then a reset on top of it
                    "finrst" if s.state() == tcp::State::FinWait2 => s.abort(),
                    _ => s.close(),
                }
            }
        }
    }
}

fn get(t: &mut Tunnel, request: &str, timeout: Duration) -> io::Result<Vec<u8>> {
    let mut s = t.connect(SERVER_IP, 80, timeout, &NEVER)?;
    s.write_all(format!("{request}\n").as_bytes())?;
    let mut v = vec![];
    s.read_to_end(&mut v)?;
    Ok(v)
}

fn assert_body(t: &mut Tunnel, n: usize) {
    let body = get(t, &format!("body {n}"), LONG).unwrap();
    assert_eq!(body.len(), n);
    assert!(body == pattern(n));
}

#[track_caller]
fn assert_failure<T: fmt::Debug>(r: io::Result<T>, want: Failure) {
    let e = r.unwrap_err();
    assert_eq!(failure(&e), Some(want), "{e}");
}

#[test]
fn bodies_match_with_and_without_a_preshared_key() {
    for psk in [None, Some(random().unwrap())] {
        let s = server(psk);
        let mut t = Tunnel::new(&s.config).unwrap();
        for n in [0, 1, 200_000] {
            assert_body(&mut t, n);
        }
        assert_eq!(t.handshakes(), 1, "one session serves them all");
        t.drop_session();
        assert_body(&mut t, 10);
        assert_eq!(t.handshakes(), 2);
    }
}

#[test]
fn an_upload_larger_than_the_send_buffer_arrives() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    let mut st = t.connect(SERVER_IP, 80, LONG, &NEVER).unwrap();
    st.write_all(b"upload 50000\n").unwrap();
    st.write_all(&pattern(50_000)).unwrap();
    let mut v = String::new();
    st.read_to_string(&mut v).unwrap();
    assert_eq!(v, "stored");
}

#[test]
fn a_wrong_key_is_a_handshake_timeout_within_the_limit() {
    let s = server(Some([1; 32]));
    let mut wrong = [s.config.clone(), s.config.clone(), s.config.clone()];
    wrong[0].private = random().unwrap();
    wrong[1].preshared = None;
    wrong[2].server_public = PublicKey::from(&StaticSecret::from([5; 32])).to_bytes();
    s.ctl.mute.store(false, Ordering::Relaxed);
    for (i, c) in wrong.iter().take(2).enumerate() {
        let mut t = Tunnel::new(c).unwrap();
        let t0 = Instant::now();
        assert_failure(get(&mut t, "body 1", ms(300)), Failure::HandshakeTimeout);
        assert!(t0.elapsed() < ms(900), "case {i}: {:?}", t0.elapsed());
        assert_eq!(t.handshakes(), 0);
    }
    // a low-order server key gives a shared secret everybody knows
    wrong[2].server_public = [0; 32];
    let mut t = Tunnel::new(&wrong[2]).unwrap();
    let e = get(&mut t, "body 1", LONG).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidInput);
}

#[test]
fn a_cookie_reply_is_answered_with_a_valid_mac2() {
    let s = server(None);
    s.ctl.want_cookie.store(true, Ordering::Relaxed);
    let mut t = Tunnel::new(&s.config).unwrap();
    t.limits.retry = ms(4000);
    let t0 = Instant::now();
    assert_body(&mut t, 1000);
    assert!(t0.elapsed() < ms(3000), "the answer waited for the timer");
    assert_eq!(s.ctl.cookies.load(Ordering::Relaxed), 1);
    t.drop_session();
    assert_body(&mut t, 1000); // the cookie is still good
    assert_eq!(s.ctl.cookies.load(Ordering::Relaxed), 1);
}

#[test]
fn lost_packets_both_ways_are_repeated() {
    let s = server(None);
    s.ctl.lose.store(23, Ordering::Relaxed);
    let mut t = Tunnel::new(&s.config).unwrap();
    assert_body(&mut t, 100_000);
}

#[test]
fn duplicated_and_reordered_packets_do_not_change_a_body() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    assert_body(&mut t, 1);
    s.ctl.shuffle.store(true, Ordering::Relaxed);
    assert_body(&mut t, 100_000);
}

fn short_lived(s: &Server) -> Tunnel {
    let mut t = Tunnel::new(&s.config).unwrap();
    t.limits.rekey_age = ms(200);
    t.limits.reject_age = ms(700);
    t.limits.retry = ms(100);
    t
}

#[test]
fn an_expired_session_is_replaced_before_a_connect() {
    let s = server(None);
    let mut t = short_lived(&s);
    assert_body(&mut t, 10);
    thread::sleep(ms(750));
    let before = t.handshakes();
    assert_body(&mut t, 10);
    assert!(t.handshakes() > before);
    assert!(s.ctl.oldest.load(Ordering::Relaxed) < 750);
}

#[test]
fn a_progressing_body_crosses_re_keys_and_its_own_timeout() {
    let s = server(None);
    let mut t = short_lived(&s);
    // 40 chunks of 100 bytes, 40 ms apart: 1.6 s in all
    let t0 = Instant::now();
    let body = get(&mut t, "slow 4000", ms(1000)).unwrap();
    assert!(body == pattern(4000));
    assert!(t0.elapsed() > ms(1400));
    assert!(t.handshakes() >= 3, "{} handshakes", t.handshakes());
    assert!(s.ctl.oldest.load(Ordering::Relaxed) < 800);
}

#[test]
fn a_session_that_cannot_be_renewed_ends_the_body_with_an_error() {
    let s = server(None);
    let mut t = short_lived(&s);
    let mut st = t.connect(SERVER_IP, 80, ms(500), &NEVER).unwrap();
    s.ctl.refuse_handshakes.store(true, Ordering::Relaxed);
    st.write_all(b"slow 100000\n").unwrap();
    assert_failure(st.read_to_end(&mut vec![]), Failure::HandshakeTimeout);
    drop(st);
    assert!(s.ctl.oldest.load(Ordering::Relaxed) < 800);
}

#[test]
fn a_reset_or_a_lost_peer_is_never_a_short_body() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    let e = get(&mut t, "reset 5000", LONG).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ConnectionReset);
    // a reset after an orderly end takes nothing away
    assert!(get(&mut t, "finrst 5000", LONG).unwrap() == pattern(5000));

    let mut st = t.connect(SERVER_IP, 80, ms(400), &NEVER).unwrap();
    st.write_all(b"slow 100000\n").unwrap();
    st.read_exact(&mut [0; 100]).unwrap();
    s.ctl.mute.store(true, Ordering::Relaxed);
    assert_failure(st.read_to_end(&mut vec![]), Failure::Timeout);
}

#[test]
fn a_closed_port_is_refused_at_once() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    let t0 = Instant::now();
    let e = t.connect(SERVER_IP, 81, LONG, &NEVER).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ConnectionRefused);
    assert!(t0.elapsed() < ms(3000));
}

#[test]
fn after_a_connect_timeout_the_next_connect_handshakes_again() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    assert_body(&mut t, 10);
    s.ctl.forget.store(true, Ordering::Relaxed);
    while s.ctl.forget.load(Ordering::Relaxed) {
        thread::sleep(ms(1));
    }
    assert_failure(get(&mut t, "body 1", ms(300)), Failure::ConnectTimeout);
    assert_body(&mut t, 10);
    assert_eq!(t.handshakes(), 2);
}

#[test]
fn a_connect_does_not_wait_out_a_slice() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    let mut one = || {
        let t0 = Instant::now();
        t.connect(SERVER_IP, 80, LONG, &NEVER).unwrap();
        t0.elapsed()
    };
    let best = (0..10).map(|_| one()).min().unwrap();
    assert!(best < SLICE / 2, "best of 10: {best:?}");
}

/// Datagrams of every kind and length, some with a header that fits this session.
fn junk(seed: u32, idx: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let len = [0, 1, 3, 4, 8, 15, 16, 31, 32, 48, 63, 64, 91, 92, 148, 1400][seed as usize % 16];
    let mut m: Vec<u8> = (0..len).map(|_| next() as u8).collect();
    if len >= 4 {
        m[..4].copy_from_slice(&[(seed / 16 % 5) as u8, 0, 0, 0]);
    }
    let at = if m.first() == Some(&2) { 8 } else { 4 };
    if len >= at + 4 {
        m[at..at + 4].copy_from_slice(&idx.to_le_bytes());
    }
    m
}

#[test]
fn malformed_and_truncated_datagrams_are_ignored() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    assert_body(&mut t, 10);
    // leave a handshake open as well, so that every kind of message has a reader
    t.limits.rekey_age = Duration::ZERO;
    s.ctl.mute.store(true, Ordering::Relaxed);
    t.drive_handshake().unwrap();
    let idx = t.current.as_ref().unwrap().idx;
    let state = (t.handshakes(), t.pending.as_ref().unwrap().due);
    for i in 0..2000 {
        t.packet(&junk(i, idx));
    }
    // answers cut short, made with the right keys
    let ts = [0xff; 12];
    let (m1, hs) = noise::initiate(&t.peer, None, &ts).unwrap().unwrap();
    assert_eq!(m1.len(), 148);
    for n in 0..100 {
        assert!(hs.finish(&t.peer, &junk(n, idx)).is_none());
        assert!(hs.cookie(&t.peer, &junk(n, idx)).is_none());
    }
    assert_eq!((t.handshakes(), t.pending.as_ref().unwrap().due), state);
    assert!(t.q.rx.is_empty() && t.cookie.is_none());
    t.limits.rekey_age = Duration::from_secs(120);
    s.ctl.mute.store(false, Ordering::Relaxed);
    assert_body(&mut t, 1000);
}

#[test]
fn a_junk_flood_does_not_hold_the_thread() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    assert_body(&mut t, 10);
    let (stop, done) = (AtomicBool::new(false), AtomicBool::new(false));
    let to = s.ctl.client.lock().unwrap().unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            for i in 0.. {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                s.udp.send_to(&junk(i, i), to).ok();
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.ctl.mute.store(true, Ordering::Relaxed);
            t.drop_session();
            let t0 = Instant::now();
            assert_failure(get(&mut t, "body 1", ms(400)), Failure::HandshakeTimeout);
            assert!(t0.elapsed() < ms(1400), "timeout after {:?}", t0.elapsed());
            scope.spawn(|| {
                thread::sleep(ms(200));
                stop.store(true, Ordering::Relaxed);
            });
            let t0 = Instant::now();
            assert_failure(t.connect(SERVER_IP, 80, LONG, &stop), Failure::Stopped);
            assert!(t0.elapsed() < ms(1200), "stopped after {:?}", t0.elapsed());
        }));
        done.store(true, Ordering::Relaxed);
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    });
}

/// Run `call` and set the stop flag 150 ms into it; the time it took to end after that, the drop
/// of everything it made included.
fn stopped_after(call: impl FnOnce(&AtomicBool)) -> Duration {
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let setter = scope.spawn(|| {
            thread::sleep(ms(150));
            stop.store(true, Ordering::Relaxed);
            Instant::now()
        });
        call(&stop);
        let end = Instant::now();
        end.saturating_duration_since(setter.join().unwrap())
    })
}

#[test]
fn the_stop_flag_ends_every_call_within_a_second() {
    let s = server(None);
    let mut t = Tunnel::new(&s.config).unwrap();
    // handshake
    s.ctl.mute.store(true, Ordering::Relaxed);
    let took = stopped_after(|stop| {
        assert_failure(t.connect(SERVER_IP, 80, LONG, stop), Failure::Stopped);
        assert_eq!(t.handshakes(), 0);
    });
    assert!(took < ms(1000), "handshake: {took:?}");
    // connect, with a session up
    s.ctl.mute.store(false, Ordering::Relaxed);
    assert_body(&mut t, 10);
    s.ctl.mute.store(true, Ordering::Relaxed);
    let took = stopped_after(|stop| {
        assert_failure(t.connect(SERVER_IP, 80, LONG, stop), Failure::Stopped);
    });
    assert!(took < ms(1000), "connect: {took:?}");
    // a read that keeps getting data, and one that gets none
    s.ctl.mute.store(false, Ordering::Relaxed);
    for request in ["slow 100000\n", "hang 0\n"] {
        let took = stopped_after(|stop| {
            let mut st = t.connect(SERVER_IP, 80, LONG, stop).unwrap();
            st.write_all(request.as_bytes()).unwrap();
            assert_failure(st.read_to_end(&mut vec![]), Failure::Stopped);
        });
        assert!(took < ms(1000), "{request:?}: {took:?}");
    }
    // and the tunnel is still good
    assert_body(&mut t, 1000);
}

#[test]
fn keys_parse_strictly_and_are_never_printed() {
    let text = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    let key = parse_key(&format!(" {text}\n")).unwrap();
    assert!(key.iter().copied().eq(1..=32));
    let last_digit = text.replace("yA=", "yB=");
    for bad in ["", "=", &text[1..], &text[..43], &last_digit, "é"] {
        assert!(parse_key(bad).is_none(), "{bad:?}");
    }
    assert!(parse_key(&text.replace('Q', "!")).is_none());
    let s = server(Some([201; 32]));
    let c = format!("{:?} {:?}", s.config, Tunnel::new(&s.config).unwrap());
    assert!(!c.contains("private") && !c.contains("201"), "{c}");
}
