//! Single-threaded HTTP/1.1 server over std `TcpListener`: bearer auth, an in-memory bundle
//! swapped in by a background [`Builder`] (a rebuild never blocks requests, but a cold book parse
//! runs inside the request that asks for it: ~16 ms mean, measured with `datapad-feed probe-books`,
//! 108 books in 1.77 s), strict per-connection timeouts. GET serves the bundle; the one POST route, `/reading/<id>/read`,
//! writes the note's `read` frontmatter through the cv daemon (see [`Server::handle_post`]).

use crate::auth::{bearer, ct_eq};
use crate::away::AwaySlot;
use crate::books::Library;
use crate::bundle::{encode_source, Bundle, ImageSource, Stamp};
use crate::cv;
use crate::util::ByteLru;
use crate::wire::{self, Limits};
use feeds::models::FleetSummary;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod builder;
mod images;
mod route;

use builder::Clock;
pub use builder::{Builder, Slot};
pub use images::{ImageCache, ImageKey, Images, IMAGE_CACHE_BYTES, WARM_QUEUE, WARM_TOP};
use route::{error, resp, AwayRoute, BookRoute, ReadingRoute, Route, PGM};

/// A bundle older than this is rebuilt even without a vault change (seconds).
pub const TTL_SECS: u64 = 300;
/// How often the builder checks the change counter.
pub const POLL: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const LIMITS: Limits = Limits {
    max_head: 16 * 1024,
    deadline: Duration::from_secs(10),
    head_chunk: 1024,
    body_chunk: 256,
};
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

    /// The serve wiring: with `url`, spawns the `fleet-producer` thread polling it every
    /// [`FLEET_TTL_SECS`] and returns its slot for [`Server::with_fleet`]; without one (Fleet is
    /// opt-in) nothing is spawned and `None` leaves `/fleet.json` at its pre-first-fetch 503.
    pub fn spawn(url: Option<String>, clock: Clock) -> Result<Option<FleetSlot>, String> {
        let Some(url) = url else {
            return Ok(None);
        };
        let slot: FleetSlot = Arc::new(Mutex::new(None));
        let fleet = Fleet::new(Fleet::upstream(url), clock, FLEET_TTL_SECS, slot.clone());
        std::thread::Builder::new()
            .name("fleet-producer".into())
            .spawn(move || fleet.run(Duration::from_secs(FLEET_TTL_SECS)))
            .map_err(|e| format!("spawn fleet producer: {e}"))?;
        Ok(Some(slot))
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
    images: Images,
    books: Option<Arc<Library>>,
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
            images: Images::default(),
            books: None,
        }
    }

    /// Encodes note images through `images` (shared with the [`Builder`]'s warming).
    pub fn with_images(mut self, images: Images) -> Server {
        self.images = images;
        self
    }

    /// Serves `/fleet.json` from `slot` (filled by a [`Fleet`] producer thread).
    pub fn with_fleet(mut self, slot: FleetSlot) -> Server {
        self.fleet = Some(slot);
        self
    }

    /// [`Server::with_fleet`] when a producer was spawned ([`Fleet::spawn`]); `None` keeps the
    /// unwired 503.
    pub fn with_fleet_opt(self, slot: Option<FleetSlot>) -> Server {
        match slot {
            Some(slot) => self.with_fleet(slot),
            None => self,
        }
    }

    /// Serves `/books/*` from `lib` (without one the index is empty and every book 404s).
    pub fn with_books(mut self, lib: Arc<Library>) -> Server {
        self.books = Some(lib);
        self
    }

    fn respond_books(&self, route: &BookRoute<'_>) -> Response {
        let Some(lib) = self.books.as_ref() else {
            return match route {
                BookRoute::Index => resp(200, "{\"books\":[]}"),
                BookRoute::Manifest(..) | BookRoute::Section(..) | BookRoute::Image(..) => {
                    error(404, "not found")
                }
            };
        };
        let found = match *route {
            BookRoute::Index => return resp(200, &lib.index_json()),
            BookRoute::Manifest(id, rev) => lib.served(id, rev).map(|s| resp(200, &s.book_json)),
            BookRoute::Section(id, rev, n) => lib
                .served(id, rev)
                .and_then(|s| s.sections.get(n as usize).map(|b| resp(200, b))),
            BookRoute::Image(id, rev, n) => self.book_image(lib, id, rev, n),
        };
        found.unwrap_or_else(|| error(404, "not found"))
    }

    fn book_image(&self, lib: &Library, id: &str, rev: &str, n: u32) -> Option<Response> {
        let (path, stamp) = lib.locate(id, rev)?;
        // never another revision's bytes: the file must still be at this rev's stamp
        if crate::util::stamp(&path) != Some(stamp) {
            return None;
        }
        let member = lib.served(id, rev)?.images.get(n as usize)?.clone();
        let key = ImageKey::Member(path.clone(), member.clone(), rev.to_string());
        let body = self
            .images
            .get_or_encode(key, || Library::encode_image(&path, &member))?;
        Some(Response {
            status: 200,
            content_type: PGM,
            body,
        })
    }

    /// Serves `/away/*` from `slot` (503 until its first build lands, or without a slot).
    pub fn with_away(mut self, slot: AwaySlot) -> Server {
        self.away = Some(slot);
        self
    }

    fn respond_away(&self, route: &AwayRoute<'_>) -> Response {
        let Some(away) = self
            .away
            .as_ref()
            .and_then(|s| s.lock().ok().and_then(|a| a.clone()))
        else {
            return error(503, "source unavailable");
        };
        match *route {
            AwayRoute::Index => resp(200, &away.index_json),
            AwayRoute::Image(id, o) => match away.image(id, o) {
                Some(bytes) => Response {
                    status: 200,
                    content_type: PGM,
                    body: bytes.to_vec(),
                },
                None => error(404, "not found"),
            },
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
        match route {
            Route::MethodNotAllowed | Route::MarkRead(_) => error(405, "method not allowed"),
            _unauthorized if !self.authorized(auth) => error(401, "unauthorized"),
            Route::NotFound => error(404, "not found"),
            Route::Fleet => {
                let body = self
                    .fleet
                    .as_ref()
                    .and_then(|s| s.lock().ok().and_then(|b| b.clone()));
                match body {
                    Some(body) => resp(200, &body),
                    None => error(503, "source unavailable"),
                }
            }
            Route::Away(r) => self.respond_away(&r),
            Route::Books(r) => self.respond_books(&r),
            Route::Reading(r) => self.respond_reading(r),
        }
    }

    fn respond_reading(&mut self, route: ReadingRoute<'_>) -> Response {
        let bundle = match self.current() {
            Ok(b) => b,
            Err(r) => return r,
        };
        match route {
            ReadingRoute::Index => resp(200, &bundle.index_json),
            ReadingRoute::Doc(id) => match bundle.items.get(id) {
                Some(item) => {
                    self.images.warm(&item.images);
                    resp(200, &item.doc)
                }
                None => error(404, "not found"),
            },
            ReadingRoute::Image(id, n) => match bundle
                .items
                .get(id)
                .and_then(|item| item.images.get(n as usize))
                .and_then(|src| self.images.get(src))
            {
                Some(body) => Response {
                    status: 200,
                    content_type: PGM,
                    body,
                },
                None => error(404, "not found"),
            },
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
        extra: Vec<u8>,
        route: &Route<'_>,
        auth: Option<&str>,
        cl: Option<&str>,
        start: Instant,
    ) -> Response {
        let (id, len) = match self.precheck_post(route, auth, cl) {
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
        match wire::read_body(stream, extra, len, &LIMITS, start) {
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
        let Some((head, extra)) = wire::read_head(&mut stream, &LIMITS, start) else {
            return;
        };
        let r = match wire::parse_head(&head) {
            Some(h) => {
                let auth = wire::header(&h.headers, "authorization");
                match Route::parse(&h.method, &h.target) {
                    route @ Route::MarkRead(_) => {
                        let cl = wire::header(&h.headers, "content-length");
                        self.serve_post(&mut stream, extra, &route, auth, cl, start)
                    }
                    route => self.respond(route, auth),
                }
            }
            None => error(400, "bad request"),
        };
        let (before, after) = match r.status {
            401 => ("", "WWW-Authenticate: Bearer\r\n"),
            405 => ("", "Allow: GET\r\n"),
            _ => ("", ""),
        };
        wire::write_response(
            &mut stream,
            r.status,
            r.content_type,
            &r.body,
            before,
            after,
        );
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

#[cfg(test)]
mod testkit;

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::Orientation;
    use std::sync::atomic::{AtomicU64, Ordering};
    use testkit::*;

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
    fn fleet_without_url_spawns_nothing_and_answers_like_before_a_fetch() {
        // built the way `main.rs` builds it without `--fleet-url`
        let fslot = Fleet::spawn(None, Box::new(|| 0)).unwrap();
        assert!(fslot.is_none(), "no producer, no slot");
        let slot: Slot = Arc::new(Mutex::new(None));
        let mut s = Server::new("tok".into(), slot).with_fleet_opt(fslot);
        assert_eq!(s.handle("GET", "/fleet.json", None).status, 401);
        let r = s.handle("GET", "/fleet.json", AUTH);
        assert_eq!(
            (r.status, r.text()),
            (503, "{\"error\":\"source unavailable\"}".into())
        );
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
