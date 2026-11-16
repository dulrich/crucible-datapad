//! `datapad-feed annotate`: a loopback-only annotation page for the away gallery. It serves one
//! embedded HTML page, the served frames as PNG, the manifest (read and atomic save) and a
//! pre-label endpoint that asks a local vision model (OpenAI-compatible) which grid cells hold
//! the picture's subject, then derives quote regions from the free cells in code.
//!
//! Request boundary: every request's `Host` must be the bound loopback authority; every POST
//! also needs the per-process page token (header `X-Annotate-Token`) and, when an `Origin` is
//! sent, the same origin. Anything else is a 403.

use crate::away::{encode_for, encode_landscape, gallery_files, pgm_header};
use crate::manifest::{
    parse_manifest, read_manifest, to_json, DEFAULT_CROP, GALLERY_MANIFEST, MAX_MANIFEST_BYTES,
};
use feeds::models::{Orientation, Quotiness, Region};
use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("annotate.html");
const MAX_HEAD: usize = 16 * 1024;
/// Largest POST body (a downscaled grid PNG, base64 in JSON).
pub const MAX_POST_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_DEADLINE: Duration = Duration::from_secs(15);
const LLM_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_LLM_RESPONSE: usize = 4 * 1024 * 1024;
const COLS: &[u8] = b"ABCDEFGH";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

pub const DEFAULT_BIND: &str = "127.0.0.1:4792";
pub const DEFAULT_LLM_URL: &str = "http://127.0.0.1:4811";
pub const DEFAULT_LLM_MODEL: &str = "gemma-4-26b-a4b";

#[derive(Debug, PartialEq, Eq)]
pub struct AnnotateOpts {
    pub gallery: PathBuf,
    pub bind: String,
    pub llm_url: String,
    pub llm_model: String,
}

/// The bind address when it is a loopback `IP:PORT` literal (127.0.0.0/8 or ::1), else a usage error.
pub fn check_loopback(bind: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = bind
        .parse()
        .map_err(|_| format!("--bind must be a loopback IP:PORT literal (got {bind:?})"))?;
    if addr.ip().is_loopback() {
        Ok(addr)
    } else {
        Err(format!(
            "annotate binds loopback only (127.0.0.0/8 or ::1); refusing {bind:?}"
        ))
    }
}

// ---------------------------------------------------------------- base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Standard base64 (padding optional, ASCII whitespace ignored); `None` on any other byte.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut pad = false;
    for b in s.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad = true;
            continue;
        }
        if pad {
            return None;
        }
        let v = B64.iter().position(|&x| x == b)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- regions

/// Grid size `(columns, rows)`: portrait 6x8, landscape 8x6.
pub fn grid_for(o: Orientation) -> (usize, usize) {
    match o {
        Orientation::Portrait => (6, 8),
        Orientation::Landscape => (8, 6),
    }
}

/// Greedy up to three non-overlapping largest free rectangles of grid cells: never the bottom
/// row, at least half the columns wide, 50/1000 margin, weights 3, 2, 1. `busy[r][c]` marks a
/// cell holding the subject. First found wins a tie (strictly greater area replaces).
pub fn derive_regions(busy: &[Vec<bool>], nc: usize, nr: usize) -> Vec<Region> {
    let last_row = nr - 1;
    let mut used = vec![vec![false; nc]; nr];
    let mut out = Vec::new();
    for k in 0..3u8 {
        let mut best: Option<(usize, usize, usize, usize, usize)> = None;
        for r0 in 0..last_row {
            for c0 in 0..nc {
                for r1 in r0..last_row {
                    for c1 in c0..nc {
                        let free = (r0..=r1).all(|r| (c0..=c1).all(|c| !busy[r][c] && !used[r][c]));
                        if !free {
                            continue;
                        }
                        let (wc, hc) = (c1 - c0 + 1, r1 - r0 + 1);
                        if (wc as f64) / (nc as f64) < 0.5 {
                            continue;
                        }
                        let area = wc * hc;
                        if best.is_none_or(|b| area > b.4) {
                            best = Some((r0, c0, r1, c1, area));
                        }
                    }
                }
            }
        }
        let Some((r0, c0, r1, c1, _)) = best else {
            break;
        };
        for row in used.iter_mut().take(r1 + 1).skip(r0) {
            for cell in row.iter_mut().take(c1 + 1).skip(c0) {
                *cell = true;
            }
        }
        let at = |n: usize, d: usize| ((n * 1000) as f64 / d as f64).round() as u16;
        let m = 50u16;
        out.push(Region {
            x0: m.max(at(c0, nc)),
            y0: m.max(at(r0, nr)),
            x1: (1000 - m).min(at(c1 + 1, nc)),
            y1: (1000 - m).min(at(r1 + 1, nr)),
            weight: 3 - k,
        });
    }
    out
}

