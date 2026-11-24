//! Slow system effects off the main loop: the front-light write (`flIntensity`, then the sysfs
//! backlight off at level 0 or away) and the `battLevel` read run on one worker thread, so a light
//! tap or an away toggle returns at once.
//!
//! The worker has two slots, not a queue: a pending light level (the latest submission wins) and a
//! battery-read request. It writes no file under `/mnt/us`, never calls the file logger and takes no
//! session, outbox or book-store lock; its results go back to the main loop as [`FxDone`] (the
//! `done` closure sends them on the main channel) and are logged there. [`Effects::close`] stops it
//! before the restore puts the stock intensity back.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::logf;
use crate::sysops::{SystemOps, POWERD};

/// One light write the worker made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightReport {
    pub level: u8,
    /// The `flIntensity` write.
    pub fl: Result<(), String>,
    /// The `flIntensity` write's duration.
    pub ms: u64,
    /// The sysfs backlight off, when the step needed it (away or level 0).
    pub backlight: Option<Result<(), String>>,
}

/// A worker result, delivered to the main loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FxDone {
    Light(LightReport),
    /// A fresh `battLevel` (`None`: unreadable).
    Battery(Option<u8>),
}

/// Write the light: `flIntensity`, then (away or level 0) the sysfs backlight off, in that order.
pub fn write_light(ops: &mut dyn SystemOps, away: bool, level: u8) -> LightReport {
    let t = Instant::now();
    let fl = ops.lipc_set(POWERD, "flIntensity", &level.to_string());
    let ms = t.elapsed().as_millis() as u64;
    let backlight = (away || level == 0).then(|| ops.backlight_off());
    LightReport {
        level,
        fl,
        ms,
        backlight,
    }
}

/// Read `battLevel`.
pub fn read_battery(ops: &mut dyn SystemOps) -> Option<u8> {
    ops.lipc_get(POWERD, "battLevel")
        .ok()
        .and_then(|v| v.trim().parse().ok())
}

/// Log a light write (main loop only).
pub fn log_light(r: &LightReport) {
    match &r.fl {
        Ok(()) => logf!("light: flIntensity {} in {} ms", r.level, r.ms),
        Err(e) => logf!("light: flIntensity {} FAILED in {} ms: {e}", r.level, r.ms),
    }
    match &r.backlight {
        Some(Ok(())) => logf!("light: backlight off (sysfs)"),
        Some(Err(e)) => logf!("light: backlight off FAILED: {e}"),
        None => {}
    }
}

/// The effects interface the session uses. The executor owns its ops; every result arrives later
/// as an [`FxDone`] (the session's [`crate::session::Session::on_fx`]).
pub trait Effects {
    /// Set the light to `level` (sysfs off too on `away` or level 0). Returns at once.
    fn light(&mut self, away: bool, level: u8);
    /// Request a fresh battery read; it arrives as [`FxDone::Battery`].
    fn battery(&mut self);
    /// No light write is pending or in flight.
    fn light_idle(&self) -> bool;
    /// Start nothing further, drop anything pending, wait for the call in flight.
    fn close(&mut self);
}

/// One worker job.
enum Job {
    Light { away: bool, level: u8 },
    Battery,
}

#[derive(Default)]
struct Slots {
    /// The latest light submission `(away, level)`, not yet started.
    light: Option<(bool, u8)>,
    battery: bool,
    /// A light write is running.
    light_running: bool,
    /// Any call (light or battery) is running.
    running: bool,
    closed: bool,
}

struct Shared {
    slots: Mutex<Slots>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Close and wait for the call in flight (`bound`: give up after it).
    fn close(&self, bound: Option<Duration>) {
        let mut g = self.lock();
        g.closed = true;
        g.light = None;
        g.battery = false;
        self.cv.notify_all();
        let until = bound.map(|b| Instant::now() + b);
        while g.running {
            g = match until {
                None => self.cv.wait(g).unwrap_or_else(|p| p.into_inner()),
                Some(u) => {
                    let now = Instant::now();
                    if now >= u {
                        return;
                    }
                    self.cv
                        .wait_timeout(g, u - now)
                        .unwrap_or_else(|p| p.into_inner())
                        .0
                }
            };
        }
    }
}

/// The worker registered for the panic hook, with its thread id.
static PANIC_CLOSE: Mutex<Option<(Arc<Shared>, ThreadId)>> = Mutex::new(None);

