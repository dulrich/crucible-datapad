//! Single-threaded HTTP/1.1 server over std `TcpListener`: bearer auth, an in-memory bundle
//! swapped in by a background [`Builder`] (requests never wait on a rebuild), strict
//! per-connection timeouts.

use crate::auth::{bearer, ct_eq};
use crate::bundle::Bundle;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A bundle older than this is rebuilt even without a vault change (seconds).
pub const TTL_SECS: u64 = 300;
/// How often the builder checks the change counter.
pub const POLL: Duration = Duration::from_secs(10);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    /// The body as text (JSON routes).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

const JSON: &str = "application/json";
const PGM: &str = "image/x-portable-graymap";

fn resp(status: u16, body: &str) -> Response {
    Response {
        status,
        content_type: JSON,
        body: body.as_bytes().to_vec(),
    }
}

/// `<id>/img/<n>.pgm` -> `(id, n)`; `None` for anything else (traversal, non-numeric `n`).
fn parse_img_path(name: &str) -> Option<(&str, usize)> {
    let mut it = name.split('/');
    let (id, img, file) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || img != "img" || !valid_id(id) {
        return None;
    }
    let n = file.strip_suffix(".pgm")?;
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, n.parse().ok()?))
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn error(status: u16, msg: &str) -> Response {
    resp(status, &format!("{{\"error\":\"{msg}\"}}"))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

type Source = Box<dyn FnMut(u64) -> Result<Bundle, String> + Send>;
type Probe = Box<dyn FnMut() -> Result<u64, String> + Send>;
type Clock = Box<dyn Fn() -> u64 + Send>;

/// The bundle requests are answered from; swapped whole by the [`Builder`].
pub type Slot = Arc<Mutex<Option<Arc<Bundle>>>>;

/// Background rebuild policy, driven by [`Builder::step`] (pure apart from its closures). A
/// rebuild runs when there is no bundle yet, the source's change counter (cv `file_changed` /
/// `index_generation` notifications) moved since the last successful build, or the bundle is
/// `max_age` old (the per-day views roll over at midnight without a vault change). A failed
/// rebuild keeps serving the previous bundle. Requests never wait on a rebuild.
pub struct Builder {
    source: Source,
    probe: Probe,
    clock: Clock,
    max_age: u64,
    slot: Slot,
    built_gen: Option<u64>,
    /// Last probe outcome (probe failures are logged on the transition only).
    probe_ok: bool,
}

impl Builder {
    pub fn new(source: Source, probe: Probe, clock: Clock, max_age: u64, slot: Slot) -> Builder {
        Builder {
            source,
            probe,
            clock,
            max_age,
            slot,
            built_gen: None,
            probe_ok: true,
        }
    }

    /// One poll: rebuilds if due; returns whether a new bundle was installed.
    pub fn step(&mut self) -> bool {
        let now = (self.clock)();
        let built_at = self
            .slot
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|b| b.built_at));
        let gen = match (self.probe)() {
            Ok(g) => {
                if !self.probe_ok {
                    eprintln!("datapad-feed: change probe back");
                }
                self.probe_ok = true;
                Some(g)
            }
            Err(e) => {
                if self.probe_ok {
                    eprintln!("datapad-feed: change probe: {e} (age-based rebuilds only)");
                }
                self.probe_ok = false;
                None
            }
        };
        let due = match built_at {
            None => true,
            Some(t) if now.saturating_sub(t) >= self.max_age => true,
            Some(_) => gen.is_some() && gen != self.built_gen,
        };
        if !due {
            return false;
        }
        let start = Instant::now();
        match (self.source)(now) {
            Ok(b) => {
                eprintln!(
                    "datapad-feed: bundle rebuilt: {} items, {} skipped, changes {}, {} ms",
                    b.docs.len(),
                    b.skipped,
                    gen.map_or_else(|| "?".into(), |g| g.to_string()),
                    start.elapsed().as_millis()
                );
                if let Ok(mut s) = self.slot.lock() {
                    *s = Some(Arc::new(b));
                }
                self.built_gen = gen;
                true
            }
            Err(e) => {
                eprintln!("datapad-feed: bundle rebuild failed: {e}");
                false
            }
        }
    }

    /// Poll loop; never returns.
    pub fn run(mut self, every: Duration) {
        loop {
            self.step();
            std::thread::sleep(every);
        }
    }
}

