//! Encoded-image LRU, its warmer thread and per-image latency log.

use super::*;

/// Byte cap of the encoded-image LRU: one item at the cap (24 x 992x800 PGMs, ~19 MiB) fits
/// several times over.
pub const IMAGE_CACHE_BYTES: usize = 96 * 1024 * 1024;
/// Pending warm requests; further ones are dropped while the queue is full.
pub const WARM_QUEUE: usize = 256;
/// Index items (from the top) whose images are warmed after each rebuild (device prefetch_top).
pub const WARM_TOP: usize = 10;
/// At most one image latency line per this interval.
const LATENCY_LOG_EVERY: Duration = Duration::from_secs(60);

/// What an encoded PGM was made from (the encode options are the fixed default).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImageKey {
    /// A note image file at its build-time stamp.
    File(PathBuf, Stamp),
    /// An EPUB member: archive path, member name, book rev.
    Member(PathBuf, String, String),
}

/// Byte-capped LRU of encoded PGMs keyed by [`ImageKey`] (note files and EPUB members share
/// the one budget).
pub type ImageCache = ByteLru<ImageKey, Vec<u8>>;

#[derive(Debug)]
struct Latency {
    cold_ms: Vec<u64>,
    hits: u64,
    since: Instant,
}

/// On-demand note images: the shared LRU, an optional warm queue (one background thread, see
/// [`Images::spawn_warmer`]) and the rate-limited latency log. Cheap to clone.
#[derive(Clone)]
pub struct Images {
    cache: Arc<Mutex<ImageCache>>,
    warm: Option<SyncSender<ImageSource>>,
    latency: Arc<Mutex<Latency>>,
}

impl Default for Images {
    fn default() -> Self {
        Images::new(IMAGE_CACHE_BYTES)
    }
}

impl Images {
    /// No warm thread: [`Images::warm`] is a no-op until [`Images::spawn_warmer`].
    pub fn new(cap: usize) -> Images {
        Images {
            cache: Arc::new(Mutex::new(ImageCache::new(cap))),
            warm: None,
            latency: Arc::new(Mutex::new(Latency {
                cold_ms: Vec::new(),
                hits: 0,
                since: Instant::now(),
            })),
        }
    }

    /// The shared cache (inspection and tests).
    pub fn cache(&self) -> Arc<Mutex<ImageCache>> {
        self.cache.clone()
    }

    /// Starts the one warm thread, fed by a bounded queue of [`WARM_QUEUE`].
    pub fn spawn_warmer(mut self) -> std::io::Result<Images> {
        let (tx, rx) = sync_channel(WARM_QUEUE);
        let cache = self.cache.clone();
        std::thread::Builder::new()
            .name("image-warm".into())
            .spawn(move || warm_loop(&rx, &cache))?;
        self.warm = Some(tx);
        Ok(self)
    }

    /// Queues `srcs` for warming; stops at the first one that does not fit. Never blocks.
    pub fn warm(&self, srcs: &[ImageSource]) {
        let Some(tx) = &self.warm else { return };
        for s in srcs {
            if tx.try_send(s.clone()).is_err() {
                return;
            }
        }
    }

    /// Queues the images of the first [`WARM_TOP`] index items of `b`.
    pub fn warm_top(&self, b: &Bundle) {
        if self.warm.is_none() {
            return;
        }
        let Ok(idx) = serde_json::from_str::<feeds::models::ReadingIndex>(&b.index_json) else {
            return;
        };
        for e in idx.items.iter().take(WARM_TOP) {
            if let Some(item) = b.items.get(&e.id) {
                self.warm(&item.images);
            }
        }
    }

    /// The PGM for `src`: from the cache, else encoded now on the calling thread (never
    /// waiting on the warm thread, which encodes outside the lock). `None` if the encode fails.
    pub fn get(&self, src: &ImageSource) -> Option<Vec<u8>> {
        self.get_or_encode(ImageKey::File(src.path.clone(), src.stamp), || {
            encode_source(src)
        })
    }

    /// The PGM cached under `key`, else `encode()` now (recorded as a cold encode) and cached.
    pub fn get_or_encode(
        &self,
        key: ImageKey,
        encode: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if let Some(v) = self.cache.lock().ok().and_then(|mut c| c.get(&key)) {
            self.record(None);
            return Some(v);
        }
        let start = Instant::now();
        let pgm = encode()?;
        self.record(Some(start.elapsed().as_millis() as u64));
        if let Ok(mut c) = self.cache.lock() {
            c.insert(key, pgm.clone());
        }
        Some(pgm)
    }

    fn record(&self, cold_ms: Option<u64>) {
        let Ok(mut l) = self.latency.lock() else {
            return;
        };
        match cold_ms {
            Some(ms) => l.cold_ms.push(ms),
            None => l.hits += 1,
        }
        if l.since.elapsed() < LATENCY_LOG_EVERY {
            return;
        }
        let mut ms = std::mem::take(&mut l.cold_ms);
        ms.sort_unstable();
        let p50 = ms.get(ms.len() / 2).copied().unwrap_or(0);
        let max = ms.last().copied().unwrap_or(0);
        eprintln!(
            "datapad-feed: images: {} cold (p50 {p50} ms, max {max} ms), {} warm hits",
            ms.len(),
            l.hits
        );
        l.hits = 0;
        l.since = Instant::now();
    }
}

