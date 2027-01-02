//! The device's calls ([`DeviceNet`], and the worker around it) against an in-process WireGuard
//! server. A plain listener stands in for the URL's host: nothing may ever connect to it.
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};

use feeds::cache::Cache;
use feeds::wifi::WifiError;
use serde_json::{json, Value};
use tunnel::testkit::{ms, Reply, Server};

use super::*;
use crate::config::Config;
use crate::net::test_support::tmp;
use crate::net::{lock, Job, Net, NetDone, NetHandle, Outbox, Wifi};
use crate::store::DeviceNet;
use crate::tunnel_config::tests::base64;

const INSIDE: &str = "http://198.51.100.1:80";

struct Bed {
    dir: PathBuf,
    server: Server,
    /// First line of each request that arrived with the bearer token.
    hits: Arc<Mutex<Vec<String>>>,
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `slow`: every answer is a body that takes 40 s.
fn bed(tag: &str, slow: bool) -> Bed {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&hits);
    let server = Server::start(Some([3; 32]), move |raw| {
        let text = std::str::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n")?;
        if head.starts_with("POST") && body != "{\"read\":true}" {
            return None;
        }
        let line = head.lines().next().unwrap().to_string();
        // the public feeds carry no token
        assert!(head.contains("Authorization: Bearer s3cret") || line.contains("/api/"));
        let (status, len) = match () {
            _ if slow && line.contains("/books/list") => ("200 OK", 100_000),
            _ if line.contains("/books/") || line.contains("/gone/") => ("404 Not Found", 2),
            _ if slow => ("200 OK", 100_000),
            _ => ("200 OK", 2),
        };
        lock(&seen).push(line);
        let head = format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\n\r\n");
        let mut r = Reply::new(&[head.as_bytes(), b"{}", &vec![b' '; len - 2]].concat());
        r.slow = slow;
        Some(r)
    });
    let dir = tmp(tag);
    Bed { dir, server, hits }
}

impl Bed {
    fn block(&self, address: &str) -> Value {
        let c = &self.server.config;
        let (key, psk) = (self.dir.join("key"), self.dir.join("psk"));
        std::fs::write(&key, base64(&c.private.0) + "\n").unwrap();
        std::fs::write(&psk, base64(&c.preshared.as_ref().unwrap().0) + "\n").unwrap();
        json!({
            "endpoint": c.endpoint.to_string(),
            "server_public_key": base64(&c.server_public),
            "address": address,
            "private_key_file": key,
            "preshared_key_file": psk,
        })
    }

    /// Makes the device side of each window, with every feed on `base`; `block` = the `tunnel` value.
    fn net(&self, base: &str, block: Option<Value>) -> impl Fn() -> DeviceNet {
        let mut c = json!({
            "weather_url": format!("{base}/api/w"),
            "rate_limits_url": format!("{base}/api/r"),
            "daily_url": format!("{base}/api/d"),
            "astro_url": format!("{base}/api/a"),
            "reading": { "url": base, "token": "s3cret" },
        });
        if let Some(b) = block {
            c["tunnel"] = b;
        }
        let (cfg, e) = Config::parse(&c.to_string());
        assert_eq!(e, None);
        let dir = self.dir.join("cache");
        move || DeviceNet::new(cfg.clone(), Cache::new(dir.clone()))
    }

    fn inside(&self) -> impl Fn() -> DeviceNet {
        self.net(INSIDE, Some(self.block("198.51.100.2/24")))
    }

    fn outbox(&self, ids: &[&str]) -> Arc<Mutex<Outbox>> {
        let mut o = Outbox::empty(&self.dir.join("outbox.json"));
        for id in ids {
            o.toggle(id);
        }
        o.save().unwrap();
        Arc::new(Mutex::new(o))
    }

    fn handshakes(&self) -> u32 {
        self.server.ctl.handshakes.load(Ordering::Relaxed)
    }

    fn datagrams(&self) -> u64 {
        self.server.ctl.received.load(Ordering::Relaxed)
    }

    fn mute(&self, on: bool) {
        self.server.ctl.mute.store(on, Ordering::Relaxed);
    }
}

/// Wi-Fi that is always there.
struct Up;
impl Wifi for Up {
    fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), WifiError> {
        f();
        Ok(())
    }
}