/// A busy grid from cell names like `C5`; unknown names are ignored. Also the names accepted.
fn busy_grid(names: &[&str], nc: usize, nr: usize) -> (Vec<Vec<bool>>, Vec<String>) {
    let mut g = vec![vec![false; nc]; nr];
    let mut known = Vec::new();
    for n in names {
        let Some(c) = n
            .bytes()
            .next()
            .and_then(|l| COLS[..nc].iter().position(|x| *x == l))
        else {
            continue;
        };
        let Some(r) = n
            .get(1..)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|r| (1..=nr).contains(r))
        else {
            continue;
        };
        g[r - 1][c] = true;
        known.push((*n).to_string());
    }
    (g, known)
}

fn prompt(nc: usize, nr: usize) -> String {
    let last = COLS[nc - 1] as char;
    r#"This greyscale wallpaper is shown on an e-ink reader. A red grid divides it into {NC} columns (A-{LAST}) and {NR} rows (1-{NR}); each cell is labelled in its top-left corner.

A quote in a white box may later be placed over the image. List every cell that contains any part of a POINT OF INTEREST: the main subject, people, animals, faces and eyes, the focal point, a key object (moon, sun, building), or existing text or lettering. Include a cell if even a small part of such a thing is in it.

Background texture is NOT a point of interest and may be covered: sky, swirls, stars, grain, foliage, waves, water, fog, ground, patterns, plain areas. Most images have a subject and a background; only the subject's cells are busy.

Answer with JSON only:
{"subject": "<few words>", "busy": ["A1", "B2"], "quotiness": "low|normal|high"}
quotiness: "high" if large calm areas exist, "normal" if some usable calm area, "low" if a quote would mostly fight the art."#
        .replace("{NC}", &nc.to_string())
        .replace("{NR}", &nr.to_string())
        .replace("{LAST}", &last.to_string())
}

/// The outermost `{...}` of a model reply (first `{` to last `}`).
fn extract_json(text: &str) -> Option<&str> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    (a < b).then(|| &text[a..=b])
}

/// Parses the model's text reply into the page's proposal.
pub fn interpret_reply(content: &str, o: Orientation) -> Result<Value, String> {
    let (nc, nr) = grid_for(o);
    let v: Value = extract_json(content)
        .and_then(|j| serde_json::from_str(j).ok())
        .ok_or("model reply was not JSON")?;
    let names: Vec<&str> = v["busy"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let (grid, known) = busy_grid(&names, nc, nr);
    let quotiness = match v["quotiness"].as_str() {
        Some("low") => Some(Quotiness::Low),
        Some("normal") => Some(Quotiness::Normal),
        Some("high") => Some(Quotiness::High),
        _ => None,
    };
    Ok(json!({
        "subject": v["subject"].as_str().unwrap_or(""),
        "busy": known,
        "quotiness": quotiness,
        "regions": derive_regions(&grid, nc, nr),
    }))
}

// ---------------------------------------------------------------- LLM client

/// `(host:port, base path)` of an `http://` URL; https and other schemes are errors.
pub fn parse_http_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("llm url must be http:// (https is not supported): {url:?}"))?;
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
        None => (rest, ""),
    };
    if auth.is_empty() {
        return Err(format!("llm url has no host: {url:?}"));
    }
    let hp = if auth
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        auth.to_string()
    } else {
        format!("{auth}:80")
    };
    Ok((hp, path.to_string()))
}

/// Decodes a chunked transfer-encoded body; `None` when malformed or truncated.
pub fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&b[..eol]).ok()?;
        let size = usize::from_str_radix(size_line.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

/// `(status, body)` of a whole HTTP/1.1 response (Content-Length, chunked, or to EOF).
pub fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| "malformed HTTP head")?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("malformed HTTP status line")?;
    let hdr = |n: &str| {
        lines
            .clone()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
    };
    if hdr("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        let b = dechunk(body).ok_or("malformed chunked body")?;
        return Ok((status, b));
    }
    if let Some(n) = hdr("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if body.len() < n {
            return Err("truncated HTTP body".into());
        }
        return Ok((status, body[..n].to_vec()));
    }
    Ok((status, body.to_vec()))
}

/// POSTs `body` (JSON) to `<url><path>` and returns `(status, body)`.
fn http_post(
    url: &str,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let (hp, base) = parse_http_url(url)?;
    let addr = hp
        .to_socket_addrs()
        .map_err(|e| format!("resolve {hp}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {hp}: no address"))?;
    let start = Instant::now();
    let mut s = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(5)))
        .map_err(|e| format!("connect {hp}: {e}"))?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let head = format!(
        "POST {base}{path} HTTP/1.1\r\nHost: {hp}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())
        .and_then(|()| s.write_all(body))
        .map_err(|e| format!("send to {hp}: {e}"))?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if start.elapsed() > timeout {
            return Err(format!("model timed out after {}s", timeout.as_secs()));
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > MAX_LLM_RESPONSE {
                    return Err("model response too large".into());
                }
            }
            Err(e) => return Err(format!("read from {hp}: {e}")),
        }
    }
    parse_response(&raw)
}

