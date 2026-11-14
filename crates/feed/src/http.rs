//! Single-threaded HTTP/1.1 server over std `TcpListener`: bearer auth, an in-memory bundle
//! swapped in by a background [`Builder`] (requests never wait on a rebuild), strict
//! per-connection timeouts. GET serves the bundle; the one POST route, `/reading/<id>/read`,
//! writes the note's `read` frontmatter through the cv daemon (see [`Server::handle_post`]).

use crate::auth::{bearer, ct_eq};
use crate::away::AwaySlot;
use crate::bundle::Bundle;
use crate::cv;
use feeds::models::{parse_away_src, parse_image_src, valid_item_id, FleetSummary, Orientation};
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
/// Largest accepted `POST` body (`{"read":true}` is 13 bytes).
pub const MAX_BODY_BYTES: usize = 256;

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

/// `/reading/<id>/read` -> `id` (query stripped); `None` for any other path.
fn post_id(path: &str) -> Option<&str> {
    let path = path.split('?').next()?;
    let id = path.strip_prefix("/reading/")?.strip_suffix("/read")?;
    valid_item_id(id).then_some(id)
}

/// What a request addresses, parsed once from method + path (query stripped).
#[derive(Debug, PartialEq, Eq)]
enum Route<'a> {
    Index,
    Doc(&'a str),
    Image(&'a str, u32),
    MarkRead(&'a str),
    Fleet,
    AwayIndex,
    AwayImage(&'a str, Orientation),
    NotFound,
    MethodNotAllowed,
}

impl<'a> Route<'a> {
    /// `POST` of the mark-read path is the one write route; every other non-`GET` is
    /// [`Route::MethodNotAllowed`]; a `GET` of anything unknown is [`Route::NotFound`].
    fn parse(method: &str, path: &'a str) -> Route<'a> {
        if method == "POST" {
            if let Some(id) = post_id(path) {
                return Route::MarkRead(id);
            }
        }
        if method != "GET" {
            return Route::MethodNotAllowed;
        }
        let path = path.split('?').next().unwrap_or("");
        if path == "/fleet.json" {
            return Route::Fleet;
        }
        if let Some(rest) = path.strip_prefix("/away/") {
            if rest == "index.json" {
                return Route::AwayIndex;
            }
            return parse_away_src(rest).map_or(Route::NotFound, |(id, o)| Route::AwayImage(id, o));
        }
        let Some(name) = path.strip_prefix("/reading/") else {
            return Route::NotFound;
        };
        if name.contains('/') {
            return parse_image_src(name).map_or(Route::NotFound, |(id, n)| Route::Image(id, n));
        }
        match name.strip_suffix(".json") {
            Some("index") => Route::Index,
            Some(stem) if valid_item_id(stem) => Route::Doc(stem),
            _ => Route::NotFound,
        }
    }
}

fn error(status: u16, msg: &str) -> Response {
    resp(status, &serde_json::json!({ "error": msg }).to_string())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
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
                    b.items.len(),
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

/// Command Center `/api/fleet` default upstream for `GET /fleet.json`.
pub const DEFAULT_FLEET_URL: &str = "http://127.0.0.1:4730/api/fleet";
/// A fleet projection (or a failed attempt) younger than this is not refetched (seconds).
pub const FLEET_TTL_SECS: u64 = 30;
/// Upstream fetch timeout (connect and each read); bounds how long one request can block.
pub const FLEET_TIMEOUT: Duration = Duration::from_secs(3);

type FleetFetch = Box<dyn FnMut() -> Result<FleetSummary, String> + Send>;

/// The serialized `/fleet.json` body requests are answered from (`None` until the first
/// successful fetch: 503).
pub type FleetSlot = Arc<Mutex<Option<String>>>;

/// The `/fleet.json` producer, run on its own thread ([`Fleet::run`]): fetches at most once per
/// `ttl` (successes and failures alike, so device refreshes never fan out upstream) into a
/// [`FleetSlot`]. Requests only read the slot and never do upstream I/O. On upstream failure the
/// last good projection stays in the slot (its `checkedAt` shows its age); with none, 503.
pub struct Fleet {
    fetch: FleetFetch,
    clock: Clock,
    ttl: u64,
    slot: FleetSlot,
    tried_at: Option<u64>,
}

impl Fleet {
    pub fn new(fetch: FleetFetch, clock: Clock, ttl: u64, slot: FleetSlot) -> Fleet {
        Fleet {
            fetch,
            clock,
            ttl,
            slot,
            tried_at: None,
        }
    }

    /// The production fetch: GET `url`, project into a [`FleetSummary`].
    pub fn upstream(url: String) -> FleetFetch {
        Box::new(move || {
            let r = feeds::http::get_with(&url, FLEET_TIMEOUT, None).map_err(|e| e.to_string())?;
            let v: serde_json::Value =
                serde_json::from_slice(&r.body).map_err(|e| format!("fleet json: {e}"))?;
            Ok(FleetSummary::from_fleet(&v))
        })
    }

    /// One poll: fetches if the last attempt is `ttl` old (or none yet); returns whether a new
    /// projection was installed.
    pub fn step(&mut self) -> bool {
        let now = (self.clock)();
        if self
            .tried_at
            .is_some_and(|t| now.saturating_sub(t) < self.ttl)
        {
            return false;
        }
        self.tried_at = Some(now);
        match (self.fetch)() {
            Ok(s) => match serde_json::to_string(&s) {
                Ok(b) => {
                    if let Ok(mut slot) = self.slot.lock() {
                        *slot = Some(b);
                    }
                    true
                }
                Err(e) => {
                    eprintln!("datapad-feed: fleet encode: {e}");
                    false
                }
            },
            Err(e) => {
                eprintln!("datapad-feed: fleet upstream: {e}");
                false
            }
        }
    }

    /// Producer loop; never returns.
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
    fleet: Option<FleetSlot>,
    away: Option<AwaySlot>,
}

impl Server {
    /// Answers from whatever bundle `slot` holds (503 until the first build lands).
    /// `/fleet.json` is 503 until [`Server::with_fleet`] wires a producer.
    pub fn new(token: String, slot: Slot) -> Server {
        Server {
            token,
            slot,
            fleet: None,
            away: None,
        }
    }

    /// Serves `/fleet.json` from `slot` (filled by a [`Fleet`] producer thread).
    pub fn with_fleet(mut self, slot: FleetSlot) -> Server {
        self.fleet = Some(slot);
        self
    }

    /// Serves `/away/*` from `slot` (503 until its first build lands, or without a slot).
    pub fn with_away(mut self, slot: AwaySlot) -> Server {
        self.away = Some(slot);
        self
    }

    fn respond_away(&self, route: &Route<'_>) -> Response {
        let Some(away) = self
            .away
            .as_ref()
            .and_then(|s| s.lock().ok().and_then(|a| a.clone()))
        else {
            return error(503, "source unavailable");
        };
        match *route {
            Route::AwayIndex => resp(200, &away.index_json),
            Route::AwayImage(id, o) => match away.image(id, o) {
                Some(bytes) => Response {
                    status: 200,
                    content_type: PGM,
                    body: bytes.to_vec(),
                },
                None => error(404, "not found"),
            },
            _ => error(404, "not found"),
        }
    }

    fn current(&self) -> Result<Arc<Bundle>, Response> {
        self.slot
            .lock()
            .ok()
            .and_then(|s| s.clone())
            .ok_or_else(|| error(503, "source unavailable"))
    }

    /// Pure request handler: method, path (query stripped), `Authorization` header value.
    /// Order: method (405), bearer (401), then the route (503 / 404 / 200). The mark-read
    /// route is served only by [`Server::handle_post`]; here it is a 405 like any non-`GET`.
    pub fn handle(&mut self, method: &str, path: &str, auth: Option<&str>) -> Response {
        self.respond(Route::parse(method, path), auth)
    }

    fn respond(&mut self, route: Route<'_>, auth: Option<&str>) -> Response {
        if matches!(route, Route::MethodNotAllowed | Route::MarkRead(_)) {
            return error(405, "method not allowed");
        }
        if !self.authorized(auth) {
            return error(401, "unauthorized");
        }
        if route == Route::NotFound {
            return error(404, "not found");
        }
        if route == Route::Fleet {
            let body = self
                .fleet
                .as_ref()
                .and_then(|s| s.lock().ok().and_then(|b| b.clone()));
            return match body {
                Some(body) => resp(200, &body),
                None => error(503, "source unavailable"),
            };
        }
        if matches!(route, Route::AwayIndex | Route::AwayImage(..)) {
            return self.respond_away(&route);
        }
        let bundle = match self.current() {
            Ok(b) => b,
            Err(r) => return r,
        };
        match route {
            Route::Index => resp(200, &bundle.index_json),
            Route::Doc(id) => match bundle.items.get(id) {
                Some(item) => resp(200, &item.doc),
                None => error(404, "not found"),
            },
            Route::Image(id, n) => match bundle
                .items
                .get(id)
                .and_then(|item| item.images.get(n as usize))
            {
                Some(bytes) => Response {
                    status: 200,
                    content_type: PGM,
                    body: bytes.clone(),
                },
                None => error(404, "not found"),
            },
            _ => error(404, "not found"),
        }
    }

    fn authorized(&self, auth: Option<&str>) -> bool {
        auth.and_then(bearer)
            .is_some_and(|t| ct_eq(t.as_bytes(), self.token.as_bytes()))
    }

    /// Checks before the body is read, in order: bearer (401), `Content-Length` present and
    /// numeric (400), at most [`MAX_BODY_BYTES`] (413). Returns the item id and body length.
    /// Any other route is a 404 after the bearer check.
    fn precheck_post<'a>(
        &self,
        route: &Route<'a>,
        auth: Option<&str>,
        content_length: Option<&str>,
    ) -> Result<(&'a str, usize), Response> {
        if !self.authorized(auth) {
            return Err(error(401, "unauthorized"));
        }
        let Route::MarkRead(id) = *route else {
            return Err(error(404, "not found"));
        };
        let len = content_length
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| error(400, "bad content-length"))?;
        // all digits: a parse failure can only be overflow, i.e. far over the limit
        let len = len.parse::<usize>().unwrap_or(usize::MAX);
        if len > MAX_BODY_BYTES {
            return Err(error(413, "body too large"));
        }
        Ok((id, len))
    }

    /// After the body is read, in order: body shape (400), writes enabled (503), id in the
    /// current bundle (404), the cv write (200 / 409 / 502). Never waits on the builder.
    fn finish_post(&self, id: &str, body: &[u8]) -> Response {
        let Some(value) = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("read").and_then(serde_json::Value::as_bool))
        else {
            return error(400, "body must be {\"read\":true|false}");
        };
        let bundle = match self.current() {
            Ok(b) => b,
            Err(r) => return r,
        };
        let Some(socket) = bundle.write_socket.as_deref() else {
            return error(503, "writes disabled");
        };
        let Some(path) = bundle.items.get(id).map(|i| &i.path) else {
            return error(404, "not found");
        };
        let result = cv::Client::connect(socket)
            .map_err(cv::WriteError::Other)
            .and_then(|mut c| c.note_set_bool(path, "read", value));
        match result {
            Ok(hash) => resp(200, &serde_json::json!({ "hash": hash }).to_string()),
            Err(cv::WriteError::Held) => error(409, "note is held by a job"),
            Err(cv::WriteError::Other(e)) => {
                eprintln!("datapad-feed: mark-read write failed: {e}");
                error(502, "vault write failed")
            }
        }
    }

    /// Pure `POST /reading/<id>/read` handler over an already-read body.
    pub fn handle_post(
        &self,
        path: &str,
        auth: Option<&str>,
        content_length: Option<&str>,
        body: &[u8],
    ) -> Response {
        match self.precheck_post(&Route::parse("POST", path), auth, content_length) {
            Ok((id, len)) if body.len() == len => self.finish_post(id, body),
            Ok(_) => error(400, "body length mismatch"),
            Err(r) => r,
        }
    }

    fn serve_post(
        &self,
        stream: &mut TcpStream,
        head: &[u8],
        extra: &[u8],
        route: &Route<'_>,
        auth: Option<&str>,
        start: Instant,
    ) -> Response {
        let cl = header(head, "content-length");
        let (id, len) = match self.precheck_post(route, auth, cl.as_deref()) {
            Ok(x) => x,
            Err(r) => {
                // Take the (bounded) body the client is still sending so closing the socket
                // does not reset the connection and lose this response.
                let want = cl
                    .and_then(|c| c.trim().parse::<usize>().ok())
                    .unwrap_or(MAX_BODY_BYTES);
                drain(stream, want.min(1024).saturating_sub(extra.len()));
                return r;
            }
        };
        match read_body(stream, extra, len, start) {
            Some(body) => self.finish_post(id, &body),
            None => error(400, "bad request body"),
        }
    }

    /// Serves one connection: bounded read of the request head (and, for the mark-read POST,
    /// its body, within the same deadline), one response, close.
    pub fn serve_one(&mut self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let start = Instant::now();
        let r = match read_head(&mut stream, start) {
            Some(buf) => {
                let split = buf
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map_or(buf.len(), |i| i + 4);
                let (head, extra) = buf.split_at(split);
                match parse_head(head) {
                    Some((m, p, a)) => match Route::parse(&m, &p) {
                        route @ Route::MarkRead(_) => {
                            self.serve_post(&mut stream, head, extra, &route, a.as_deref(), start)
                        }
                        route => self.respond(route, a.as_deref()),
                    },
                    None => error(400, "bad request"),
                }
            }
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
fn read_head(stream: &mut TcpStream, start: Instant) -> Option<Vec<u8>> {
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

/// Reads exactly `len` body bytes (`extra` = bytes already received after the head); `None` on
/// timeout, EOF or when the deadline since `start` passes.
fn read_body(stream: &mut TcpStream, extra: &[u8], len: usize, start: Instant) -> Option<Vec<u8>> {
    let mut body = extra.to_vec();
    body.truncate(len);
    let mut chunk = [0u8; 256];
    while body.len() < len {
        if start.elapsed() > REQUEST_DEADLINE {
            return None;
        }
        let want = (len - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..want]) {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    Some(body)
}

/// Best-effort discard of up to `n` more bytes (short timeout; never an error).
fn drain(stream: &mut TcpStream, mut n: usize) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let mut chunk = [0u8; 256];
    while n > 0 {
        match stream.read(&mut chunk[..n.min(256)]) {
            Ok(0) | Err(_) => return,
            Ok(k) => n -= k,
        }
    }
}

/// First header named `name` (case-insensitive) in a request head.
fn header(head: &[u8], name: &str) -> Option<String> {
    let text = std::str::from_utf8(head).ok()?;
    text.split("\r\n")
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim().to_string())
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
    use crate::bundle::Item;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const PGM_BYTES: &[u8] = b"P5\n2 1\n255\n\x00\xff";

    fn bundle(now: u64, tag: &str) -> Bundle {
        let mut b = Bundle {
            built_at: now,
            index_json: format!("{{\"items\":[],\"tag\":\"{tag}\"}}"),
            ..Bundle::default()
        };
        b.items.insert(
            "abc123".into(),
            Item {
                doc: "{\"id\":\"abc123\"}".into(),
                images: Arc::new(vec![PGM_BYTES.to_vec(), b"P5\n1 1\n255\n\x11".to_vec()]),
                ..Item::default()
            },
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
    fn fleet_route_auth_ttl_and_upstream_down() {
        let (calls, up, clock) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(1000)),
        );
        let (c2, u2, k2) = (calls.clone(), up.clone(), clock.clone());
        let fslot: FleetSlot = Arc::new(Mutex::new(None));
        let mut fleet = Fleet::new(
            Box::new(move || {
                c2.fetch_add(1, Ordering::SeqCst);
                match u2.load(Ordering::SeqCst) {
                    0 => Err("connection refused".into()),
                    n => Ok(FleetSummary {
                        running: n as u32,
                        ..FleetSummary::default()
                    }),
                }
            }),
            Box::new(move || k2.load(Ordering::SeqCst)),
            FLEET_TTL_SECS,
            fslot.clone(),
        );
        // no bundle yet: /fleet.json does not depend on the reading build
        let slot: Slot = Arc::new(Mutex::new(None));
        let mut s = Server::new("tok".into(), slot).with_fleet(fslot);
        assert_eq!(s.handle("GET", "/fleet.json", None).status, 401);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "requests never fetch");
        assert_eq!(s.handle("POST", "/fleet.json", AUTH).status, 405);
        // the producer's first attempt fails: still 503, and the failed attempt is rate-limited
        assert!(!fleet.step());
        let r = s.handle("GET", "/fleet.json", AUTH);
        assert_eq!(
            (r.status, r.text()),
            (503, "{\"error\":\"source unavailable\"}".into())
        );
        assert!(!fleet.step());
        assert_eq!(s.handle("GET", "/fleet.json", AUTH).status, 503);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        up.store(4, Ordering::SeqCst);
        clock.store(1000 + FLEET_TTL_SECS, Ordering::SeqCst);
        assert!(fleet.step());
        let r = s.handle("GET", "/fleet.json?x=1", AUTH);
        assert_eq!(r.status, 200);
        let got: FleetSummary = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(got.running, 4);
        // upstream down again after the TTL: the last good projection is served
        up.store(0, Ordering::SeqCst);
        clock.store(1000 + 2 * FLEET_TTL_SECS, Ordering::SeqCst);
        assert!(!fleet.step());
        assert_eq!(s.handle("GET", "/fleet.json", AUTH).text(), r.text());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        // without a producer: 503
        let (mut bare, ..) = fresh();
        assert_eq!(bare.handle("GET", "/fleet.json", AUTH).status, 503);
    }

    #[test]
    fn blocking_fleet_fetch_does_not_delay_the_handler() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let fslot: FleetSlot = Arc::new(Mutex::new(None));
        let fleet = Fleet::new(
            Box::new(move || {
                started_tx.send(()).ok();
                rx.recv().ok(); // blocks until released
                Ok(FleetSummary::default())
            }),
            Box::new(|| 1),
            FLEET_TTL_SECS,
            fslot.clone(),
        );
        let producer = std::thread::spawn(move || {
            let mut fleet = fleet;
            fleet.step()
        });
        started_rx.recv().unwrap(); // the fetch is now in flight and blocked
        let slot: Slot = Arc::new(Mutex::new(None));
        let mut s = Server::new("tok".into(), slot).with_fleet(fslot);
        let t = Instant::now();
        assert_eq!(s.handle("GET", "/fleet.json", AUTH).status, 503);
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "handler waited on the fetch"
        );
        tx.send(()).unwrap();
        assert!(producer.join().unwrap());
        assert_eq!(s.handle("GET", "/fleet.json", AUTH).status, 200);
    }

    #[test]
    fn post_check_order_without_cv() {
        let (s, slot) = fresh();
        let path = "/reading/abc123/read";
        let ok: &[u8] = br#"{"read":true}"#;
        let cl = Some("13");
        assert_eq!(s.handle_post(path, None, cl, ok).status, 401);
        assert_eq!(s.handle_post(path, AUTH, None, ok).status, 400);
        assert_eq!(s.handle_post(path, AUTH, Some("-1"), ok).status, 400);
        assert_eq!(
            s.handle_post(path, AUTH, Some("257"), &[b' '; 257]).status,
            413
        );
        assert_eq!(
            s.handle_post(path, AUTH, Some("99999999999999999999999"), ok)
                .status,
            413
        );
        assert_eq!(s.handle_post(path, AUTH, Some("4"), b"nope").status, 400);
        assert_eq!(s.handle_post(path, AUTH, Some("5"), b"{}   ").status, 400);
        // fresh() has no write socket: 503 before any id lookup
        let r = s.handle_post("/reading/zzz/read", AUTH, cl, ok);
        assert_eq!(
            (r.status, r.text()),
            (503, "{\"error\":\"writes disabled\"}".into())
        );
        // writes on, unknown id: 404 (no cv connection is attempted)
        let mut b = bundle(1000, "1");
        b.write_socket = Some("/nonexistent/cv.sock".into());
        b.items.get_mut("abc123").unwrap().path = "in/a.md".into();
        *slot.lock().unwrap() = Some(Arc::new(b));
        assert_eq!(s.handle_post("/reading/zzz/read", AUTH, cl, ok).status, 404);
        // known id but the daemon is unreachable: 502
        assert_eq!(s.handle_post(path, AUTH, cl, ok).status, 502);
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

    #[test]
    fn away_routes() {
        use crate::away::Away;
        let away: AwaySlot = Arc::new(Mutex::new(None));
        let mut s = Server::new("tok".into(), Arc::new(Mutex::new(None))).with_away(away.clone());
        let ok = Some("Bearer tok");
        assert_eq!(
            s.handle("GET", "/away/index.json", ok).status,
            503,
            "before first build"
        );
        let mut images = std::collections::HashMap::new();
        images.insert(
            ("ab12".to_string(), Orientation::Portrait),
            Arc::new(PGM_BYTES.to_vec()),
        );
        *away.lock().unwrap() = Some(Arc::new(Away {
            index_json: "{\"gallery\":[],\"quotes\":[]}".into(),
            images,
            ..Away::default()
        }));
        assert_eq!(s.handle("GET", "/away/index.json", None).status, 401);
        assert_eq!(s.handle("POST", "/away/index.json", ok).status, 405);
        let r = s.handle("GET", "/away/index.json?x=1", ok);
        assert_eq!(r.status, 200);
        assert_eq!(r.text(), "{\"gallery\":[],\"quotes\":[]}");
        let r = s.handle("GET", "/away/ab12/portrait.pgm", ok);
        assert_eq!((r.status, r.content_type), (200, PGM));
        assert_eq!(r.body, PGM_BYTES);
        for p in [
            "/away/ab12/landscape.pgm",
            "/away/zz/portrait.pgm",
            "/away/ab12/square.pgm",
            "/away/../x",
            "/away/",
        ] {
            assert_eq!(s.handle("GET", p, ok).status, 404, "{p}");
        }
        // no away producer wired: 503, like /fleet.json
        let mut bare = Server::new("tok".into(), Arc::new(Mutex::new(None)));
        assert_eq!(bare.handle("GET", "/away/index.json", ok).status, 503);
    }
}