pub struct Server {
    token: String,
    slot: Slot,
}

impl Server {
    /// Answers from whatever bundle `slot` holds (503 until the first build lands).
    pub fn new(token: String, slot: Slot) -> Server {
        Server { token, slot }
    }

    fn current(&self) -> Result<Arc<Bundle>, Response> {
        self.slot
            .lock()
            .ok()
            .and_then(|s| s.clone())
            .ok_or_else(|| error(503, "source unavailable"))
    }

    /// Pure request handler: method, path (query stripped), `Authorization` header value.
    pub fn handle(&mut self, method: &str, path: &str, auth: Option<&str>) -> Response {
        if method != "GET" {
            return error(405, "method not allowed");
        }
        let ok = auth
            .and_then(bearer)
            .is_some_and(|t| ct_eq(t.as_bytes(), self.token.as_bytes()));
        if !ok {
            return error(401, "unauthorized");
        }
        let path = path.split('?').next().unwrap_or("");
        let Some(name) = path.strip_prefix("/reading/") else {
            return error(404, "not found");
        };
        if name.contains('/') {
            let Some((id, n)) = parse_img_path(name) else {
                return error(404, "not found");
            };
            let bundle = match self.current() {
                Ok(b) => b,
                Err(r) => return r,
            };
            return match bundle.images.get(id).and_then(|v| v.get(n)) {
                Some(bytes) => Response {
                    status: 200,
                    content_type: PGM,
                    body: bytes.clone(),
                },
                None => error(404, "not found"),
            };
        }
        let Some(stem) = name.strip_suffix(".json") else {
            return error(404, "not found");
        };
        if !valid_id(stem) {
            return error(404, "not found");
        }
        let bundle = match self.current() {
            Ok(b) => b,
            Err(r) => return r,
        };
        if stem == "index" {
            return resp(200, &bundle.index_json);
        }
        match bundle.docs.get(stem) {
            Some(d) => resp(200, d),
            None => error(404, "not found"),
        }
    }

    /// Serves one connection: bounded read of the request head, one response, close.
    pub fn serve_one(&mut self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let r = match read_head(&mut stream) {
            Some(head) => match parse_head(&head) {
                Some((m, p, a)) => self.handle(&m, &p, a.as_deref()),
                None => error(400, "bad request"),
            },
            None => return,
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
            r.status,
            reason(r.status),
            r.content_type,
            r.body.len(),
            match r.status {
                401 => "WWW-Authenticate: Bearer\r\n",
                405 => "Allow: GET\r\n",
                _ => "",
            }
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&r.body);
        let _ = stream.flush();
    }

    /// Accept loop; never returns.
    pub fn serve(&mut self, listener: &TcpListener) {
        for conn in listener.incoming() {
            match conn {
                Ok(s) => self.serve_one(s),
                Err(e) => eprintln!("datapad-feed: accept: {e}"),
            }
        }
    }
}

