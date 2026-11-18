//! Shared fixtures for the http tests.

use super::*;
use crate::bundle::Item;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const PGM_BYTES: &[u8] = b"P5\n2 1\n255\n\x00\xff";

/// Two real PNG sources (2x1 black/white, 1x1 grey), written once per test process.
pub(super) fn fixture() -> &'static [ImageSource] {
    static F: std::sync::OnceLock<Vec<ImageSource>> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("dpfeed-http-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("a.png");
        image::GrayImage::from_raw(2, 1, vec![0, 255])
            .unwrap()
            .save(&a)
            .unwrap();
        let b = d.join("b.png");
        image::GrayImage::from_raw(1, 1, vec![0x11])
            .unwrap()
            .save(&b)
            .unwrap();
        [a, b].into_iter().map(|p| src_for(&p)).collect()
    })
}

pub(super) fn src_for(p: &std::path::Path) -> ImageSource {
    let (w, h) = crate::bundle::probe_dims(p).unwrap();
    let st = std::fs::metadata(p).unwrap();
    ImageSource {
        path: p.to_path_buf(),
        stamp: (st.len(), st.modified().unwrap()),
        w,
        h,
    }
}

/// What the route must serve for fixture image 0: today's encoder over the file.
pub(super) fn pgm0() -> Vec<u8> {
    let src = std::fs::read(&fixture()[0].path).unwrap();
    crate::bundle::encode_pgm(&src).unwrap().2
}

pub(super) fn bundle(now: u64, tag: &str) -> Bundle {
    let mut b = Bundle {
        built_at: now,
        index_json: format!("{{\"items\":[],\"tag\":\"{tag}\"}}"),
        ..Bundle::default()
    };
    b.items.insert(
        "abc123".into(),
        Item {
            doc: "{\"id\":\"abc123\"}".into(),
            images: Arc::new(fixture().to_vec()),
            ..Item::default()
        },
    );
    b
}

pub(super) fn fresh() -> (Server, Slot) {
    let slot: Slot = Arc::new(Mutex::new(Some(Arc::new(bundle(1000, "1")))));
    (Server::new("tok".into(), slot.clone()), slot)
}

/// A builder over fake clock / generation / source; returns the shared knobs.
pub(super) struct Rig {
    pub(super) b: Builder,
    pub(super) slot: Slot,
    pub(super) clock: Arc<AtomicU64>,
    pub(super) gen: Arc<AtomicU64>,
    pub(super) builds: Arc<AtomicU64>,
    pub(super) fail: Arc<AtomicU64>,
}

pub(super) fn rig() -> Rig {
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

pub(super) const AUTH: Option<&str> = Some("Bearer tok");
