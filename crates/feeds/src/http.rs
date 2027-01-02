//! Minimal std-only HTTP/1.1 client: `http://host:port/path?query` only, `Connection: close`.
//! [`get_with`] and [`over_tcp`] run over plain TCP; a caller with its own stream renders a
//! [`Request`] and runs the same exchange over that.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Bodies larger than this are rejected (device memory guard).
const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(&self) -> Result<&str, HttpError> {
        std::str::from_utf8(&self.body)
            .map_err(|_| HttpError::Malformed("body is not UTF-8".into()))
    }
}

#[derive(Debug)]
pub enum HttpError {
    /// Bad URL or unsupported scheme.
    Url(String),
    Io(std::io::Error),
    Timeout,
    Status(u16),
    Malformed(String),
    /// The caller's own rules forbid this request: nothing was sent.
    Refused(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HttpError::Url(s) => write!(f, "bad url: {s}"),
            HttpError::Io(e) => write!(f, "io error: {e}"),
            HttpError::Timeout => write!(f, "timed out"),
            HttpError::Status(c) => write!(f, "http status {c}"),
            HttpError::Malformed(s) => write!(f, "malformed response: {s}"),
            HttpError::Refused(s) => write!(f, "io error: refused: {s}"),
        }
    }
}

impl std::error::Error for HttpError {}

fn io_err(e: std::io::Error) -> HttpError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => HttpError::Timeout,
        _ => HttpError::Io(e),
    }
}

/// Split `http://host[:port]/path?query` into (host, port, path-and-query).
pub fn parse_url(url: &str) -> Result<(String, u16, String), HttpError> {
    if url.starts_with("https://") {
        return Err(HttpError::Url(
            "https:// is not supported (plain http only)".into(),
        ));
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| HttpError::Url(format!("expected http:// url, got {url:?}")))?;
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match auth.rsplit_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>()
                .map_err(|_| HttpError::Url(format!("bad port {p:?}")))?,
        ),
        None => (auth, 80),
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '@') {
        return Err(HttpError::Url(format!("bad host in {url:?}")));
    }
    if path.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(HttpError::Url(
            "whitespace or control character in path".into(),
        ));
    }
    Ok((host.to_string(), port, path.to_string()))
}

/// GET with an optional bearer token. `timeout` bounds connect and each read.
pub fn get_with(url: &str, timeout: Duration, bearer: Option<&str>) -> Result<Response, HttpError> {
    over_tcp(&Request::get(url, bearer)?, timeout)
}

/// One checked request, ready to send over any connected stream. It holds the bearer token, so it
/// has no `Debug`.
pub struct Request {
    host: String,
    port: u16,
    text: String,
}

impl Request {
    pub fn get(url: &str, bearer: Option<&str>) -> Result<Request, HttpError> {
        Request::new("GET", url, bearer, None)
    }

    /// POST a JSON `body` (sent with `Content-Type: application/json` and `Content-Length`).
    pub fn post_json(url: &str, bearer: Option<&str>, body: &str) -> Result<Request, HttpError> {
        Request::new("POST", url, bearer, Some(body))
    }

    fn new(
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> Result<Request, HttpError> {
        let (host, port, path) = parse_url(url)?;
        if let Some(t) = bearer {
            if t.contains(|c: char| c.is_control()) {
                return Err(HttpError::Url("control character in bearer token".into()));
            }
        }
        let mut text = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\n");
        if let Some(t) = bearer {
            text.push_str(&format!("Authorization: Bearer {t}\r\n"));
        }
        if let Some(b) = body {
            text.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                b.len()
            ));
        }
        text.push_str("\r\n");
        text.push_str(body.unwrap_or(""));
        Ok(Request { host, port, text })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Send the request and read the raw answer (for [`parse_response`]) until the server closes,
    /// bounded in size. The stream's own error comes back unchanged.
    pub fn exchange(&self, s: &mut (impl Read + Write)) -> std::io::Result<Vec<u8>> {
        s.write_all(self.text.as_bytes())?;
        let mut raw = Vec::new();
        s.take(MAX_BODY as u64 + 65536).read_to_end(&mut raw)?;
        Ok(raw)
    }
}