fn worker(
    make: impl FnMut() -> DeviceNet + Send + 'static,
    outbox: &Arc<Mutex<Outbox>>,
) -> (NetHandle, mpsc::Receiver<NetDone>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let h = NetHandle::spawn(make, Up, Arc::clone(outbox), Duration::ZERO, move |d| {
        let _ = lock(&tx).send(d);
    });
    (h, rx)
}

#[track_caller]
fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "waited for {what}");
        std::thread::sleep(ms(2));
    }
}

/// Queue `jobs` in one window and wait until it has closed.
fn run_window(h: &NetHandle, jobs: Vec<Job>) {
    for j in jobs {
        h.enqueue(j);
    }
    wait_for("the window", || h.idle());
}

#[test]
fn nothing_connects_in_the_clear() {
    let b = bed("clear", false);
    b.mute(true);
    let host = TcpListener::bind("127.0.0.1:0").unwrap();
    host.set_nonblocking(true).unwrap();
    let port = host.local_addr().unwrap().port();
    let ip = format!("http://127.0.0.1:{port}");
    let name = format!("http://localhost:{port}");
    let mut no_key = b.block("127.0.0.2/8");
    no_key["private_key_file"] = json!(b.dir.join("missing"));
    let unusable = "block in config.json is not usable";
    let outside = "not a numeric address in the tunnel subnet";
    for (base, block, why, handshake) in [
        (&ip, Value::Null, unusable, false),
        (&ip, json!({ "endpoint": 1 }), unusable, false),
        (&ip, no_key, unusable, false),
        (&ip, b.block("198.51.100.2/24"), outside, false),
        (&name, b.block("127.0.0.2/8"), outside, false),
        // here the URL is allowed, but there is no session
        (&ip, b.block("127.0.0.2/8"), "this device's clock", true),
    ] {
        let before = b.datagrams();
        let window = b.net(base, Some(block));
        let mut net = window().with_limit(ms(200));
        let stop = AtomicBool::new(false);
        let e = net.post_read("a", true, &stop).unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(e.starts_with("io error: refused: "), !handshake, "{e}");
        assert!(!e.contains("s3cret"));
        assert!(!net.fetch_item("a", &stop).json);
        net.refresh(&stop);
        assert!(!net.refresh_books(&stop));
        // outside a window there is no value to call; the next window is refused as well
        net = window().with_limit(ms(200));
        assert!(net.post_read("a", true, &stop).is_err());
        let e = host.accept().map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WouldBlock, "{why}");
        wait_for("the initiation", || (b.datagrams() > before) == handshake);
    }
}