/// Reads up to the blank line ending the request head; `None` on timeout, overflow or EOF.
fn read_head(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let start = Instant::now();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            return Some(buf);
        }
        if buf.len() > MAX_HEADER_BYTES || start.elapsed() > REQUEST_DEADLINE {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// `(method, path, authorization)` from a request head.
fn parse_head(head: &[u8]) -> Option<(String, String, Option<String>)> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    if !first.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let auth = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.trim().to_string());
    Some((method, path, auth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const PGM_BYTES: &[u8] = b"P5\n2 1\n255\n\x00\xff";

    fn bundle(now: u64, tag: &str) -> Bundle {
        let mut b = Bundle {
            built_at: now,
            index_json: format!("{{\"items\":[],\"tag\":\"{tag}\"}}"),
            ..Bundle::default()
        };
        b.docs.insert("abc123".into(), "{\"id\":\"abc123\"}".into());
        b.images.insert(
            "abc123".into(),
            Arc::new(vec![PGM_BYTES.to_vec(), b"P5\n1 1\n255\n\x11".to_vec()]),
        );
        b
    }

    fn fresh() -> (Server, Slot) {
        let slot: Slot = Arc::new(Mutex::new(Some(Arc::new(bundle(1000, "1")))));
        (Server::new("tok".into(), slot.clone()), slot)
    }

    /// A builder over fake clock / generation / source; returns the shared knobs.
    struct Rig {
        b: Builder,
        slot: Slot,
        clock: Arc<AtomicU64>,
        gen: Arc<AtomicU64>,
        builds: Arc<AtomicU64>,
        fail: Arc<AtomicU64>,
    }

    fn rig() -> Rig {
        let (clock, gen, builds, fail) = (
            Arc::new(AtomicU64::new(1000)),
            Arc::new(AtomicU64::new(7)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
        );
        let slot: Slot = Arc::new(Mutex::new(None));
        let (c2, g2, b2, f2) = (clock.clone(), gen.clone(), builds.clone(), fail.clone());
        let b = Builder::new(
            Box::new(move |now| {
                let n = b2.fetch_add(1, Ordering::SeqCst) + 1;
                if f2.load(Ordering::SeqCst) == 1 {
                    return Err("down".into());
                }
                Ok(bundle(now, &n.to_string()))
            }),
            Box::new(move || match g2.load(Ordering::SeqCst) {
                0 => Err("cv down".into()),
                g => Ok(g),
            }),
            Box::new(move || c2.load(Ordering::SeqCst)),
            TTL_SECS,
            slot.clone(),
        );
        Rig {
            b,
            slot,
            clock,
            gen,
            builds,
            fail,
        }
    }

    const AUTH: Option<&str> = Some("Bearer tok");

    #[test]
    fn auth_and_routing() {
        let (mut s, ..) = fresh();
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).status, 200);
        assert_eq!(
            s.handle("GET", "/reading/abc123.json", AUTH).text(),
            "{\"id\":\"abc123\"}"
        );
        assert_eq!(s.handle("GET", "/reading/index.json", None).status, 401);
        assert_eq!(
            s.handle("GET", "/reading/index.json", Some("Bearer nope"))
                .status,
            401
        );
        assert_eq!(
            s.handle("GET", "/reading/index.json", Some("Basic tok"))
                .status,
            401
        );
        assert_eq!(s.handle("GET", "/reading/zzz.json", AUTH).status, 404);
        assert_eq!(s.handle("GET", "/reading/..%2f.json", AUTH).status, 404);
        assert_eq!(s.handle("GET", "/other", AUTH).status, 404);
        assert_eq!(s.handle("GET", "/reading/abc123", AUTH).status, 404);
        assert_eq!(s.handle("POST", "/reading/index.json", AUTH).status, 405);
        assert_eq!(s.handle("GET", "/reading/index.json?x=1", AUTH).status, 200);
    }

    #[test]
    fn builder_rebuilds_on_generation_or_age_only() {
        let mut r = rig();
        let mut s = Server::new("tok".into(), r.slot.clone());
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).status, 503);
        assert!(r.b.step(), "first build");
        assert!(s
            .handle("GET", "/reading/index.json", AUTH)
            .text()
            .contains("\"tag\":\"1\""));
        assert!(!r.b.step(), "same generation, young bundle: no rebuild");
        r.gen.store(8, Ordering::SeqCst);
        assert!(r.b.step(), "generation moved");
        assert!(!r.b.step());
        r.clock.store(1000 + TTL_SECS, Ordering::SeqCst);
        assert!(r.b.step(), "max age");
        assert_eq!(r.builds.load(Ordering::SeqCst), 3);
        // a failed probe alone never rebuilds a young bundle
        r.gen.store(0, Ordering::SeqCst);
        assert!(!r.b.step());
        assert_eq!(r.builds.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn failed_rebuild_keeps_serving_previous() {
        let mut r = rig();
        let mut s = Server::new("tok".into(), r.slot.clone());
        r.fail.store(1, Ordering::SeqCst);
        assert!(!r.b.step());
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).status, 503);
        r.fail.store(0, Ordering::SeqCst);
        assert!(r.b.step());
        r.fail.store(1, Ordering::SeqCst);
        r.gen.store(9, Ordering::SeqCst);
        assert!(!r.b.step());
        assert!(s
            .handle("GET", "/reading/index.json", AUTH)
            .text()
            .contains("\"tag\":\"2\""));
        // the generation is retried until a build succeeds
        r.fail.store(0, Ordering::SeqCst);
        assert!(r.b.step());
    }

    #[test]
    fn requests_never_build() {
        let (mut s, _slot) = fresh();
        for _ in 0..3 {
            s.handle("GET", "/reading/index.json", AUTH);
            s.handle("GET", "/reading/index.json", None);
        }
        assert!(s
            .handle("GET", "/reading/index.json", AUTH)
            .text()
            .contains("\"tag\":\"1\""));
    }

    #[test]
    fn head_parsing() {
        let h = b"GET /reading/index.json HTTP/1.1\r\nHost: x\r\nauthorization: Bearer t\r\n\r\n";
        assert_eq!(
            parse_head(h),
            Some((
                "GET".into(),
                "/reading/index.json".into(),
                Some("Bearer t".into())
            ))
        );
        assert_eq!(parse_head(b"garbage\r\n\r\n"), None);
    }

    #[test]
    fn image_route_auth_and_404() {
        let (mut s, ..) = fresh();
        let r = s.handle("GET", "/reading/abc123/img/0.pgm", AUTH);
        assert_eq!(
            (r.status, r.content_type),
            (200, "image/x-portable-graymap")
        );
        assert_eq!(r.body, PGM_BYTES);
        assert_eq!(
            s.handle("GET", "/reading/abc123/img/1.pgm", AUTH).status,
            200
        );
        assert_eq!(
            s.handle("GET", "/reading/abc123/img/0.pgm", None).status,
            401
        );
        assert_eq!(
            s.handle("GET", "/reading/abc123/img/0.pgm", Some("Bearer no"))
                .status,
            401
        );
        for p in [
            "/reading/abc123/img/2.pgm",
            "/reading/zzz/img/0.pgm",
            "/reading/abc123/img/x.pgm",
            "/reading/abc123/img/-1.pgm",
            "/reading/abc123/img/.pgm",
            "/reading/abc123/img/0.json",
            "/reading/abc123/img/0",
            "/reading/abc123/img/0.pgm/x",
            "/reading/abc123/other/0.pgm",
            "/reading/../img/0.pgm",
            "/reading/abc123/../abc123/img/0.pgm",
            "/reading/abc123/img/..%2f0.pgm",
            "/reading//img/0.pgm",
        ] {
            assert_eq!(s.handle("GET", p, AUTH).status, 404, "{p}");
        }
        assert_eq!(
            s.handle("GET", "/reading/abc123/img/0.pgm?x=1", AUTH)
                .status,
            200
        );
    }

    #[test]
    fn image_route_over_real_socket_is_binary_safe() {
        use std::io::{Read, Write};
        let (mut s, ..) = fresh();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut out = Vec::new();
            for _ in 0..2 {
                let mut c = TcpStream::connect(addr).unwrap();
                c.write_all(
                    b"GET /reading/abc123/img/0.pgm HTTP/1.1\r\nAuthorization: Bearer tok\r\n\r\n",
                )
                .unwrap();
                let mut v = Vec::new();
                c.read_to_end(&mut v).unwrap();
                out.push(v);
            }
            out
        });
        for _ in 0..2 {
            let (c, _) = l.accept().unwrap();
            s.serve_one(c);
        }
        let got = t.join().unwrap();
        let v = &got[0];
        let split = v.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = std::str::from_utf8(&v[..split]).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert!(head.contains("Content-Type: image/x-portable-graymap"));
        assert!(head.contains(&format!("Content-Length: {}", PGM_BYTES.len())));
        assert_eq!(&v[split + 4..], PGM_BYTES);
        assert!(v[split + 4..].iter().any(|&b| b >= 0x80));
    }
}