/// Panic hook: close the registered worker, waiting at most `bound` for the call in flight; no wait
/// at all when the panicking thread is the worker itself.
pub fn close_for_panic(bound: Duration) {
    let reg = match PANIC_CLOSE.try_lock() {
        Ok(g) => g.as_ref().map(|(s, id)| (Arc::clone(s), *id)),
        Err(_) => None,
    };
    close_registered(reg, bound);
}

fn close_registered(reg: Option<(Arc<Shared>, ThreadId)>, bound: Duration) {
    let Some((shared, id)) = reg else { return };
    if std::thread::current().id() == id {
        let mut g = shared.lock();
        g.closed = true;
        g.light = None;
        g.battery = false;
        return;
    }
    shared.close(Some(bound));
}

/// The worker thread's handle. Dropping it closes and joins.
pub struct Worker {
    shared: Arc<Shared>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub fn spawn<O, F>(mut ops: O, done: F) -> Worker
    where
        O: SystemOps + Send + 'static,
        F: Fn(FxDone) + Send + 'static,
    {
        let shared = Arc::new(Shared {
            slots: Mutex::new(Slots::default()),
            cv: Condvar::new(),
        });
        let sh = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("effects".into())
            .spawn(move || loop {
                let job = {
                    let mut g = sh.lock();
                    loop {
                        if g.closed {
                            return;
                        }
                        if let Some(l) = g.light.take() {
                            g.light_running = true;
                            g.running = true;
                            break Job::Light {
                                away: l.0,
                                level: l.1,
                            };
                        }
                        if std::mem::take(&mut g.battery) {
                            g.running = true;
                            break Job::Battery;
                        }
                        g = sh.cv.wait(g).unwrap_or_else(|p| p.into_inner());
                    }
                };
                let out = match job {
                    Job::Light { away, level } => FxDone::Light(write_light(&mut ops, away, level)),
                    Job::Battery => FxDone::Battery(read_battery(&mut ops)),
                };
                {
                    let mut g = sh.lock();
                    g.running = false;
                    g.light_running = false;
                    sh.cv.notify_all();
                }
                done(out);
            })
            .expect("spawn effects thread");
        if let Ok(mut g) = PANIC_CLOSE.lock() {
            *g = Some((Arc::clone(&shared), join.thread().id()));
        }
        Worker {
            shared,
            join: Some(join),
        }
    }
}