fn warm_loop(rx: &Receiver<ImageSource>, cache: &Mutex<ImageCache>) {
    while let Ok(src) = rx.recv() {
        let key = ImageKey::File(src.path.clone(), src.stamp);
        if cache.lock().map_or(true, |c| c.contains(&key)) {
            continue;
        }
        if let Some(pgm) = encode_source(&src) {
            if let Ok(mut c) = cache.lock() {
                c.insert(key, pgm);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testkit::*;

    #[test]
    fn image_route_auth_and_404() {
        let (mut s, ..) = fresh();
        let r = s.handle("GET", "/reading/abc123/img/0.pgm", AUTH);
        assert_eq!(
            (r.status, r.content_type),
            (200, "image/x-portable-graymap")
        );
        assert_eq!(r.body, pgm0());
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
        assert!(head.contains(&format!("Content-Length: {}", pgm0().len())));
        assert_eq!(&v[split + 4..], &pgm0()[..]);
        assert!(v[split + 4..].iter().any(|&b| b >= 0x80));
    }

    fn key(n: u64) -> ImageKey {
        ImageKey::File(PathBuf::from(format!("/k{n}")), (n, std::time::UNIX_EPOCH))
    }

    #[test]
    fn image_cache_is_byte_bounded_lru() {
        // invariant (e): one item at the cap fits the shipped cap
        let pgm = 24 * (992 * 800 + "P5\n992 800\n255\n".len());
        assert!(pgm * 4 <= IMAGE_CACHE_BYTES);
        let mut c = ImageCache::new(100);
        c.insert(key(1), vec![1; 40]);
        c.insert(key(2), vec![2; 40]);
        assert_eq!(c.get(&key(1)), Some(vec![1; 40]), "1 is now most recent");
        c.insert(key(3), vec![3; 40]);
        assert_eq!((c.len(), c.bytes()), (2, 80));
        assert_eq!(c.get(&key(2)), None, "least recently used evicted");
        assert!(c.contains(&key(1)) && c.contains(&key(3)));
        c.insert(key(4), vec![4; 100]);
        assert_eq!((c.len(), c.bytes()), (1, 100));
        c.insert(key(5), vec![5; 101]);
        assert_eq!((c.len(), c.bytes()), (1, 100), "oversize value not kept");
        c.insert(key(4), vec![6; 10]);
        assert_eq!(
            (c.len(), c.bytes()),
            (1, 10),
            "replace accounts the old value"
        );
    }

    #[test]
    fn image_route_cold_then_cached() {
        let images = Images::new(IMAGE_CACHE_BYTES);
        let (s, _) = fresh();
        let mut s = s.with_images(images.clone());
        assert!(images.cache().lock().unwrap().is_empty());
        let r = s.handle("GET", "/reading/abc123/img/0.pgm", AUTH);
        assert_eq!((r.status, &r.body), (200, &pgm0()));
        assert_eq!(images.cache().lock().unwrap().len(), 1);
        assert_eq!(
            s.handle("GET", "/reading/abc123/img/0.pgm", AUTH).body,
            pgm0()
        );
        assert_eq!(images.cache().lock().unwrap().len(), 1);
    }

    #[test]
    fn doc_request_warms_its_images() {
        let images = Images::new(IMAGE_CACHE_BYTES).spawn_warmer().unwrap();
        let (s, _) = fresh();
        let mut s = s.with_images(images.clone());
        assert_eq!(s.handle("GET", "/reading/abc123.json", AUTH).status, 200);
        let start = Instant::now();
        while images.cache().lock().unwrap().len() < 2 {
            assert!(start.elapsed() < Duration::from_secs(10), "warmed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn undecodable_image_is_404_then_null_after_rebuild() {
        use crate::bundle::{build_with, item_id, Candidate, NoteCache};
        let d = std::env::temp_dir().join(format!("dpfeed-http-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("in")).unwrap();
        let mut png = Vec::new();
        image::GrayImage::from_fn(200, 200, |x, y| {
            image::Luma([((x * 31 + y * 17) % 253) as u8])
        })
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        std::fs::write(d.join("in/x.png"), &png[..png.len() / 2]).unwrap();
        std::fs::write(d.join("in/n.md"), "![x](x.png)\n").unwrap();
        let cands = [Candidate {
            path: "in/n.md".into(),
            title: "T".into(),
            publication: None,
            minutes: None,
            created_day: None,
            queues: vec![],
        }];
        let mut cache = NoteCache::default();
        let id = item_id("in/n.md");
        let b1 = build_with(&cands, &d, 5, &mut cache);
        let rev1 = b1.items[&id].rev.clone();
        let slot: Slot = Arc::new(Mutex::new(Some(Arc::new(b1))));
        let mut s = Server::new("tok".into(), slot.clone());
        let r = s.handle("GET", &format!("/reading/{id}/img/0.pgm"), AUTH);
        assert_eq!(r.status, 404);
        let b2 = build_with(&cands, &d, 6, &mut cache);
        assert_ne!(b2.items[&id].rev, rev1);
        *slot.lock().unwrap() = Some(Arc::new(b2));
        let doc: serde_json::Value =
            serde_json::from_str(&s.handle("GET", &format!("/reading/{id}.json"), AUTH).text())
                .unwrap();
        assert_eq!(doc["blocks"][0]["src"], serde_json::Value::Null);
    }
}
