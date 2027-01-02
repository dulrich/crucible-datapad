//! Embedded WireGuard client: one blocking TCP stream at a time over a userspace IP stack.
//! No TUN device, no root, no extra thread: the calling thread drives everything, so nothing is
//! sent or received between calls. Nothing here falls back to a plain connection.
//!
//! Every wait is cut into slices of at most [`SLICE`], and every slice handles at most [`BATCH`]
//! datagrams, accepted or not. Between slices the caller's stop flag and deadline are checked, so
//! neither a silent nor a hostile network can hold the thread.
mod noise;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
#[cfg(test)]
mod tests;

use noise::{Clock, Handshake, Limits, Peer, Session};
use smoltcp::iface::{Config as IfaceConfig, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as SInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Inner MTU for unknown networks. The tunnel adds 60 bytes, so a full packet is 1340 bytes on
/// the wire: that passes PPPoE, LTE, DS-Lite and another VPN (1420) without fragmentation.
pub const DEFAULT_MTU: usize = 1280;

/// Longest single wait, and so the granularity of the stop flag.
const SLICE: Duration = Duration::from_millis(100);
/// Most datagrams handled per slice.
const BATCH: usize = 32;
/// Most packets queued towards the network.
const TX_QUEUE: usize = 64;
/// TCP receive window. Kept below what a default UDP socket buffer holds (about 200 KiB counted
/// with per-packet overhead): the server may send a whole window while this thread is busy.
const RECV_WINDOW: usize = 128 * 1024;
const SEND_BUFFER: usize = 16 * 1024;
/// The server changes its cookie secret every 120 s.
const COOKIE_AGE: Duration = Duration::from_secs(115);
const MAX_RETRY: Duration = Duration::from_secs(5);

/// A secret key; its `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(pub [u8; 32]);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// The peer and this device's side of the tunnel.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub server_public: [u8; 32],
    pub private: Key,
    pub preshared: Option<Key>,
    pub endpoint: SocketAddrV4,
    /// This device's address inside the tunnel.
    pub address: Ipv4Addr,
    /// Inner MTU, 576 to 1500; see [`DEFAULT_MTU`].
    pub mtu: usize,
}

/// Leaves the keys out.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("endpoint", &self.endpoint)
            .field("address", &self.address)
            .field("mtu", &self.mtu)
            .finish_non_exhaustive()
    }
}

/// Why a call ended without an answer from the far side. Carried inside the `io::Error`; read it
/// back with [`failure`]. A refused or reset connection has the usual `ErrorKind` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No WireGuard session: UDP blocked, server down, wrong key, or a clock behind the last
    /// handshake the server saw.
    HandshakeTimeout,
    /// The session is up, but the TCP connection did not open in time.
    ConnectTimeout,
    /// No progress on a read or write in time.
    Timeout,
    /// The caller's stop flag was set.
    Stopped,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Failure::HandshakeTimeout => "wireguard handshake timed out",
            Failure::ConnectTimeout => "connect through the tunnel timed out",
            Failure::Timeout => "tunnel timed out",
            Failure::Stopped => "stopped",
        })
    }
}

impl std::error::Error for Failure {}

impl From<Failure> for io::Error {
    fn from(f: Failure) -> io::Error {
        let kind = match f {
            // not `Interrupted`: `read_to_end` and `write_all` would retry that forever
            Failure::Stopped => ErrorKind::ConnectionAborted,
            _ => ErrorKind::TimedOut,
        };
        io::Error::new(kind, f)
    }
}

/// The [`Failure`] inside an error from this crate, if it has one.
pub fn failure(e: &io::Error) -> Option<Failure> {
    e.get_ref()?.downcast_ref::<Failure>().copied()
}

/// A key as `wg genkey` / `wg pubkey` / `wg genpsk` write it: 44 characters of base64,
/// surrounding whitespace allowed.
pub fn parse_key(text: &str) -> Option<[u8; 32]> {
    let digits = text.trim().strip_suffix('=')?.as_bytes();
    if digits.len() != 43 {
        return None;
    }
    let (mut out, mut at, mut acc, mut bits) = ([0u8; 32], 0, 0u32, 0);
    for c in digits {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6 | u32::from(v)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out[at] = (acc >> bits) as u8;
            at += 1;
        }
    }
    (acc & 0b11 == 0).then_some(out)
}

/// The network device smoltcp sees: two queues of inner IP packets.
struct Queues {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
    mtu: usize,
}
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}

impl Queues {
    fn new(mtu: usize) -> Queues {
        Queues {
            rx: VecDeque::new(),
            tx: VecDeque::new(),
            mtu,
        }
    }
}