impl Effects for Worker {
    fn light(&mut self, away: bool, level: u8) {
        let mut g = self.shared.lock();
        if !g.closed {
            g.light = Some((away, level));
            self.shared.cv.notify_all();
        }
    }
    fn battery(&mut self) {
        let mut g = self.shared.lock();
        if !g.closed {
            g.battery = true;
            self.shared.cv.notify_all();
        }
    }
    fn light_idle(&self) -> bool {
        let g = self.shared.lock();
        g.light.is_none() && !g.light_running
    }
    fn close(&mut self) {
        self.shared.close(None);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.close(None);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Runs every effect at once on the caller's thread with its own ops, queueing each result for
    /// the test to drain into `on_fx` (deterministic, no thread).
    pub(crate) struct Inline<O> {
        pub ops: O,
        pub done: Arc<Mutex<Vec<FxDone>>>,
    }

    impl<O> Inline<O> {
        pub(crate) fn new(ops: O) -> Inline<O> {
            Inline {
                ops,
                done: Arc::default(),
            }
        }
    }

    impl<O: SystemOps> Effects for Inline<O> {
        fn light(&mut self, away: bool, level: u8) {
            let r = write_light(&mut self.ops, away, level);
            self.done.lock().unwrap().push(FxDone::Light(r));
        }
        fn battery(&mut self) {
            let b = read_battery(&mut self.ops);
            self.done.lock().unwrap().push(FxDone::Battery(b));
        }
        fn light_idle(&self) -> bool {
            true
        }
        fn close(&mut self) {}
    }

    /// Fake ops for the worker thread: every `flIntensity` write and `battLevel` read records its
    /// value, then (when gated) blocks until the test releases one permit.
    pub(crate) struct Gated {
        pub calls: Arc<Mutex<Vec<String>>>,
        /// `Some`: each light write waits for one `()` here.
        pub gate: Option<mpsc::Receiver<()>>,
        /// Told when a light write starts.
        pub started: mpsc::Sender<u8>,
    }

    impl SystemOps for Gated {
        fn lipc_set(&mut self, _: &str, k: &str, v: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("set {k} {v}"));
            let _ = self.started.send(v.parse().unwrap_or(255));
            if let Some(g) = &self.gate {
                let _ = g.recv();
            }
            Ok(())
        }
        fn lipc_get(&mut self, _: &str, k: &str) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!("get {k}"));
            Ok("77".into())
        }
        fn killall(&mut self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn fb_save(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn fb_restore(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn fbink_full(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn grab(&mut self, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn light_snapshot_write(&mut self, _: u8) -> Result<(), String> {
            Ok(())
        }
        fn light_snapshot_read(&mut self) -> Option<u8> {
            None
        }
        fn light_snapshot_remove(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn backlight_off(&mut self) -> Result<(), String> {
            self.calls.lock().unwrap().push("backlight off".into());
            Ok(())
        }
        fn suspend(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn wifi_driver_loaded(&mut self) -> bool {
            false
        }
    }

    pub(crate) struct Kit {
        pub w: Worker,
        pub calls: Arc<Mutex<Vec<String>>>,
        pub release: mpsc::Sender<()>,
        pub started: mpsc::Receiver<u8>,
        pub done: mpsc::Receiver<FxDone>,
    }

    pub(crate) fn kit() -> Kit {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (release, gate) = mpsc::channel();
        let (stx, started) = mpsc::channel();
        let (dtx, done) = mpsc::channel();
        let dtx = Mutex::new(dtx);
        let w = Worker::spawn(
            Gated {
                calls: Arc::clone(&calls),
                gate: Some(gate),
                started: stx,
            },
            move |d| {
                let _ = dtx.lock().unwrap().send(d);
            },
        );
        Kit {
            w,
            calls,
            release,
            started,
            done,
        }
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn latest_light_wins_while_a_call_is_in_flight() {
        let mut k = kit();
        k.w.light(false, 5);
        assert_eq!(k.started.recv_timeout(WAIT), Ok(5));
        for l in [6, 7, 0] {
            k.w.light(false, l);
        }
        assert!(!k.w.light_idle());
        k.release.send(()).unwrap();
        assert_eq!(k.started.recv_timeout(WAIT), Ok(0), "6 and 7 collapsed");
        k.release.send(()).unwrap();
        let mut levels = Vec::new();
        while levels.len() < 2 {
            if let FxDone::Light(r) = k.done.recv_timeout(WAIT).unwrap() {
                levels.push((r.level, r.backlight.is_some()));
            }
        }
        assert_eq!(levels, [(5, false), (0, true)]);
        assert!(k.w.light_idle());
        assert_eq!(
            *k.calls.lock().unwrap(),
            ["set flIntensity 5", "set flIntensity 0", "backlight off"]
        );
    }

    #[test]
    fn close_waits_for_the_call_in_flight_and_starts_nothing_after() {
        let mut k = kit();
        k.w.light(true, 0);
        assert_eq!(k.started.recv_timeout(WAIT), Ok(0));
        k.w.light(false, 9); // pending: dropped by the close
        k.w.battery();
        let release = k.release.clone();
        let closed = Arc::new(Mutex::new(false));
        let c2 = Arc::clone(&closed);
        let shared = Arc::clone(&k.w.shared);
        let h = std::thread::spawn(move || {
            shared.close(None);
            *c2.lock().unwrap() = true;
        });
        // The closer cannot finish while the write is gated.
        while !k.w.shared.lock().closed {
            std::thread::yield_now();
        }
        assert!(
            !*closed.lock().unwrap(),
            "close waits for the call in flight"
        );
        release.send(()).unwrap();
        h.join().unwrap();
        k.w.light(false, 3);
        k.w.battery();
        drop(k.w);
        assert_eq!(
            *k.calls.lock().unwrap(),
            ["set flIntensity 0", "backlight off"],
            "nothing after the close"
        );
    }

    #[test]
    fn battery_read_comes_back_as_a_result() {
        let mut k = kit();
        k.w.battery();
        assert_eq!(k.done.recv_timeout(WAIT), Ok(FxDone::Battery(Some(77))));
    }

    #[test]
    fn panic_close_on_the_worker_thread_does_not_wait() {
        let k = kit();
        let sh = Arc::clone(&k.w.shared);
        {
            let mut g = sh.lock();
            g.running = true; // as if a call were in flight
        }
        let id = std::thread::current().id();
        // Would wait 60 s if it did not skip the wait on the worker's own thread.
        close_registered(Some((Arc::clone(&sh), id)), Duration::from_secs(60));
        assert!(sh.lock().closed);
        sh.lock().running = false;
    }
}