fn ask_model(ctx: &Ctx, png: &[u8], o: Orientation) -> Result<Value, String> {
    let (nc, nr) = grid_for(o);
    let req = json!({
        "model": ctx.llm_model,
        "temperature": 0.2,
        "max_tokens": 2048,
        "chat_template_kwargs": {"enable_thinking": false},
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", b64_encode(png))}},
            {"type": "text", "text": prompt(nc, nr)},
        ]}],
    });
    let (status, body) = http_post(
        &ctx.llm_url,
        "/v1/chat/completions",
        req.to_string().as_bytes(),
        LLM_TIMEOUT,
    )?;
    if status != 200 {
        return Err(format!("model returned HTTP {status}"));
    }
    let v: Value = serde_json::from_slice(&body).map_err(|_| "model response was not JSON")?;
    let content = v["choices"][0]["message"]["content"]
        .as_str()
        .ok_or("model response had no message content")?;
    interpret_reply(content, o)
}

// ---------------------------------------------------------------- server

pub struct Ctx {
    gallery: PathBuf,
    hosts: Vec<String>,
    token: String,
    llm_url: String,
    llm_model: String,
}

impl Ctx {
    pub fn new(gallery: PathBuf, bound: SocketAddr, token: String, o: &AnnotateOpts) -> Ctx {
        let p = bound.port();
        // The actual bound loopback host (any 127.0.0.0/8 address, or [::1]) plus `localhost`.
        // `SocketAddr` displays v6 bracketed (`[::1]:p`).
        Ctx {
            gallery,
            hosts: vec![bound.to_string(), format!("localhost:{p}")],
            token,
            llm_url: o.llm_url.clone(),
            llm_model: o.llm_model.clone(),
        }
    }
}

pub struct Req {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub struct Resp {
    pub status: u16,
    pub ctype: &'static str,
    pub body: Vec<u8>,
}

fn jresp(status: u16, v: &Value) -> Resp {
    Resp {
        status,
        ctype: "application/json",
        body: v.to_string().into_bytes(),
    }
}

fn err(status: u16, msg: &str) -> Resp {
    jresp(status, &json!({ "error": msg }))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        _ => "Error",
    }
}

fn body_limit(path: &str) -> usize {
    if path == "/api/save" {
        MAX_MANIFEST_BYTES as usize
    } else {
        MAX_POST_BYTES
    }
}