/// Send `req` over plain TCP. `timeout` bounds connect and each read. Non-2xx is `HttpError::Status`.
pub fn over_tcp(req: &Request, timeout: Duration) -> Result<Response, HttpError> {
    let addr = (req.host.as_str(), req.port)
        .to_socket_addrs()
        .map_err(HttpError::Io)?
        .next()
        .ok_or_else(|| HttpError::Url(format!("no address for {}", req.host)))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(io_err)?;
    s.set_read_timeout(Some(timeout)).map_err(HttpError::Io)?;
    s.set_write_timeout(Some(timeout)).map_err(HttpError::Io)?;
    parse_response(&req.exchange(&mut s).map_err(io_err)?)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// Parse a complete raw response (the connection was read to EOF).
pub fn parse_response(raw: &[u8]) -> Result<Response, HttpError> {
    let mal = |s: &str| HttpError::Malformed(s.to_string());
    let hend = find(raw, b"\r\n\r\n").ok_or_else(|| mal("no header terminator"))?;
    let head = std::str::from_utf8(&raw[..hend]).map_err(|_| mal("non-UTF-8 headers"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(mal("bad status line"));
    }
    let status: u16 = parts
        .next()
        .and_then(|c| (c.len() == 3).then(|| c.parse().ok()).flatten())
        .ok_or_else(|| mal("bad status code"))?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for l in lines {
        let (k, v) = l.split_once(':').ok_or_else(|| mal("bad header line"))?;
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            content_length = Some(v.parse().map_err(|_| mal("bad content-length"))?);
        } else if k.eq_ignore_ascii_case("transfer-encoding")
            && v.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    if !(200..300).contains(&status) {
        return Err(HttpError::Status(status));
    }
    let payload = &raw[hend + 4..];
    let body = if chunked {
        decode_chunked(payload)?
    } else if let Some(n) = content_length {
        if payload.len() < n {
            return Err(mal("body shorter than content-length"));
        }
        payload[..n].to_vec()
    } else {
        payload.to_vec()
    };
    if body.len() > MAX_BODY {
        return Err(mal("body too large"));
    }
    Ok(Response { status, body })
}

fn decode_chunked(mut p: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mal = |s: &str| HttpError::Malformed(s.to_string());
    let mut out = Vec::new();
    loop {
        let eol = find(p, b"\r\n").ok_or_else(|| mal("truncated chunk header"))?;
        let line = std::str::from_utf8(&p[..eol]).map_err(|_| mal("bad chunk size"))?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        if size_str.is_empty() || size_str.len() > 8 {
            return Err(mal("bad chunk size"));
        }
        let size = usize::from_str_radix(size_str, 16).map_err(|_| mal("bad chunk size"))?;
        p = &p[eol + 2..];
        if size == 0 {
            return Ok(out); // trailers ignored
        }
        if p.len() < size + 2 || &p[size..size + 2] != b"\r\n" {
            return Err(mal("truncated chunk"));
        }
        out.extend_from_slice(&p[..size]);
        if out.len() > MAX_BODY {
            return Err(mal("body too large"));
        }
        p = &p[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    const T: Duration = Duration::from_secs(2);

    fn get(url: &str, timeout: Duration) -> Result<Response, HttpError> {
        get_with(url, timeout, None)
    }

    fn post_json_with(
        url: &str,
        timeout: Duration,
        bearer: Option<&str>,
        body: &str,
    ) -> Result<Response, HttpError> {
        over_tcp(&Request::post_json(url, bearer, body)?, timeout)
    }

    /// Serve one connection: capture the request head, write `reply`, optionally stall.
    fn serve(reply: Vec<u8>, stall: bool) -> (String, mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut head = Vec::new();
            while find(&head, b"\r\n\r\n").is_none() {
                let n = c.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
            if stall {
                thread::sleep(Duration::from_millis(1500));
            } else {
                let _ = c.write_all(&reply);
            }
        });
        (url, rx)
    }

    #[test]
    fn content_length_body() {
        let (u, rx) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".to_vec(),
            false,
        );
        let r = get(&format!("{u}/x?a=1"), T).unwrap();
        assert_eq!(r.text().unwrap(), "hello");
        let head = rx.recv().unwrap();
        assert!(head.starts_with("GET /x?a=1 HTTP/1.1\r\n"));
        assert!(head.contains("Connection: close"));
        assert!(!head.contains("Authorization"));
    }

    #[test]
    fn chunked_multi_chunk() {
        let (u, _) = serve(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n".to_vec(),
            false,
        );
        assert_eq!(get(&u, T).unwrap().text().unwrap(), "hello world");
    }

    #[test]
    fn read_to_eof_without_length() {
        let (u, _) = serve(b"HTTP/1.1 200 OK\r\n\r\nuntil eof".to_vec(), false);
        assert_eq!(get(&u, T).unwrap().text().unwrap(), "until eof");
    }

    #[test]
    fn stalled_server_times_out() {
        let (u, _) = serve(Vec::new(), true);
        let e = get(&u, Duration::from_millis(200)).unwrap_err();
        assert!(matches!(e, HttpError::Timeout), "{e:?}");
    }

    #[test]
    fn non_2xx_is_status_error() {
        let (u, _) = serve(
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec(),
            false,
        );
        assert!(matches!(get(&u, T).unwrap_err(), HttpError::Status(503)));
    }

    #[test]
    fn post_json_sends_body_and_headers() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let u = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while !got.ends_with(b"{\"read\":true}") {
                let n = c.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(String::from_utf8_lossy(&got).into_owned());
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n{\"hash\":\"h\"}");
        });
        let r = post_json_with(
            &format!("{u}/reading/a/read"),
            T,
            Some("tk"),
            r#"{"read":true}"#,
        )
        .unwrap();
        assert_eq!(r.text().unwrap(), r#"{"hash":"h"}"#);
        let req = rx.recv().unwrap();
        assert!(
            req.starts_with("POST /reading/a/read HTTP/1.1\r\n"),
            "{req}"
        );
        assert!(req.contains("Authorization: Bearer tk\r\n"));
        assert!(req.contains("Content-Type: application/json\r\n"));
        assert!(req.contains("Content-Length: 13\r\n"));
        assert!(req.ends_with("\r\n\r\n{\"read\":true}"));
    }

    #[test]
    fn bearer_header_sent() {
        let (u, rx) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
            false,
        );
        get_with(&u, T, Some("s3cret")).unwrap();
        assert!(rx
            .recv()
            .unwrap()
            .contains("Authorization: Bearer s3cret\r\n"));
    }

    #[test]
    fn rejects_https_and_bad_urls() {
        assert!(matches!(get("https://h/x", T), Err(HttpError::Url(m)) if m.contains("https")));
        assert!(matches!(get("ftp://h", T), Err(HttpError::Url(_))));
        assert!(matches!(
            get("http://h:notaport/", T),
            Err(HttpError::Url(_))
        ));
        assert!(matches!(get("http:///x", T), Err(HttpError::Url(_))));
    }

    #[test]
    fn parse_url_defaults() {
        assert_eq!(parse_url("http://h").unwrap(), ("h".into(), 80, "/".into()));
        assert_eq!(
            parse_url("http://h:8/a?b=c").unwrap(),
            ("h".into(), 8, "/a?b=c".into())
        );
    }

    #[test]
    fn malformed_never_panics() {
        for raw in [
            &b""[..],
            b"garbage",
            b"HTTP/1.1\r\n\r\n",
            b"HTTP/1.1 abc OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nbadheader\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nhi\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhi",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffff\r\n",
        ] {
            assert!(
                parse_response(raw).is_err(),
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }
}
