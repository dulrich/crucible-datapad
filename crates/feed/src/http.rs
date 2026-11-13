//! Single-threaded HTTP/1.1 server over std `TcpListener`: bearer auth, an in-memory bundle
//! cache refreshed on request when older than the TTL, strict per-connection timeouts.

use crate::auth::{bearer, ct_eq};
use crate::bundle::Bundle;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// Bundle time-to-live in seconds.
pub const TTL_SECS: u64 = 300;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

fn resp(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.to_string(),
    }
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
type Clock = Box<dyn Fn() -> u64 + Send>;

pub struct Server {
    token: String,
    source: Source,
    clock: Clock,
    ttl: u64,
    cache: Option<Bundle>,
}

impl Server {
    /// `source(now)` builds a fresh bundle; `clock` returns epoch seconds.
    pub fn new(token: String, source: Source, clock: Clock, ttl: u64) -> Server {
        Server {
            token,
            source,
            clock,
            ttl,
            cache: None,
        }
    }

    fn refresh(&mut self) -> Result<&Bundle, Response> {
        let now = (self.clock)();
        let stale = self
            .cache
            .as_ref()
            .is_none_or(|b| now.saturating_sub(b.built_at) >= self.ttl);
        if stale {
            match (self.source)(now) {
                Ok(b) => {
                    eprintln!(
                        "datapad-feed: bundle rebuilt: {} items, {} skipped",
                        b.docs.len(),
                        b.skipped
                    );
                    self.cache = Some(b);
                }
                Err(e) => {
                    eprintln!("datapad-feed: bundle rebuild failed: {e}");
                    if self.cache.is_none() {
                        return Err(error(503, "source unavailable"));
                    }
                }
            }
        }
        self.cache
            .as_ref()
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
        let Some(stem) = name.strip_suffix(".json") else {
            return error(404, "not found");
        };
        if stem.is_empty()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return error(404, "not found");
        }
        let bundle = match self.refresh() {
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
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
            r.status,
            reason(r.status),
            r.body.len(),
            match r.status {
                401 => "WWW-Authenticate: Bearer\r\n",
                405 => "Allow: GET\r\n",
                _ => "",
            }
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(r.body.as_bytes());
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

    fn bundle(now: u64, tag: &str) -> Bundle {
        let mut b = Bundle {
            built_at: now,
            index_json: format!("{{\"items\":[],\"tag\":\"{tag}\"}}"),
            ..Bundle::default()
        };
        b.docs.insert("abc123".into(), "{\"id\":\"abc123\"}".into());
        b
    }

    fn server(clock: Arc<AtomicU64>, builds: Arc<AtomicU64>, fail: Arc<AtomicU64>) -> Server {
        let c2 = clock.clone();
        Server::new(
            "tok".into(),
            Box::new(move |now| {
                let n = builds.fetch_add(1, Ordering::SeqCst) + 1;
                if fail.load(Ordering::SeqCst) == 1 {
                    return Err("down".into());
                }
                Ok(bundle(now, &n.to_string()))
            }),
            Box::new(move || c2.load(Ordering::SeqCst)),
            TTL_SECS,
        )
    }

    fn fresh() -> (Server, Arc<AtomicU64>, Arc<AtomicU64>, Arc<AtomicU64>) {
        let (c, b, f) = (
            Arc::new(AtomicU64::new(1000)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
        );
        (server(c.clone(), b.clone(), f.clone()), c, b, f)
    }

    const AUTH: Option<&str> = Some("Bearer tok");

    #[test]
    fn auth_and_routing() {
        let (mut s, ..) = fresh();
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).status, 200);
        assert_eq!(
            s.handle("GET", "/reading/abc123.json", AUTH).body,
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
    fn cache_refreshes_after_ttl() {
        let (mut s, clock, builds, fail) = fresh();
        let first = s.handle("GET", "/reading/index.json", AUTH).body;
        assert!(first.contains("\"tag\":\"1\""));
        clock.store(1000 + TTL_SECS - 1, Ordering::SeqCst);
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).body, first);
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        clock.store(1000 + TTL_SECS, Ordering::SeqCst);
        assert!(s
            .handle("GET", "/reading/index.json", AUTH)
            .body
            .contains("\"tag\":\"2\""));
        // failed refresh keeps serving the stale bundle
        fail.store(1, Ordering::SeqCst);
        clock.store(1000 + 2 * TTL_SECS, Ordering::SeqCst);
        assert!(s
            .handle("GET", "/reading/index.json", AUTH)
            .body
            .contains("\"tag\":\"2\""));
    }

    #[test]
    fn unauthorized_requests_do_not_build() {
        let (mut s, _, builds, _) = fresh();
        s.handle("GET", "/reading/index.json", None);
        s.handle("POST", "/reading/index.json", AUTH);
        assert_eq!(builds.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn source_down_without_cache_is_503() {
        let (mut s, _, _, fail) = fresh();
        fail.store(1, Ordering::SeqCst);
        assert_eq!(s.handle("GET", "/reading/index.json", AUTH).status, 503);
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
}