impl Device for Queues {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: SInstant) -> Option<(Rx, Tx<'_>)> {
        if self.tx.len() >= TX_QUEUE {
            return None;
        }
        let p = self.rx.pop_front()?;
        Some((Rx(p), Tx(&mut self.tx)))
    }
    fn transmit(&mut self, _: SInstant) -> Option<Tx<'_>> {
        (self.tx.len() < TX_QUEUE).then_some(Tx(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.max_transmission_unit = self.mtu;
        c.medium = Medium::Ip;
        c
    }
}

fn interface(ip: Ipv4Addr, q: &mut Queues) -> io::Result<Interface> {
    let mut cfg = IfaceConfig::new(HardwareAddress::Ip);
    cfg.random_seed = u64::from_le_bytes(noise::random()?);
    let mut iface = Interface::new(cfg, q, SInstant::ZERO);
    let mut fits = true;
    iface.update_ip_addrs(|a| fits = a.push(IpCidr::new(IpAddress::Ipv4(ip), 32)).is_ok());
    // point-to-point: the gateway address is never used, the route only has to exist
    let routed = iface.routes_mut().add_default_ipv4_route(ip).is_ok();
    if !fits || !routed {
        return Err(io::Error::other("tunnel interface setup"));
    }
    Ok(iface)
}

/// A handshake we sent and have no answer to.
struct Pending {
    hs: Handshake,
    due: Instant,
    tries: u32,
    with_cookie: bool,
    got_cookie: bool,
}

/// One WireGuard peer. Owned and driven by one thread; make it once the network is up and drop it
/// before the network goes away.
pub struct Tunnel {
    peer: Peer,
    limits: Limits,
    clock: Clock,
    udp: UdpSocket,
    current: Option<Session>,
    /// The session before the last re-key: packets already under way still arrive on it.
    previous: Option<Session>,
    pending: Option<Pending>,
    cookie: Option<([u8; 16], Instant)>,
    /// A new session needs one packet from us before the server may use it.
    greet: bool,
    /// The last call timed out: the server may have forgotten us.
    suspect: bool,
    handshakes: u32,
    q: Queues,
    iface: Interface,
    socks: SocketSet<'static>,
    t0: Instant,
    next_port: u16,
}

impl fmt::Debug for Tunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tunnel")
            .field("handshakes", &self.handshakes)
            .finish_non_exhaustive()
    }
}

