//! The server-side HTTP/1.1 wire layer shared by the feed server and the annotator: bounded
//! request-head and body reads, request-line and header parsing, status reasons and response
//! writing. Each caller keeps its own policy (limits, deadline, auth) and passes the numbers in.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Per-server read limits.
pub struct Limits {
    /// Largest request head (the read stops once the buffer is over this).
    pub max_head: usize,
    /// Whole-request deadline, measured from the caller's `start`.
    pub deadline: Duration,
    /// Bytes asked of the socket per head read.
    pub head_chunk: usize,
    /// Largest single body read.
    pub body_chunk: usize,
}

/// Reads up to the blank line ending the request head; `(head without the blank line, bytes
/// already received after it)`. `None` on timeout, overflow or EOF.
pub fn read_head(s: &mut TcpStream, lim: &Limits, start: Instant) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; lim.head_chunk];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let extra = buf.split_off(i + 4);
            buf.truncate(i);
            return Some((buf, extra));
        }
        if buf.len() > lim.max_head || start.elapsed() > lim.deadline {
            return None;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Reads exactly `len` body bytes (`extra` = bytes already received after the head); `None` on
/// timeout, EOF or when the deadline since `start` passes.
pub fn read_body(
    s: &mut TcpStream,
    mut extra: Vec<u8>,
    len: usize,
    lim: &Limits,
    start: Instant,
) -> Option<Vec<u8>> {
    extra.truncate(len);
    let mut chunk = vec![0u8; lim.body_chunk];
    while extra.len() < len {
        if start.elapsed() > lim.deadline {
            return None;
        }
        let want = (len - extra.len()).min(chunk.len());
        match s.read(&mut chunk[..want]) {
            Ok(0) | Err(_) => return None,
            Ok(n) => extra.extend_from_slice(&chunk[..n]),
        }
    }
    Some(extra)
}

/// A parsed request head: method, request target and raw `(name, trimmed value)` headers.
pub struct Head {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
}

/// Parses a request head (no blank line); `None` unless it is UTF-8 with a `METHOD TARGET
/// HTTP/1.x` request line.
pub fn parse_head(head: &[u8]) -> Option<Head> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    if !first.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
        .collect();
    Some(Head {
        method,
        target,
        headers,
    })
}

/// First header named `name` (case-insensitive).
pub fn header<'h>(headers: &'h [(String, String)], name: &str) -> Option<&'h str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Reason phrase of every status either server answers.
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// Writes one `Connection: close` response; `before` / `after` are extra complete header lines
/// (each ending `\r\n`) placed before / after the `Connection` header. Best effort.
pub fn write_response(
    s: &mut TcpStream,
    status: u16,
    ctype: &str,
    body: &[u8],
    before: &str,
    after: &str,
) {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{before}Connection: close\r\n{after}\r\n",
        reason(status),
        body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body);
    let _ = s.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A connected `(server side, client side)` loopback pair.
    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        (s, c)
    }

    fn lim(max_head: usize, deadline_ms: u64) -> Limits {
        Limits {
            max_head,
            deadline: Duration::from_millis(deadline_ms),
            head_chunk: 8,
            body_chunk: 4,
        }
    }

    #[test]
    fn head_splits_from_the_bytes_after_it() {
        let (mut s, mut c) = pair();
        c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\nabc")
            .unwrap();
        let (head, extra) = read_head(&mut s, &lim(1024, 5000), Instant::now()).unwrap();
        assert_eq!(head, b"GET / HTTP/1.1\r\nHost: x");
        assert_eq!(extra, b"abc");
        let h = parse_head(&head).unwrap();
        assert_eq!((h.method.as_str(), h.target.as_str()), ("GET", "/"));
        assert_eq!(header(&h.headers, "HOST"), Some("x"));
    }

    #[test]
    fn head_over_the_limit_or_deadline_is_refused() {
        let (mut s, mut c) = pair();
        c.write_all(&[b'a'; 64]).unwrap();
        assert!(read_head(&mut s, &lim(16, 5000), Instant::now()).is_none());
        let (mut s, mut c) = pair();
        c.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        let past = Instant::now() - Duration::from_secs(1);
        assert!(read_head(&mut s, &lim(1024, 10), past).is_none());
    }

    #[test]
    fn body_keeps_the_extra_and_reads_only_len() {
        let (mut s, mut c) = pair();
        c.write_all(b"cdef").unwrap();
        let body = read_body(&mut s, b"ab".to_vec(), 6, &lim(1024, 5000), Instant::now());
        assert_eq!(body.unwrap(), b"abcdef");
        let past = Instant::now() - Duration::from_secs(1);
        assert!(read_body(&mut s, Vec::new(), 3, &lim(1024, 10), past).is_none());
    }
}