#[test]
fn without_the_block_calls_are_plain_tcp() {
    let b = bed("plain", false);
    let host = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", host.local_addr().unwrap());
    let served = std::thread::spawn(move || {
        let (mut c, _) = host.accept().unwrap();
        let mut got = Vec::new();
        while !got.ends_with(b"{\"read\":true}") {
            let mut buf = [0; 512];
            let n = c.read(&mut buf).unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        c.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
    });
    let r = b.net(&base, None)().post_read("a", true, &AtomicBool::new(false));
    assert_eq!(r, Ok(204));
    served.join().unwrap();
    assert_eq!(b.datagrams(), 0);
}

#[test]
fn each_window_handshakes_once_and_starts_with_a_write_or_a_read() {
    let b = bed("windows", false);
    let outbox = b.outbox(&["gone", "m"]);
    let inside = b.inside();
    // One `cc.db` row, so the refresh has an id to look up.
    let rows = Arc::new(Mutex::new(Some(vec!["x".to_string()])));
    let (h, _rx) = worker(move || inside().with_shelf_ids(Arc::clone(&rows)), &outbox);
    run_window(&h, vec![Job::Refresh]);
    let hits = std::mem::take(&mut *lock(&b.hits));
    assert_eq!(hits[0], "POST /reading/gone/read HTTP/1.1");
    assert_eq!(hits[1], "POST /reading/m/read HTTP/1.1");
    assert_eq!(hits[2], "GET /api/w HTTP/1.1");
    assert_eq!(hits.len(), 8, "2 writes, 5 feeds, the books lookup");
    assert!(!lock(&outbox).pending(), "sent, or gone by the 404");
    assert_eq!(b.handshakes(), 1);
    run_window(&h, vec![Job::Fetch("a".into())]);
    assert_eq!(*lock(&b.hits), ["GET /reading/a.json HTTP/1.1"]);
    assert_eq!(b.handshakes(), 2);
}

#[test]
fn blocked_udp_costs_one_timeout_and_keeps_the_outbox() {
    let b = bed("blocked", false);
    b.mute(true);
    let outbox = b.outbox(&["x", "y", "z"]);
    let inside = b.inside();
    let (h, rx) = worker(move || inside().with_limit(ms(400)), &outbox);
    let t0 = Instant::now();
    run_window(&h, vec![Job::Refresh]);
    // 9 calls: one that waits, and its single initiation
    assert!(t0.elapsed() >= ms(400));
    assert!(t0.elapsed() < ms(1200), "{:?}", t0.elapsed());
    assert_eq!(b.datagrams(), 1);
    assert_eq!(rx.try_recv(), Ok(NetDone::Refreshed(Ok(()))));
    assert!(lock(&outbox).pending());
    let kept = std::fs::read_to_string(b.dir.join("outbox.json")).unwrap();
    assert_eq!(kept, "{\"x\":true,\"y\":true,\"z\":true}\n");
    drop(h);
    // the next window tries again
    b.mute(false);
    let (h, _rx) = worker(b.inside(), &outbox);
    run_window(&h, vec![Job::Refresh]);
    assert!(!lock(&outbox).pending());
}

#[test]
fn a_forgotten_session_costs_one_call() {
    let b = bed("forgot", false);
    let mut net = b.inside()().with_limit(ms(1000));
    let stop = AtomicBool::new(false);
    assert_eq!(net.post_read("a", true, &stop), Ok(200));
    b.server.forget_sessions();
    let e = net.post_read("b", true, &stop).unwrap_err();
    assert!(e.contains("connect through the tunnel timed out"), "{e}");
    assert_eq!(net.post_read("c", true, &stop), Ok(200));
    assert_eq!(b.handshakes(), 2);
    let hits = lock(&b.hits).len();
    assert_eq!(hits, 2, "the failed write was not repeated");
}

/// Stop the worker once `busy`; its calls have their full 15 s timeouts.
fn stops_within_a_second(b: &Bed, writes: &[&str], busy: impl Fn() -> bool) {
    let outbox = b.outbox(writes);
    let (mut h, _rx) = worker(b.inside(), &outbox);
    h.enqueue(Job::Refresh);
    wait_for("the call", busy);
    std::thread::sleep(ms(100));
    let t0 = Instant::now();
    h.shutdown();
    // joined: the tunnel was dropped and the window has returned
    assert!(t0.elapsed() < ms(1000), "{:?}", t0.elapsed());
    assert_eq!(lock(&outbox).pending(), !writes.is_empty(), "kept");
}

#[test]
fn a_stop_ends_a_handshake() {
    for writes in [&["m", "n"][..], &[]] {
        let b = bed("stophs", false);
        b.mute(true);
        stops_within_a_second(&b, writes, || b.datagrams() > 0);
    }
}

#[test]
fn a_stop_ends_a_slow_body() {
    for writes in [&["m", "n"][..], &[]] {
        let b = bed("stopslow", true);
        stops_within_a_second(&b, writes, || !lock(&b.hits).is_empty());
        assert_eq!(lock(&b.hits).len(), 1, "nothing was sent after the stop");
    }
}

#[test]
fn a_stop_ends_a_list_request() {
    let b = bed("stoplist", true);
    let outbox = b.outbox(&[]);
    let (mut h, _rx) = worker(b.inside(), &outbox);
    h.enqueue(Job::Browse(feeds::models::BookListQuery::default()));
    wait_for("the call", || !lock(&b.hits).is_empty());
    std::thread::sleep(ms(100));
    let t0 = Instant::now();
    h.shutdown();
    assert!(t0.elapsed() < ms(1000), "{:?}", t0.elapsed());
    let hits = lock(&b.hits);
    assert!(hits[0].contains("/books/list"), "{hits:?}");
}