impl Tunnel {
    /// Sends nothing yet: the first [`Tunnel::connect`] does the handshake.
    pub fn new(c: &Config) -> io::Result<Tunnel> {
        if !(576..=1500).contains(&c.mtu) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "tunnel mtu"));
        }
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        // the kernel then drops datagrams from any other address
        udp.connect(c.endpoint)?;
        udp.set_write_timeout(Some(SLICE))?;
        let secret = x25519_dalek::StaticSecret::from(c.private.0);
        let peer = Peer {
            public: (&secret).into(),
            secret,
            server: c.server_public.into(),
            psk: c.preshared.as_ref().map(|k| k.0).unwrap_or_default(),
        };
        let mut q = Queues::new(c.mtu);
        let iface = interface(c.address, &mut q)?;
        Ok(Tunnel {
            peer,
            limits: Limits::default(),
            clock: Clock::default(),
            udp,
            current: None,
            previous: None,
            pending: None,
            cookie: None,
            greet: false,
            suspect: false,
            handshakes: 0,
            q,
            iface,
            socks: SocketSet::new(vec![]),
            t0: Instant::now(),
            next_port: 32768 + (u16::from_le_bytes(noise::random()?) & 0x3fff),
        })
    }

    /// Handshakes completed so far.
    pub fn handshakes(&self) -> u32 {
        self.handshakes
    }

    /// Forget the session, so that the next connect handshakes again. A call that timed out has
    /// already arranged that.
    pub fn drop_session(&mut self) {
        self.current = None;
        self.previous = None;
        self.pending = None;
        self.greet = false;
        self.suspect = false;
    }

    /// Open a TCP connection to `ip:port` inside the tunnel. `timeout` bounds this call, handshake
    /// included, and then each read and write of the stream. Setting `stop` ends any of them, and
    /// the stream's drop, well within a second.
    pub fn connect<'a>(
        &'a mut self,
        ip: Ipv4Addr,
        port: u16,
        timeout: Duration,
        stop: &'a AtomicBool,
    ) -> io::Result<Stream<'a>> {
        let deadline = Instant::now() + timeout;
        if self.suspect {
            self.drop_session();
        }
        if !self.usable() {
            self.pending = None; // left over from a stopped call
        }
        let mut s = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; RECV_WINDOW]),
            tcp::SocketBuffer::new(vec![0; SEND_BUFFER]),
        );
        s.set_nagle_enabled(false);
        self.next_port = match self.next_port {
            60000.. => 32768,
            p => p + 1,
        };
        s.connect(
            self.iface.context(),
            (IpAddress::Ipv4(ip), port),
            self.next_port,
        )
        .map_err(|e| io::Error::new(ErrorKind::InvalidInput, format!("connect: {e}")))?;
        let h = self.socks.add(s);
        let mut st = Stream {
            t: self,
            h,
            timeout,
            stop,
        };
        loop {
            st.check_stop()?;
            match st.sock().state() {
                // `CloseWait`: opened and already closed by the server within one batch
                tcp::State::Established | tcp::State::CloseWait => return Ok(st),
                tcp::State::Closed => return Err(ErrorKind::ConnectionRefused.into()),
                _ => st.pump(deadline, Failure::ConnectTimeout)?,
            }
        }
    }

    fn usable(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|s| !s.expired(&self.limits))
    }

    /// Retire expired sessions and send a handshake when one is due. An ageing session stays in
    /// use until its successor is ready, so an open stream crosses a re-key without a pause.
    fn drive_handshake(&mut self) -> io::Result<()> {
        let l = self.limits;
        self.current.take_if(|s| s.expired(&l));
        self.previous.take_if(|s| s.expired(&l));
        if self.current.as_ref().is_some_and(|s| !s.wants_rekey(&l)) {
            return Ok(());
        }
        let now = Instant::now();
        let tries = match &self.pending {
            Some(p) if now < p.due => return Ok(()),
            // a cookie reply is an answer, not a lost packet
            Some(p) if p.got_cookie => p.tries,
            Some(p) => p.tries + 1,
            None => 0,
        };
        self.cookie.take_if(|c| c.1.elapsed() >= COOKIE_AGE);
        let cookie = self.cookie.as_ref().map(|c| &c.0);
        let with_cookie = cookie.is_some();
        let ts = self.clock.next(SystemTime::now());
        let Some((m, hs)) = noise::initiate(&self.peer, cookie, &ts)? else {
            return Err(io::Error::new(ErrorKind::InvalidInput, "server public key"));
        };
        self.pending = Some(Pending {
            hs,
            due: now + (l.retry * (1 << tries.min(8))).min(MAX_RETRY),
            tries,
            with_cookie,
            got_cookie: false,
        });
        send(&self.udp, &m)?;
        Ok(())
    }

    fn now(&self) -> SInstant {
        SInstant::from_micros(self.t0.elapsed().as_micros() as i64)
    }

    /// Run the IP stack and send what it has. Without a session its output waits in the sockets.
    fn transmit(&mut self) -> io::Result<()> {
        let now = self.now();
        let l = self.limits;
        let Some(s) = self.current.as_mut().filter(|s| !s.expired(&l)) else {
            return Ok(());
        };
        if self.greet {
            if let Some(m) = s.seal(&[], self.q.mtu) {
                if !send(&self.udp, &m)? {
                    return Ok(());
                }
            }
            self.greet = false;
        }
        self.iface.poll(now, &mut self.q, &mut self.socks);
        while let Some(p) = self.q.tx.pop_front() {
            let Some(m) = s.seal(&p, self.q.mtu) else {
                break;
            };
            if !send(&self.udp, &m)? {
                break; // the link is congested; TCP repeats what was lost
            }
        }
        Ok(())
    }

    /// Send what is due, wait up to `wait` for the network, and act on what came.
    fn step(&mut self, wait: Duration) -> io::Result<()> {
        self.drive_handshake()?;
        self.transmit()?;
        let mut wait = wait;
        if let Some(p) = &self.pending {
            wait = wait.min(p.due.saturating_duration_since(Instant::now()));
        }
        if self.usable() {
            let now = self.now();
            if let Some(d) = self.iface.poll_delay(now, &self.socks) {
                wait = wait.min(d.into());
            }
        }
        self.receive(wait.max(Duration::from_millis(1)))?;
        // Run the stack on what arrived before returning: the caller looks at the socket next, and
        // would otherwise see its old state and wait a whole slice for a packet already here.
        self.transmit()
    }

    fn receive(&mut self, wait: Duration) -> io::Result<()> {
        let mut buf = [0u8; 2048];
        self.udp.set_read_timeout(Some(wait))?;
        let end = Instant::now() + SLICE;
        match self.udp.recv(&mut buf) {
            Ok(n) => self.packet(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok(());
            }
            // An ICMP error for an earlier datagram. Anyone on the path can forge one, so it is
            // no verdict; the pause keeps a persistent one from spinning.
            Err(_) => {
                std::thread::sleep(wait.min(Duration::from_millis(5)));
                return Ok(());
            }
        }
        // take what is already here, so that one ACK covers a burst
        self.udp.set_nonblocking(true)?;
        for _ in 1..BATCH {
            match self.udp.recv(&mut buf) {
                Ok(n) => self.packet(&buf[..n]),
                Err(_) => break,
            }
            if Instant::now() >= end {
                break;
            }
        }
        self.udp.set_nonblocking(false)
    }

    /// One datagram from the network. What does not verify is dropped without a trace.
    fn packet(&mut self, m: &[u8]) {
        match m.first() {
            Some(2) => {
                let Some(p) = &self.pending else { return };
                if let Some(s) = p.hs.finish(&self.peer, m) {
                    self.previous = self.current.replace(s);
                    self.pending = None;
                    self.greet = true;
                    self.handshakes += 1;
                }
            }
            Some(3) => {
                let Some(p) = self.pending.as_mut().filter(|p| !p.got_cookie) else {
                    return;
                };
                if let Some(c) = p.hs.cookie(&self.peer, m) {
                    self.cookie = Some((c, Instant::now()));
                    p.got_cookie = true;
                    // answer at once, but only once: if the server keeps refusing our cookie,
                    // the retry timer sets the pace
                    if !p.with_cookie {
                        p.due = Instant::now();
                    }
                }
            }
            Some(4) => {
                let l = self.limits;
                for s in [&mut self.current, &mut self.previous] {
                    let Some(s) = s.as_mut().filter(|s| !s.expired(&l)) else {
                        continue;
                    };
                    if let Some(ip) = s.open(m, &l) {
                        if !ip.is_empty() && self.q.rx.len() < 2 * BATCH {
                            self.q.rx.push_back(ip);
                        }
                        return;
                    }
                }
            }
            _ => {}
        }
    }
}