/// Host / token / Origin checks (the head only; no body needed).
fn boundary(ctx: &Ctx, r: &Req) -> Option<Resp> {
    if !r
        .header("host")
        .is_some_and(|h| ctx.hosts.iter().any(|a| a == h))
    {
        return Some(err(403, "bad Host"));
    }
    if r.method == "POST" {
        if r.header("x-annotate-token") != Some(ctx.token.as_str()) {
            return Some(err(403, "missing or wrong token"));
        }
        if let Some(o) = r.header("origin") {
            if !ctx.hosts.iter().any(|a| o == format!("http://{a}")) {
                return Some(err(403, "bad Origin"));
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn orientation(s: &str) -> Option<Orientation> {
    match s {
        "portrait" => Some(Orientation::Portrait),
        "landscape" => Some(Orientation::Landscape),
        _ => None,
    }
}

fn names(dir: &Path) -> Vec<String> {
    gallery_files(dir)
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect()
}

/// The listed gallery file named by a URL segment (exact match only: no paths, no traversal).
fn lookup(ctx: &Ctx, seg: &str) -> Option<(String, PathBuf)> {
    let n = percent_decode(seg)?;
    names(&ctx.gallery)
        .into_iter()
        .find(|x| *x == n)
        .map(|x| (x.clone(), ctx.gallery.join(x)))
}

fn pgm_to_png(pgm: &[u8]) -> Option<Vec<u8>> {
    let (w, h, off) = pgm_header(pgm)?;
    let img = image::GrayImage::from_raw(w, h, pgm.get(off..)?.to_vec())?;
    let mut out = Vec::new();
    image::DynamicImage::ImageLuma8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

fn images(ctx: &Ctx) -> Resp {
    let files = names(&ctx.gallery);
    let (m, warnings) = read_manifest(&ctx.gallery, &files);
    jresp(
        200,
        &json!({ "files": files, "manifest": m, "warnings": warnings }),
    )
}

fn frame(ctx: &Ctx, rest: &str, query: Option<&str>) -> Resp {
    let Some((seg, tail)) = rest.split_once('/') else {
        return err(404, "not found");
    };
    let Some(o) = tail.strip_suffix(".png").and_then(orientation) else {
        return err(404, "not found");
    };
    let Some((name, path)) = lookup(ctx, seg) else {
        return err(404, "no such image");
    };
    let param = |key: &str| {
        query
            .into_iter()
            .flat_map(|q| q.split('&'))
            .find_map(|kv| kv.strip_prefix(key))
    };
    let meta = (o == Orientation::Landscape).then(|| {
        let (m, _) = read_manifest(&ctx.gallery, &names(&ctx.gallery));
        m.images.get(&name).cloned().unwrap_or_default()
    });
    let crop = match param("crop=") {
        Some(v) => match v.parse::<u16>() {
            Ok(c) if c <= 1000 => c,
            _ => return err(400, "crop must be 0..1000"),
        },
        None => meta.as_ref().map_or(DEFAULT_CROP, |i| i.crop()),
    };
    // `?rotate=0|90|270` (0 = crop); absent = the manifest's rotate. Portrait ignores it.
    let rotate = match param("rotate=") {
        Some("0") => None,
        Some("90") => Some(90),
        Some("270") => Some(270),
        Some(_) => return err(400, "rotate must be 0, 90 or 270"),
        None => meta.as_ref().and_then(|i| i.rotate()),
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return err(404, "unreadable image");
    };
    let pgm = match o {
        Orientation::Portrait => encode_for(&bytes, o, DEFAULT_CROP),
        Orientation::Landscape => encode_landscape(&bytes, crop, rotate),
    };
    match pgm.and_then(|p| pgm_to_png(&p)) {
        Some(png) => Resp {
            status: 200,
            ctype: "image/png",
            body: png,
        },
        None => err(404, "image cannot be served"),
    }
}

fn write_atomic(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{GALLERY_MANIFEST}.tmp-{}", std::process::id()));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, dir.join(GALLERY_MANIFEST))
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    res
}

fn save(ctx: &Ctx, body: &[u8]) -> Resp {
    let v: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return err(400, &format!("body is not JSON: {e}")),
    };
    if v["version"] != 2 {
        return err(400, "manifest must carry \"version\": 2");
    }
    let files = names(&ctx.gallery);
    let (m, warnings) = parse_manifest(body, Some(&files));
    if !warnings.is_empty() {
        return jresp(
            400,
            &json!({ "error": "manifest rejected", "warnings": warnings }),
        );
    }
    let path = ctx.gallery.join(GALLERY_MANIFEST);
    let bak = ctx.gallery.join(format!("{GALLERY_MANIFEST}.v1.bak"));
    if let Ok(old) = std::fs::read(&path) {
        let is_v2 = serde_json::from_slice::<Value>(&old).is_ok_and(|o| o["version"] == 2);
        if !is_v2 && !bak.exists() {
            if let Err(e) = std::fs::copy(&path, &bak) {
                return err(500, &format!("v1 backup failed: {e}"));
            }
        }
    }
    match write_atomic(&ctx.gallery, to_json(&m).as_bytes()) {
        Ok(()) => jresp(200, &json!({ "ok": true })),
        Err(e) => err(500, &format!("write failed: {e}")),
    }
}

fn prelabel(ctx: &Ctx, rest: &str, body: &[u8]) -> Resp {
    let Some((seg, tail)) = rest.split_once('/') else {
        return err(404, "not found");
    };
    let Some(o) = orientation(tail) else {
        return err(404, "not found");
    };
    if lookup(ctx, seg).is_none() {
        return err(404, "no such image");
    }
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return err(400, "body is not JSON");
    };
    let Some(png) = v["png_b64"].as_str().and_then(b64_decode) else {
        return err(400, "png_b64 missing or not base64");
    };
    if !png.starts_with(PNG_MAGIC) {
        return err(400, "png_b64 is not a PNG");
    }
    match ask_model(ctx, &png, o) {
        Ok(p) => jresp(200, &p),
        Err(e) => err(502, &e),
    }
}

pub fn handle(ctx: &Ctx, r: &Req) -> Resp {
    if let Some(e) = boundary(ctx, r) {
        return e;
    }
    if r.method == "POST" && r.body.len() > body_limit(&r.path) {
        return err(413, "body too large");
    }
    match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/") => Resp {
            status: 200,
            ctype: "text/html; charset=utf-8",
            body: PAGE.replace("__TOKEN__", &ctx.token).into_bytes(),
        },
        ("GET", "/api/images") => images(ctx),
        ("GET", p) if p.starts_with("/api/frame/") => {
            frame(ctx, &p["/api/frame/".len()..], r.query.as_deref())
        }
        ("POST", "/api/save") => save(ctx, &r.body),
        ("POST", p) if p.starts_with("/api/prelabel/") => {
            prelabel(ctx, &p["/api/prelabel/".len()..], &r.body)
        }
        ("GET" | "POST", _) => err(404, "not found"),
        _ => err(405, "method not allowed"),
    }
}

fn read_head(s: &mut TcpStream, start: Instant) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let extra = buf.split_off(i + 4);
            buf.truncate(i);
            return Some((buf, extra));
        }
        if buf.len() > MAX_HEAD || start.elapsed() > REQUEST_DEADLINE {
            return None;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn parse_head(head: &[u8]) -> Option<Req> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?;
    if !first.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target.to_string(), None),
    };
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Some(Req {
        method,
        path,
        query,
        headers,
        body: Vec::new(),
    })
}

fn respond(s: &mut TcpStream, r: &Resp) {
    let csp = if r.ctype.starts_with("text/html") {
        "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{csp}Connection: close\r\n\r\n",
        r.status,
        reason(r.status),
        r.ctype,
        r.body.len()
    );
    let _ = s
        .write_all(head.as_bytes())
        .and_then(|()| s.write_all(&r.body));
}

