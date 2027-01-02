//! An in-process WireGuard responder over loopback UDP, for tests here and in crates that use this
//! one (feature `testkit`, dev-dependencies only). It shares the primitives in `noise.rs`; that
//! those are right is what the kernel test bed shows.
use crate::noise::{dh, hash, kdf3, mac, open, random, seal, start, Key, Limits, Session};
use crate::*;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use x25519_dalek::{PublicKey, StaticSecret};

pub const SERVER_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
pub const CLIENT_IP: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 2);

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Switches and counters the test and the responder share.
#[derive(Default)]
pub struct Ctl {
    pub quit: AtomicBool,
    /// Ignore handshakes / everything.
    pub refuse_handshakes: AtomicBool,
    pub mute: AtomicBool,
    /// Drop all sessions, once.
    pub forget: AtomicBool,
    pub want_cookie: AtomicBool,
    /// Lose every nth datagram, each way.
    pub lose: AtomicU32,
    /// Send every packet twice and swap neighbours.
    pub shuffle: AtomicBool,
    pub handshakes: AtomicU32,
    pub cookies: AtomicU32,
    /// Age in ms of the oldest session a data packet arrived on.
    pub oldest: AtomicU64,
    pub received: AtomicU64,
    pub client: Mutex<Option<SocketAddr>>,
}

pub struct Server {
    pub ctl: Arc<Ctl>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) udp: UdpSocket,
    /// What a client of this server needs.
    pub config: Config,
    thread: Option<JoinHandle<()>>,
}

/// What the application behind port 80 answers.
pub struct Reply {
    pub bytes: Vec<u8>,
    /// 100 bytes every 40 ms.
    pub slow: bool,
    pub end: End,
}

/// What follows the last byte.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum End {
    Close,
    /// Keep the connection open and silent.
    Hang,
    Reset,
    /// An orderly end, and then a reset on top of it.
    CloseThenReset,
}

impl Reply {
    pub fn new(bytes: &[u8]) -> Reply {
        Reply {
            bytes: bytes.to_vec(),
            slow: false,
            end: End::Close,
        }
    }
}

/// Gets everything one connection has received so far; `None` = the request is not complete yet.
type App = Box<dyn FnMut(&[u8]) -> Option<Reply> + Send>;

impl Drop for Server {
    fn drop(&mut self) {
        self.ctl.quit.store(true, Ordering::Relaxed);
        let r = self.thread.take().unwrap().join();
        if !thread::panicking() {
            r.unwrap();
        }
    }
}

impl Server {
    /// A responder on a free loopback port, with `app` answering on port 80 of [`SERVER_IP`].
    pub fn start(
        preshared: Option<[u8; 32]>,
        app: impl FnMut(&[u8]) -> Option<Reply> + Send + 'static,
    ) -> Server {
        let secret = StaticSecret::from(random::<32>().unwrap());
        let client = StaticSecret::from(random::<32>().unwrap());
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(endpoint) = udp.local_addr().unwrap() else {
            unreachable!()
        };
        let config = Config {
            server_public: PublicKey::from(&secret).to_bytes(),
            private: Key(client.to_bytes()),
            preshared: preshared.map(Key),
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
            app: Box::new(app),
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

    /// Drop all sessions; returns once that has happened.
    pub fn forget_sessions(&self) {
        self.ctl.forget.store(true, Ordering::Relaxed);
        while self.ctl.forget.load(Ordering::Relaxed) {
            thread::sleep(ms(1));
        }
    }
}

struct Conn {
    h: SocketHandle,
    request: Vec<u8>,
    reply: Option<Reply>,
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
    app: App,
    count: u32,
    held: Option<Vec<u8>>,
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

    /// Port 80: hand what arrived to the application, and send its answer.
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
                reply: None,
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
            if c.reply.is_none() {
                c.reply = (self.app)(&c.request);
            }
            let Some(r) = &c.reply else { continue };
            let n = r.bytes.len();
            if c.sent < n && s.may_send() {
                let mut chunk = n - c.sent;
                if r.slow {
                    if c.last.elapsed() < ms(40) {
                        continue;
                    }
                    chunk = chunk.min(100);
                    c.last = Instant::now();
                }
                c.sent += s.send_slice(&r.bytes[c.sent..c.sent + chunk]).unwrap();
            } else if s.send_queue() == 0 {
                match r.end {
                    End::Hang => {}
                    End::Reset => s.abort(),
                    End::CloseThenReset if s.state() == tcp::State::FinWait2 => s.abort(),
                    _ => s.close(),
                }
            }
        }
    }
}