/// `Ok(false)`: not sent, as good as lost on the way. An error is a local one that waiting does
/// not mend, such as no route.
fn send(udp: &UdpSocket, m: &[u8]) -> io::Result<bool> {
    const ENOBUFS: i32 = 105;
    let blocked = |e: &io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
    let mut r = udp.send(m);
    // The first error may be a queued ICMP one about an earlier datagram. A full socket buffer
    // has already cost a slice, and waiting again would delay a stop.
    if r.as_ref().is_err_and(|e| !blocked(e)) {
        r = udp.send(m);
    }
    match r {
        Ok(_) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ENOBUFS) => Ok(false),
        Err(e) if blocked(&e) || e.kind() == ErrorKind::ConnectionRefused => Ok(false),
        Err(e) => Err(e),
    }
}

/// A TCP connection inside the tunnel. A read returns `Ok(0)` only after the server closed its
/// side in order; a reset or a lost peer is an error. Dropping it before that resets the
/// connection, unsent data included.
pub struct Stream<'a> {
    t: &'a mut Tunnel,
    h: SocketHandle,
    timeout: Duration,
    stop: &'a AtomicBool,
}

impl fmt::Debug for Stream<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Stream<'_> {
    fn sock(&mut self) -> &mut tcp::Socket<'static> {
        self.t.socks.get_mut(self.h)
    }

    fn check_stop(&self) -> io::Result<()> {
        match self.stop.load(Ordering::Relaxed) {
            true => Err(Failure::Stopped.into()),
            false => Ok(()),
        }
    }

    /// One slice of waiting towards `deadline`.
    fn pump(&mut self, deadline: Instant, late: Failure) -> io::Result<()> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            self.t.suspect = true;
            let late = match self.t.usable() {
                true => late,
                false => Failure::HandshakeTimeout,
            };
            return Err(late.into());
        }
        self.t.step(left.min(SLICE))
    }
}

impl Read for Stream<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + self.timeout;
        loop {
            self.check_stop()?;
            let s = self.sock();
            if s.can_recv() || !s.may_recv() {
                return match s.recv_slice(b) {
                    Ok(n) => Ok(n),
                    // the server's FIN arrived, and everything before it was read
                    Err(tcp::RecvError::Finished) => Ok(0),
                    Err(tcp::RecvError::InvalidState) => Err(ErrorKind::ConnectionReset.into()),
                };
            }
            self.pump(deadline, Failure::Timeout)?;
        }
    }
}

impl Write for Stream<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + self.timeout;
        loop {
            self.check_stop()?;
            let s = self.sock();
            if s.can_send() || !s.may_send() {
                let n = s
                    .send_slice(b)
                    .map_err(|_| io::Error::from(ErrorKind::BrokenPipe))?;
                self.t.transmit()?;
                return Ok(n);
            }
            self.pump(deadline, Failure::Timeout)?;
        }
    }

    /// Written data is already on its way; like a plain socket, this does not wait for the ACK.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Stream<'_> {
    /// Sends the last segment and returns; it never waits for an answer.
    fn drop(&mut self) {
        let s = self.sock();
        match s.state() {
            tcp::State::CloseWait => s.close(),
            // tell the server to stop sending
            _ => s.abort(),
        }
        let _ = self.t.transmit();
        self.t.socks.remove(self.h);
    }
}
