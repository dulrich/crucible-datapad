//! The client against an in-process WireGuard responder over loopback UDP ([`crate::testkit`]).
use super::noise::random;
use super::testkit::{ms, End, Reply, Server, SERVER_IP};
use super::*;
use std::thread;
use x25519_dalek::{PublicKey, StaticSecret};

static NEVER: AtomicBool = AtomicBool::new(false);
/// For calls that must succeed: long, because the machine may be busy.
const LONG: Duration = Duration::from_secs(10);

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
}

fn server(preshared: Option<[u8; 32]>) -> Server {
    Server::start(preshared, app)
}

/// The application on port 80: one request line `<what> <n>`, then the answer.
fn app(request: &[u8]) -> Option<Reply> {
    let eol = request.iter().position(|b| *b == b'\n')?;
    let line = std::str::from_utf8(&request[..eol]).unwrap();
    let (what, n) = line.split_once(' ').unwrap();
    let n: usize = n.parse().unwrap();
    if what == "upload" {
        let sent = &request[eol + 1..];
        return (sent.len() == n).then(|| {
            assert!(sent == pattern(n));
            Reply::new(b"stored")
        });
    }
    Some(Reply {
        bytes: pattern(n),
        slow: what == "slow",
        end: match what {
            "hang" => End::Hang,
            "reset" => End::Reset,
            "finrst" => End::CloseThenReset,
            _ => End::Close,
        },
    })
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
    wrong[0].private = Key(random().unwrap());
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
    s.forget_sessions();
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
