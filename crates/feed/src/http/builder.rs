//! The background bundle rebuild policy.

use super::*;

pub(super) type Source = Box<dyn FnMut(u64) -> Result<Bundle, String> + Send>;
pub(super) type Probe = Box<dyn FnMut() -> Result<u64, String> + Send>;
pub(super) type Clock = Box<dyn Fn() -> u64 + Send>;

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
    images: Option<Images>,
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
            images: None,
        }
    }

    /// Warms the top index items' images through `images` after each successful rebuild.
    pub fn with_images(mut self, images: Images) -> Builder {
        self.images = Some(images);
        self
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
                let b = Arc::new(b);
                if let Ok(mut s) = self.slot.lock() {
                    *s = Some(b.clone());
                }
                if let Some(images) = &self.images {
                    images.warm_top(&b);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testkit::*;
    use std::sync::atomic::Ordering;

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
}