fn serve_conn(ctx: &Ctx, mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
    let start = Instant::now();
    let Some((head, extra)) = read_head(&mut s, start) else {
        return;
    };
    let Some(mut req) = parse_head(&head) else {
        return respond(&mut s, &err(400, "bad request"));
    };
    if let Some(e) = boundary(ctx, &req) {
        return respond(&mut s, &e);
    }
    if req.method == "POST" {
        let Some(len) = req
            .header("content-length")
            .and_then(|v| v.parse::<usize>().ok())
        else {
            return respond(&mut s, &err(411, "Content-Length required"));
        };
        if len > body_limit(&req.path) {
            return respond(&mut s, &err(413, "body too large"));
        }
        let mut body = extra;
        body.truncate(len);
        let mut chunk = [0u8; 16 * 1024];
        while body.len() < len {
            if start.elapsed() > REQUEST_DEADLINE {
                return;
            }
            let want = (len - body.len()).min(chunk.len());
            match s.read(&mut chunk[..want]) {
                Ok(0) | Err(_) => return,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
        req.body = body;
    }
    respond(&mut s, &handle(ctx, &req));
}

fn make_token() -> Result<String, String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("read /dev/urandom: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Runs the annotator (foreground).
pub fn run(o: AnnotateOpts) -> Result<(), String> {
    let addr = check_loopback(&o.bind)?;
    let listener = TcpListener::bind(addr).map_err(|e| format!("bind {}: {e}", o.bind))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let ctx = std::sync::Arc::new(Ctx::new(o.gallery.clone(), bound, make_token()?, &o));
    eprintln!(
        "datapad-feed annotate: http://{bound}/ (gallery {}, model {} at {})",
        o.gallery.display(),
        o.llm_model,
        o.llm_url
    );
    for s in listener.incoming().flatten() {
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("annotate-conn".into())
            .spawn(move || serve_conn(&ctx, s));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-annot-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The numeric constant `const NAME = N;` in the page.
    fn page_const(name: &str) -> i32 {
        let key = format!("const {name} = ");
        let at = PAGE
            .find(&key)
            .unwrap_or_else(|| panic!("page lacks {name}"))
            + key.len();
        let end = PAGE[at..].find(';').unwrap();
        PAGE[at..at + end].parse().unwrap()
    }

    #[test]
    fn page_band_constants_match_the_ui_crate() {
        assert_eq!(page_const("CHIP_FOOTPRINT"), ui::CHIP_FOOTPRINT);
        assert_eq!(page_const("QUOTE_BOX_PAD"), ui::QUOTE_BOX_PAD);
        assert_eq!(page_const("QUOTE_EDGE_PAD"), ui::QUOTE_EDGE_PAD);
        assert!(PAGE.contains("const CHIP_BAND = CHIP_FOOTPRINT + QUOTE_EDGE_PAD;"));
        assert_eq!(ui::CHIP_BAND, ui::CHIP_FOOTPRINT + ui::QUOTE_EDGE_PAD);
    }

    fn opts(llm: &str) -> AnnotateOpts {
        AnnotateOpts {
            gallery: PathBuf::new(),
            bind: DEFAULT_BIND.into(),
            llm_url: llm.into(),
            llm_model: "m".into(),
        }
    }

    fn ctx(dir: &Path, llm: &str) -> Ctx {
        Ctx::new(
            dir.to_path_buf(),
            "127.0.0.1:4792".parse().unwrap(),
            "tok".into(),
            &opts(llm),
        )
    }

    #[test]
    fn host_allowlist_follows_a_non_dot_one_loopback_bind() {
        let Ok(l) = TcpListener::bind("127.0.0.2:0") else {
            eprintln!("skipped: 127.0.0.2 cannot be bound on this host");
            return;
        };
        let bound = l.local_addr().unwrap();
        let c = Ctx::new(
            PathBuf::from("/nonexistent"),
            bound,
            "tok".into(),
            &opts("x"),
        );
        let get = |host: &str, origin: Option<&str>| {
            let mut headers = vec![("Host".to_string(), host.to_string())];
            if let Some(o) = origin {
                headers.push(("Origin".to_string(), o.to_string()));
                headers.push(("X-Annotate-Token".to_string(), "tok".to_string()));
            }
            Req {
                method: if origin.is_some() { "POST" } else { "GET" }.into(),
                path: "/".into(),
                query: None,
                headers,
                body: Vec::new(),
            }
        };
        let p = bound.port();
        for h in [format!("127.0.0.2:{p}"), format!("localhost:{p}")] {
            assert!(boundary(&c, &get(&h, None)).is_none(), "{h}");
        }
        let o = format!("http://127.0.0.2:{p}");
        assert!(boundary(&c, &get(&format!("127.0.0.2:{p}"), Some(&o))).is_none());
        assert!(boundary(&c, &get(&format!("127.0.0.1:{p}"), None)).is_some());
        assert!(boundary(&c, &get(&format!("127.0.0.2:{}", p ^ 1), None)).is_some());
    }

    fn req(method: &str, path: &str, extra: &[(&str, &str)], body: &[u8]) -> Req {
        let (path, query) = match path.split_once('?') {
            Some((p, q)) => (p.to_string(), Some(q.to_string())),
            None => (path.to_string(), None),
        };
        let mut headers = vec![("Host".to_string(), "127.0.0.1:4792".to_string())];
        headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        Req {
            method: method.into(),
            path,
            query,
            headers,
            body: body.to_vec(),
        }
    }

    fn post(path: &str, body: &[u8]) -> Req {
        req("POST", path, &[("X-Annotate-Token", "tok")], body)
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img =
            image::GrayImage::from_fn(w, h, |x, y| image::Luma([((x * 7 + y * 3) % 256) as u8]));
        let mut out = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn gallery(name: &str) -> PathBuf {
        let d = tmp(name);
        fs::write(d.join("a.png"), png(60, 80)).unwrap();
        fs::write(d.join("b.png"), png(80, 60)).unwrap();
        d
    }

    const V2: &str = r#"{"version":2,"images":{"a.png":{"quotiness":"high","portrait":{"regions":[{"x0":50,"y0":50,"x1":950,"y1":400,"weight":3}]}}}}"#;

    #[test]
    fn loopback_check() {
        for ok in ["127.0.0.1:1", "127.9.9.9:2", "[::1]:3"] {
            assert!(check_loopback(ok).is_ok(), "{ok}");
        }
        for bad in [
            "0.0.0.0:1",
            "192.0.2.2:1",
            "[::]:1",
            "localhost:1",
            "127.0.0.1",
        ] {
            assert!(check_loopback(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn host_token_origin_boundary() {
        let d = gallery("boundary");
        let c = ctx(&d, DEFAULT_LLM_URL);
        assert_eq!(handle(&c, &req("GET", "/api/images", &[], b"")).status, 200);
        let mut r = req("GET", "/api/images", &[], b"");
        r.headers[0].1 = "evil.example:4792".into();
        assert_eq!(handle(&c, &r).status, 403);
        let mut r = req("GET", "/", &[], b"");
        r.headers.clear();
        assert_eq!(handle(&c, &r).status, 403);
        let page = handle(&c, &req("GET", "/", &[], b""));
        assert!(String::from_utf8(page.body).unwrap().contains("tok"));
        let none = req("POST", "/api/save", &[], V2.as_bytes());
        assert_eq!(handle(&c, &none).status, 403);
        let wrong = req(
            "POST",
            "/api/save",
            &[("X-Annotate-Token", "nope")],
            V2.as_bytes(),
        );
        assert_eq!(handle(&c, &wrong).status, 403);
        let cross = req(
            "POST",
            "/api/save",
            &[
                ("X-Annotate-Token", "tok"),
                ("Origin", "http://evil.example"),
            ],
            V2.as_bytes(),
        );
        assert_eq!(handle(&c, &cross).status, 403);
        let same = req(
            "POST",
            "/api/save",
            &[
                ("X-Annotate-Token", "tok"),
                ("Origin", "http://127.0.0.1:4792"),
            ],
            V2.as_bytes(),
        );
        assert_eq!(handle(&c, &same).status, 200);
        assert!(!d.join(format!("{GALLERY_MANIFEST}.v1.bak")).exists());
    }

    #[test]
    fn save_roundtrips_atomically_and_backs_up_v1_once() {
        let d = gallery("save");
        let c = ctx(&d, DEFAULT_LLM_URL);
        let v1 = r#"{"a.png":{"quote":"top"}}"#;
        fs::write(d.join(GALLERY_MANIFEST), v1).unwrap();
        assert_eq!(handle(&c, &post("/api/save", V2.as_bytes())).status, 200);
        let bak = d.join(format!("{GALLERY_MANIFEST}.v1.bak"));
        assert_eq!(fs::read_to_string(&bak).unwrap(), v1);
        let saved = fs::read(d.join(GALLERY_MANIFEST)).unwrap();
        let files = names(&d);
        let (m, w) = parse_manifest(&saved, Some(&files));
        assert!(w.is_empty());
        // a top-level quotiness is migrated into both orientations on save
        let orig = parse_manifest(V2.as_bytes(), Some(&files)).0;
        assert_eq!(m.images["a.png"].quotiness, None);
        for o in Orientation::ALL {
            assert_eq!(
                m.images["a.png"].quotiness(o),
                orig.images["a.png"].quotiness(o)
            );
            assert_eq!(
                m.images["a.png"].regions(o),
                orig.images["a.png"].regions(o)
            );
        }
        assert_eq!(handle(&c, &post("/api/save", V2.as_bytes())).status, 200);
        assert_eq!(
            fs::read_to_string(&bak).unwrap(),
            v1,
            "backup is never overwritten"
        );
        let leftovers = fs::read_dir(&d)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        // the listing returns what was saved
        let l: Value =
            serde_json::from_slice(&handle(&c, &req("GET", "/api/images", &[], b"")).body).unwrap();
        let a = &l["manifest"]["images"]["a.png"];
        assert_eq!(a["portrait"]["quotiness"], "high");
        assert_eq!(a["landscape"]["quotiness"], "high");
    }

    #[test]
    fn save_rejects_bad_manifests_and_oversize() {
        let d = gallery("badsave");
        let c = ctx(&d, DEFAULT_LLM_URL);
        let unknown = r#"{"version":2,"images":{"nope.png":{"quotiness":"low"}}}"#;
        let r = handle(&c, &post("/api/save", unknown.as_bytes()));
        assert_eq!(r.status, 400);
        assert!(String::from_utf8(r.body).unwrap().contains("warnings"));
        assert_eq!(handle(&c, &post("/api/save", b"{}")).status, 400);
        assert_eq!(handle(&c, &post("/api/save", b"not json")).status, 400);
        let big = vec![b' '; MAX_MANIFEST_BYTES as usize + 1];
        assert_eq!(handle(&c, &post("/api/save", &big)).status, 413);
        assert!(!d.join(GALLERY_MANIFEST).exists());
    }

    #[test]
    fn frame_route_serves_png_and_rejects_unknown_names() {
        let d = gallery("frame");
        let c = ctx(&d, DEFAULT_LLM_URL);
        for p in [
            "/api/frame/a.png/portrait.png",
            "/api/frame/b.png/landscape.png?crop=0",
        ] {
            let r = handle(&c, &req("GET", p, &[], b""));
            assert_eq!(r.status, 200, "{p}");
            assert_eq!(r.ctype, "image/png");
            assert!(r.body.starts_with(PNG_MAGIC));
        }
        let r = handle(&c, &req("GET", "/api/frame/a.png/portrait.png", &[], b""));
        let im = image::load_from_memory(&r.body).unwrap();
        assert_eq!(
            (
                image::GenericImageView::width(&im),
                image::GenericImageView::height(&im)
            ),
            (1072, 1448)
        );
        for p in [
            "/api/frame/..%2Fa.png/portrait.png",
            "/api/frame/../a.png/portrait.png",
            "/api/frame/nope.png/portrait.png",
            "/api/frame/gallery.json/portrait.png",
            "/api/frame/a.png/sideways.png",
            "/api/frame/%2Fetc%2Fpasswd/portrait.png",
        ] {
            assert_eq!(handle(&c, &req("GET", p, &[], b"")).status, 404, "{p}");
        }
        let bad = req("GET", "/api/frame/b.png/landscape.png?crop=2000", &[], b"");
        assert_eq!(handle(&c, &bad).status, 400);
        let dims = |p: &str| {
            let r = handle(&c, &req("GET", p, &[], b""));
            assert_eq!(r.status, 200, "{p}");
            let im = image::load_from_memory(&r.body).unwrap();
            (
                image::GenericImageView::width(&im),
                image::GenericImageView::height(&im),
            )
        };
        assert_eq!(
            dims("/api/frame/b.png/landscape.png?rotate=90"),
            (1448, 1072)
        );
        assert_eq!(
            dims("/api/frame/b.png/landscape.png?rotate=270&crop=0"),
            (1448, 1072)
        );
        assert_eq!(
            dims("/api/frame/b.png/landscape.png?rotate=0"),
            (1448, 1072)
        );
        let bad = req("GET", "/api/frame/b.png/landscape.png?rotate=45", &[], b"");
        assert_eq!(handle(&c, &bad).status, 400);
    }

    #[test]
    fn base64_round_trips() {
        for data in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            &[0u8, 255, 128, 7, 9, 200][..],
        ] {
            assert_eq!(b64_decode(&b64_encode(data)).unwrap(), data);
        }
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert!(b64_decode("Zm9*").is_none());
        assert!(b64_decode("Zg==Zg").is_none());
    }

    fn fixture(file: &str, busy: &[&str], expect: &[(u16, u16, u16, u16, u8)]) {
        let o = if file.ends_with("landscape") {
            Orientation::Landscape
        } else {
            Orientation::Portrait
        };
        let (nc, nr) = grid_for(o);
        let (g, known) = busy_grid(busy, nc, nr);
        assert_eq!(known.len(), busy.len(), "{file}");
        let want: Vec<Region> = expect
            .iter()
            .map(|&(x0, y0, x1, y1, weight)| Region {
                x0,
                y0,
                x1,
                y1,
                weight,
            })
            .collect();
        assert_eq!(derive_regions(&g, nc, nr), want, "{file}");
    }

    #[test]
    fn region_derivation_matches_the_spike_fixtures() {
        fixture(
            "desert-walk-landscape",
            &["D4", "D5", "D6"],
            &[(50, 50, 950, 500, 3), (500, 500, 950, 833, 2)],
        );
        fixture(
            "desert-walk-portrait",
            &["C5", "C6", "B6"],
            &[
                (50, 50, 950, 500, 3),
                (500, 500, 950, 875, 2),
                (50, 750, 500, 875, 1),
            ],
        );
        fixture(
            "outchy-reading-time-typography-landscape",
            &["D6", "E6", "F6"],
            &[(50, 50, 950, 833, 3)],
        );
        fixture(
            "outchy-reading-time-typography-portrait",
            &[
                "A6", "A7", "A8", "B6", "B7", "B8", "C6", "C7", "C8", "D6", "D7", "D8", "E6", "E7",
                "E8", "F7", "F8",
            ],
            &[(50, 50, 950, 625, 3)],
        );
    }

    /// One-shot fake model server; returns its URL and a handle yielding the request body.
    fn fake_llm(reply: String, chunked: bool) -> (String, std::thread::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head_end, len) = loop {
                let n = s.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                    break (i + 4, len);
                }
            };
            while buf.len() < head_end + len {
                let n = s.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let out = if chunked {
                let (a, b) = reply.split_at(reply.len() / 2);
                format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                    a.len(),
                    b.len()
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
            };
            s.write_all(out.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf[head_end..]).into_owned()
        });
        (url, h)
    }

    fn chat(content: &str) -> String {
        json!({"choices": [{"message": {"content": content}}]}).to_string()
    }

    fn prelabel_body() -> Vec<u8> {
        json!({ "png_b64": b64_encode(&png(30, 40)) })
            .to_string()
            .into_bytes()
    }

    #[test]
    fn prelabel_good_reply_yields_regions() {
        let d = gallery("prelabel");
        for chunked in [false, true] {
            let reply = chat("Sure!\n```json\n{\"subject\":\"a moon\",\"busy\":[\"C5\",\"C6\",\"B6\",\"Z9\"],\"quotiness\":\"high\"}\n```");
            let (url, h) = fake_llm(reply, chunked);
            let c = ctx(&d, &url);
            let r = handle(&c, &post("/api/prelabel/a.png/portrait", &prelabel_body()));
            assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
            let v: Value = serde_json::from_slice(&r.body).unwrap();
            assert_eq!(v["subject"], "a moon");
            assert_eq!(v["quotiness"], "high");
            assert_eq!(
                v["busy"].as_array().unwrap().len(),
                3,
                "unknown cell Z9 ignored"
            );
            assert_eq!(v["regions"].as_array().unwrap().len(), 3);
            assert_eq!(v["regions"][0]["weight"], 3);
            let sent: Value = serde_json::from_str(&h.join().unwrap()).unwrap();
            assert_eq!(sent["model"], "m");
            assert_eq!(sent["temperature"], 0.2);
            assert_eq!(sent["chat_template_kwargs"]["enable_thinking"], false);
            let img = sent["messages"][0]["content"][0]["image_url"]["url"]
                .as_str()
                .unwrap();
            assert!(img.starts_with("data:image/png;base64,"));
            let text = sent["messages"][0]["content"][1]["text"].as_str().unwrap();
            assert!(text.contains("6 columns (A-F) and 8 rows (1-8)"));
        }
        // unknown quotiness -> null
        let (url, h) = fake_llm(chat("{\"busy\":[],\"quotiness\":\"great\"}"), false);
        let r = handle(
            &ctx(&d, &url),
            &post("/api/prelabel/b.png/landscape", &prelabel_body()),
        );
        let v: Value = serde_json::from_slice(&r.body).unwrap();
        assert!(v["quotiness"].is_null());
        h.join().unwrap();
    }

    #[test]
    fn prelabel_failures_are_502_and_bad_input_is_4xx() {
        let d = gallery("prelabel-bad");
        let (url, h) = fake_llm(chat("I cannot help with that"), false);
        let r = handle(
            &ctx(&d, &url),
            &post("/api/prelabel/a.png/portrait", &prelabel_body()),
        );
        assert_eq!(r.status, 502);
        assert!(String::from_utf8(r.body).unwrap().contains("error"));
        h.join().unwrap();
        // refused connection: bind then drop to get a dead port
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let c = ctx(&d, &dead);
        let r = handle(&c, &post("/api/prelabel/a.png/portrait", &prelabel_body()));
        assert_eq!(r.status, 502);
        let missing = post("/api/prelabel/zzz.png/portrait", &prelabel_body());
        assert_eq!(handle(&c, &missing).status, 404);
        assert_eq!(
            handle(&c, &post("/api/prelabel/a.png/portrait", b"{}")).status,
            400
        );
        let notpng = json!({"png_b64": b64_encode(b"hello")}).to_string();
        let r = handle(&c, &post("/api/prelabel/a.png/portrait", notpng.as_bytes()));
        assert_eq!(r.status, 400);
        assert!(parse_http_url("https://x/y").is_err());
        assert_eq!(
            parse_http_url("http://h:9/v/").unwrap(),
            ("h:9".into(), "/v".into())
        );
        assert_eq!(
            parse_http_url("http://h").unwrap(),
            ("h:80".into(), String::new())
        );
    }

    #[test]
    fn chunked_and_length_responses_parse() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext=1\r\npedia\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw).unwrap(), (200, b"Wikipedia".to_vec()));
        let raw = b"HTTP/1.1 503 X\r\nContent-Length: 2\r\n\r\nokEXTRA";
        assert_eq!(parse_response(raw).unwrap(), (503, b"ok".to_vec()));
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").is_err());
        assert!(
            parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab")
                .is_err()
        );
        assert!(parse_response(b"garbage").is_err());
    }
}
