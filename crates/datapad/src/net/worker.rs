//! The worker thread: one Wi-Fi window, outbox flushed first, queue drained in priority order.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::logf;
use crate::net::{flush, lock, BrowseErr, Job, Net, NetDone, Outbox, Queue, Wifi};

// ---- worker ----

/// Idle time before the window closes while an online view is shown.
const BROWSE_HOLD: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Inner {
    queue: Queue,
    /// An online view is shown: the window is held for [`BROWSE_HOLD`] of idle time.
    browsing: bool,
    /// A window is open and the worker is draining/lingering (outbox changes join it).
    in_window: bool,
    /// The worker is anywhere inside `wifi.window` (set before it opens, cleared only after it has
    /// returned and restored the radio); `in_window` clears earlier, when the linger ends.
    windowing: bool,
}

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
    stop: AtomicBool,
}

/// The main loop's side of the worker; dropping it cancels and joins the worker.
pub struct NetHandle {
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

impl NetHandle {
    pub fn spawn<N, W>(
        net: N,
        wifi: W,
        outbox: Arc<Mutex<Outbox>>,
        linger: Duration,
        done: impl Fn(NetDone) + Send + 'static,
    ) -> NetHandle
    where
        N: Net + Send + 'static,
        W: Wifi + Send + 'static,
    {
        Self::spawn_holding(net, wifi, outbox, linger, BROWSE_HOLD, done)
    }

    /// [`NetHandle::spawn`] with the browsing hold given (tests).
    fn spawn_holding<N, W>(
        mut net: N,
        wifi: W,
        outbox: Arc<Mutex<Outbox>>,
        linger: Duration,
        hold: Duration,
        done: impl Fn(NetDone) + Send + 'static,
    ) -> NetHandle
    where
        N: Net + Send + 'static,
        W: Wifi + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        let sh = Arc::clone(&shared);
        let join = std::thread::spawn(move || {
            worker_loop(&sh, &mut net, &wifi, &outbox, (linger, hold), &done);
        });
        NetHandle {
            shared,
            join: Some(join),
        }
    }

    /// Queue a job and wake the worker; `false` if it was a duplicate.
    pub fn enqueue(&self, job: Job) -> bool {
        let ok = lock(&self.shared.inner).queue.push(job);
        if ok {
            self.shared.cv.notify_all();
        }
        ok
    }

    /// An online view is (no longer) shown. While on, an open window is held for
    /// [`BROWSE_HOLD`] of idle time; off also drops the queued list request.
    pub fn set_browsing(&self, on: bool) {
        let mut g = lock(&self.shared.inner);
        g.browsing = on;
        if !on {
            g.queue.drop_browse();
        }
        drop(g);
        self.shared.cv.notify_all();
    }

    /// The outbox changed: if a window is open, flush within it. Never opens Wi-Fi by itself.
    pub fn outbox_changed(&self) {
        let mut g = lock(&self.shared.inner);
        if g.in_window && g.queue.push(Job::Flush) {
            self.shared.cv.notify_all();
        }
    }

    /// Fully idle: nothing queued and no Wi-Fi window open or tearing down (the suspend gate).
    pub fn idle(&self) -> bool {
        let g = lock(&self.shared.inner);
        g.queue.is_empty() && !g.windowing
    }

    /// Going away: queued prefetch is dropped (no Wi-Fi for prefetch while away).
    pub fn drop_prefetch(&self) {
        lock(&self.shared.inner).queue.drop_prefetch();
    }

    /// Cancel and wait at most `bound` for the worker; `true` if it joined (or was already joined).
    /// On timeout the handle is detached (the worker keeps running until the process exits).
    pub fn shutdown_bounded(&mut self, bound: Duration) -> bool {
        {
            let _g = lock(&self.shared.inner);
            self.shared.stop.store(true, Ordering::SeqCst);
            self.shared.cv.notify_all();
        }
        let Some(j) = self.join.take() else {
            return true;
        };
        let deadline = Instant::now() + bound;
        while !j.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if j.join().is_err() {
            logf!("net: worker panicked");
        }
        true
    }

    /// Cancel and join (idempotent).
    pub fn shutdown(&mut self) {
        {
            let _g = lock(&self.shared.inner);
            self.shared.stop.store(true, Ordering::SeqCst);
            self.shared.cv.notify_all();
        }
        if let Some(j) = self.join.take() {
            let t = Instant::now();
            if j.join().is_err() {
                logf!("net: worker panicked");
            }
            logf!("net: worker joined in {} ms", t.elapsed().as_millis());
        }
    }
}

impl Drop for NetHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Pairs [`Net::window_opened`] with [`Net::window_closed`] on every way out of the window.
struct OpenWindow<'a, N: Net>(&'a mut N);

impl<'a, N: Net> OpenWindow<'a, N> {
    fn new(net: &'a mut N) -> Self {
        net.window_opened();
        OpenWindow(net)
    }
}

impl<N: Net> Drop for OpenWindow<'_, N> {
    fn drop(&mut self) {
        self.0.window_closed();
    }
}

fn worker_loop<N: Net, W: Wifi>(
    sh: &Shared,
    net: &mut N,
    wifi: &W,
    outbox: &Mutex<Outbox>,
    (linger, hold): (Duration, Duration),
    done: &dyn Fn(NetDone),
) {
    let stop = &sh.stop;
    loop {
        {
            let mut g = lock(&sh.inner);
            while g.queue.is_empty() && !stop.load(Ordering::SeqCst) {
                g = sh
                    .cv
                    .wait(g)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if stop.load(Ordering::SeqCst) {
                return;
            }
            g.in_window = true;
            g.windowing = true;
        }
        let t = Instant::now();
        let mut jobs = 0usize;
        let r = wifi.window(stop, &mut || {
            let open = OpenWindow::new(net);
            if lock(outbox).pending() {
                flush(outbox, &mut |id, v| open.0.post_read(id, v, stop), stop);
            }
            while let Some(job) = next_job(sh, linger, hold) {
                jobs += 1;
                run_job(sh, open.0, outbox, job, done);
            }
        });
        logf!("net: window jobs={jobs} ms={}", t.elapsed().as_millis());
        let mut g = lock(&sh.inner);
        g.in_window = false;
        g.windowing = false;
        if let Err(e) = r {
            logf!("net: wi-fi: {e}");
            for job in g.queue.drain() {
                match job {
                    Job::Refresh => {
                        g.queue.refresh_done();
                        done(NetDone::Refreshed(Err(e.clone())));
                    }
                    Job::Fetch(id) => done(NetDone::Fetched { id, ok: false }),
                    Job::BookOpen(id) => done(NetDone::BookOpened { id, ok: false }),
                    Job::BookAdd(e) => done(NetDone::BookOpened {
                        id: e.id,
                        ok: false,
                    }),
                    Job::Browse(query) => done(NetDone::BookList {
                        query,
                        result: Err(BrowseErr::NoConnection),
                    }),
                    Job::Flush | Job::Prefetch(_) | Job::BookImages { .. } => {}
                }
            }
        }
    }
}

/// The next job, waiting for one up to `linger` (`hold`, if longer, while browsing) from now,
/// the end of the last job; `None` (window closes) on timeout or stop.
fn next_job(sh: &Shared, linger: Duration, hold: Duration) -> Option<Job> {
    let idle_since = Instant::now();
    let mut g = lock(&sh.inner);
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            g.in_window = false;
            return None;
        }
        if let Some(j) = g.queue.pop() {
            return Some(j);
        }
        let now = Instant::now();
        let deadline = idle_since + if g.browsing { linger.max(hold) } else { linger };
        if now >= deadline {
            g.in_window = false;
            return None;
        }
        g = sh
            .cv
            .wait_timeout(g, deadline - now)
            .map(|(g, _)| g)
            .unwrap_or_else(|e| e.into_inner().0);
    }
}

fn run_job<N: Net>(
    sh: &Shared,
    net: &mut N,
    outbox: &Mutex<Outbox>,
    job: Job,
    done: &dyn Fn(NetDone),
) {
    let stop = &sh.stop;
    match job {
        Job::Fetch(id) => {
            let f = net.fetch_item(&id, stop);
            done(NetDone::Fetched { id, ok: f.json });
        }
        Job::BookOpen(id) => {
            let ok = net.open_book(&id, stop);
            done(NetDone::BookOpened { id, ok });
        }
        Job::BookAdd(entry) => {
            net.upsert_book(&entry, stop);
            let ok = net.open_book(&entry.id, stop);
            done(NetDone::BookOpened { id: entry.id, ok });
        }
        Job::Browse(query) => {
            let result = net.browse(&query, stop);
            done(NetDone::BookList { query, result });
        }
        Job::BookImages { id, rev, section } => net.book_images(&id, &rev, section, stop),
        Job::Flush => {
            flush(outbox, &mut |id, v| net.post_read(id, v, stop), stop);
        }
        Job::Refresh => {
            net.refresh(stop);
            if net.refresh_books(stop) {
                done(NetDone::BookIndex);
            }
            lock(&sh.inner).queue.refresh_done();
            done(NetDone::Refreshed(Ok(())));
        }
        Job::Prefetch(ids) => {
            let asked = ids.len();
            let (mut fetched, mut failed, mut skipped) = (0, 0, 0);
            for id in ids {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if !net.needs_fetch(&id) {
                    skipped += 1;
                } else if net.fetch_item(&id, stop).complete {
                    fetched += 1;
                } else {
                    failed += 1;
                }
            }
            logf!(
                "net: prefetch asked={asked} fetched={fetched} failed={failed} skipped={skipped}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::test_support::{bi, ids, tmp};
    use crate::net::{bounded_exit, Fetched};
    use feeds::models::{BookIndexEntry, BookList, BookListQuery};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    #[derive(Clone, Default)]
    struct BookNet {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Net for BookNet {
        fn refresh(&mut self, _: &AtomicBool) {}
        fn needs_fetch(&mut self, _: &str) -> bool {
            false
        }
        fn fetch_item(&mut self, _: &str, _: &AtomicBool) -> Fetched {
            Fetched {
                json: false,
                complete: false,
            }
        }
        fn post_read(&mut self, _: &str, _: bool, _: &AtomicBool) -> Result<u16, String> {
            Ok(200)
        }
        fn refresh_books(&mut self, _: &AtomicBool) -> bool {
            lock(&self.log).push("index".into());
            true
        }
        fn open_book(&mut self, id: &str, _: &AtomicBool) -> bool {
            lock(&self.log).push(format!("open {id}"));
            id != "bad"
        }
        fn book_images(&mut self, id: &str, rev: &str, section: u32, _: &AtomicBool) {
            lock(&self.log).push(format!("img {id} {rev} {section}"));
        }
    }

    #[test]
    fn worker_runs_book_jobs_and_reports() {
        let d = tmp("bookworker");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let net = BookNet::default();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let mut h = NetHandle::spawn(
            net.clone(),
            FakeWifi::default(),
            outbox,
            Duration::from_secs(60),
            move |d| {
                let _ = lock(&tx).send(d);
            },
        );
        let t = Duration::from_secs(5);
        h.enqueue(Job::Refresh);
        assert_eq!(rx.recv_timeout(t), Ok(NetDone::BookIndex));
        assert_eq!(rx.recv_timeout(t), Ok(NetDone::Refreshed(Ok(()))));
        h.enqueue(Job::BookOpen("good".into()));
        assert_eq!(
            rx.recv_timeout(t),
            Ok(NetDone::BookOpened {
                id: "good".into(),
                ok: true
            })
        );
        h.enqueue(Job::BookOpen("bad".into()));
        assert_eq!(
            rx.recv_timeout(t),
            Ok(NetDone::BookOpened {
                id: "bad".into(),
                ok: false
            })
        );
        h.enqueue(bi("good", "r", 3));
        let deadline = Instant::now() + t;
        while lock(&net.log).len() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            *lock(&net.log),
            ["index", "open good", "open bad", "img good r 3"]
        );
        h.shutdown();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[derive(Clone, Default)]
    struct FakeWifi {
        opened: Arc<AtomicUsize>,
        restored: Arc<AtomicUsize>,
    }

    impl Wifi for FakeWifi {
        fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
            self.opened.fetch_add(1, Ordering::SeqCst);
            struct Restore<'a>(&'a AtomicUsize);
            impl Drop for Restore<'_> {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            let _g = Restore(&self.restored);
            f();
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeNet {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Net for FakeNet {
        fn refresh(&mut self, _: &AtomicBool) {
            lock(&self.log).push("refresh".into());
        }
        fn needs_fetch(&mut self, id: &str) -> bool {
            id != "fresh"
        }
        fn fetch_item(&mut self, id: &str, _: &AtomicBool) -> Fetched {
            lock(&self.log).push(format!("fetch {id}"));
            Fetched {
                json: true,
                complete: true,
            }
        }
        fn post_read(&mut self, id: &str, read: bool, _: &AtomicBool) -> Result<u16, String> {
            lock(&self.log).push(format!("post {id} {read}"));
            Ok(200)
        }
    }

    #[test]
    fn worker_one_window_flush_first_and_prompt_join() {
        let d = tmp("worker");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        lock(&outbox).toggle("m");
        let (net, wifi) = (FakeNet::default(), FakeWifi::default());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let mut h = NetHandle::spawn(
            net.clone(),
            wifi.clone(),
            Arc::clone(&outbox),
            Duration::from_secs(60),
            move |d| {
                let _ = lock(&tx).send(d);
            },
        );
        assert!(h.enqueue(Job::Refresh));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::Refreshed(Ok(())))
        );
        h.enqueue(Job::Prefetch(ids(&["p", "fresh"])));
        h.enqueue(Job::Fetch("x".into()));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::Fetched {
                id: "x".into(),
                ok: true
            })
        );
        lock(&outbox).toggle("n");
        h.outbox_changed();
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(&net.log).len() < 5 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            wifi.opened.load(Ordering::SeqCst),
            1,
            "one lingering window"
        );
        let t = Instant::now();
        h.shutdown();
        assert!(t.elapsed() < Duration::from_secs(1), "join is prompt");
        assert_eq!(
            wifi.restored.load(Ordering::SeqCst),
            1,
            "restored before join returned"
        );
        let log = lock(&net.log).clone();
        assert_eq!(log[0], "post m true", "flush first: {log:?}");
        assert_eq!(log[1], "refresh");
        assert!(log.contains(&"fetch x".to_string()) && log.contains(&"fetch p".to_string()));
        assert!(log.contains(&"post n true".to_string()));
        assert!(!log.contains(&"fetch fresh".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What a window made (the tunnel) is gone before the radio is restored, also after a panic.
    #[test]
    fn the_net_window_closes_before_the_radio_is_restored() {
        struct Trace(Arc<Mutex<Vec<&'static str>>>, bool);
        impl Net for Trace {
            fn window_opened(&mut self) {
                lock(&self.0).push("open");
            }
            fn window_closed(&mut self) {
                lock(&self.0).push("close");
            }
            fn refresh(&mut self, _: &AtomicBool) {
                lock(&self.0).push("refresh");
                assert!(!self.1, "a panic inside the window");
            }
            fn needs_fetch(&mut self, _: &str) -> bool {
                false
            }
            fn fetch_item(&mut self, _: &str, _: &AtomicBool) -> Fetched {
                unreachable!()
            }
            fn post_read(&mut self, _: &str, _: bool, _: &AtomicBool) -> Result<u16, String> {
                lock(&self.0).push("post");
                Ok(200)
            }
        }
        struct Radio(Arc<Mutex<Vec<&'static str>>>);
        impl Wifi for Radio {
            fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
                struct Restore<'a>(&'a Radio);
                impl Drop for Restore<'_> {
                    fn drop(&mut self) {
                        lock(&self.0 .0).push("restore");
                    }
                }
                let _g = Restore(self);
                f();
                Ok(())
            }
        }
        for panics in [false, true] {
            let d = tmp("order");
            let mut outbox = Outbox::empty(&d.join("o.json"));
            outbox.toggle("m");
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut h = NetHandle::spawn(
                Trace(Arc::clone(&log), panics),
                Radio(Arc::clone(&log)),
                Arc::new(Mutex::new(outbox)),
                Duration::ZERO,
                |_| {},
            );
            h.enqueue(Job::Refresh);
            let deadline = Instant::now() + Duration::from_secs(5);
            while lock(&log).len() < 5 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            h.shutdown();
            assert_eq!(*lock(&log), ["open", "post", "refresh", "close", "restore"]);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn idle_only_after_the_window_has_returned() {
        /// Holds the teardown (after the jobs, before `window` returns) until released.
        struct SlowTeardown(Mutex<mpsc::Receiver<()>>);
        impl Wifi for SlowTeardown {
            fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
                f();
                let _ = lock(&self.0).recv();
                Ok(())
            }
        }
        let d = tmp("idle");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let (release, gate) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let h = NetHandle::spawn(
            FakeNet::default(),
            SlowTeardown(Mutex::new(gate)),
            outbox,
            Duration::ZERO,
            move |d| {
                let _ = lock(&tx).send(d);
            },
        );
        assert!(h.idle());
        h.enqueue(Job::Refresh);
        assert!(!h.idle(), "queued");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::Refreshed(Ok(())))
        );
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !h.idle(),
            "queue empty, linger over, radio not yet restored"
        );
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !h.idle() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(h.idle(), "window returned");
        drop(h);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn usb_exit_is_bounded_and_restores_the_radio() {
        /// A window stuck inside its jobs (e.g. a connect wait) until released.
        struct Stuck(Mutex<mpsc::Receiver<()>>);
        impl Wifi for Stuck {
            fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
                f();
                let _ = lock(&self.0).recv();
                Ok(())
            }
        }
        let d = tmp("usbexit");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let (release, gate) = mpsc::channel();
        let mut h = NetHandle::spawn(
            FakeNet::default(),
            Stuck(Mutex::new(gate)),
            outbox,
            Duration::ZERO,
            |_| {},
        );
        h.enqueue(Job::Refresh);
        let deadline = Instant::now() + Duration::from_secs(5);
        // Until the worker ran the job and sits inside the window (queue drained, still windowing).
        while (h.idle() || !lock(&h.shared.inner).queue.is_empty()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines = Mutex::new(Vec::new());
        let log = |m: &str| lock(&lines).push(m.to_string());
        let mut ops = crate::sysops::tests::Fake {
            values: vec![("wirelessEnable", "0")],
            ..Default::default()
        };
        let t = Instant::now();
        let joined = bounded_exit(&mut h, Duration::from_millis(200), &|| true, &mut ops, &log);
        assert!(!joined);
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "returned within the bound"
        );
        assert_eq!(
            ops.calls,
            [
                "set com.lab126.cmd wirelessEnable 0",
                "get com.lab126.cmd wirelessEnable"
            ]
        );
        assert!(lock(&lines).iter().any(|l| l.contains("giving up")));
        // A window that did not enable the radio is left alone.
        let mut ops2 = crate::sysops::tests::Fake::default();
        let mut h2 = NetHandle::spawn(
            FakeNet::default(),
            FakeWifi::default(),
            Arc::new(Mutex::new(Outbox::empty(&d.join("o2.json")))),
            Duration::ZERO,
            |_| {},
        );
        assert!(bounded_exit(
            &mut h2,
            Duration::from_secs(5),
            &|| true,
            &mut ops2,
            &log
        ));
        assert!(ops2.calls.is_empty(), "joined in time: nothing to restore");
        release.send(()).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn refused_window_fails_queued_jobs() {
        struct NoWifi;
        impl Wifi for NoWifi {
            fn window(&self, _: &AtomicBool, _: &mut dyn FnMut()) -> Result<(), String> {
                Err("OTA not blocked".into())
            }
        }
        let d = tmp("refused");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let h = NetHandle::spawn(
            FakeNet::default(),
            NoWifi,
            outbox,
            Duration::from_secs(60),
            move |d| {
                let _ = lock(&tx).send(d);
            },
        );
        h.enqueue(Job::Refresh);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::Refreshed(Err("OTA not blocked".into())))
        );
        assert!(h.enqueue(Job::Refresh), "a failed refresh is not 'running'");
        drop(h);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[derive(Clone, Default)]
    struct ListNet {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Net for ListNet {
        fn refresh(&mut self, _: &AtomicBool) {
            lock(&self.log).push("refresh".into());
        }
        fn needs_fetch(&mut self, _: &str) -> bool {
            false
        }
        fn fetch_item(&mut self, _: &str, _: &AtomicBool) -> Fetched {
            unreachable!()
        }
        fn post_read(&mut self, _: &str, _: bool, _: &AtomicBool) -> Result<u16, String> {
            Ok(200)
        }
        fn upsert_book(&mut self, e: &BookIndexEntry, _: &AtomicBool) {
            lock(&self.log).push(format!("upsert {}", e.id));
        }
        fn open_book(&mut self, id: &str, _: &AtomicBool) -> bool {
            lock(&self.log).push(format!("open {id}"));
            true
        }
        fn browse(&mut self, q: &BookListQuery, _: &AtomicBool) -> Result<BookList, BrowseErr> {
            lock(&self.log).push(format!("browse {}", q.offset));
            Ok(BookList::default())
        }
    }

    /// A window that waits for one release before running its jobs.
    struct Gated(Mutex<mpsc::Receiver<()>>);

    impl Wifi for Gated {
        fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
            let _ = lock(&self.0).recv();
            f();
            Ok(())
        }
    }

    fn list_at(offset: u32) -> BookListQuery {
        BookListQuery {
            offset,
            ..BookListQuery::default()
        }
    }

    fn holding<W: Wifi + Send + 'static>(
        net: ListNet,
        wifi: W,
        tag: &str,
        hold: Duration,
    ) -> (NetHandle, mpsc::Receiver<NetDone>) {
        let d = tmp(tag);
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let linger = Duration::from_millis(50);
        let h = NetHandle::spawn_holding(net, wifi, outbox, linger, hold, move |d| {
            let _ = lock(&tx).send(d);
        });
        (h, rx)
    }

    /// Wait up to `bound` for the window to have been restored.
    fn restored_within(wifi: &FakeWifi, bound: Duration) -> bool {
        let deadline = Instant::now() + bound;
        while wifi.restored.load(Ordering::SeqCst) == 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn listed(rx: &mpsc::Receiver<NetDone>) -> (u32, Result<BookList, BrowseErr>) {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(NetDone::BookList { query, result }) => (query.offset, result),
            d => panic!("not a list: {d:?}"),
        }
    }

    #[test]
    fn only_the_latest_browse_is_asked() {
        let net = ListNet::default();
        let (release, gate) = mpsc::channel();
        let (h, rx) = holding(
            net.clone(),
            Gated(Mutex::new(gate)),
            "latest",
            Duration::ZERO,
        );
        h.enqueue(Job::Browse(list_at(1)));
        h.enqueue(Job::Browse(list_at(2)));
        release.send(()).unwrap();
        assert_eq!(listed(&rx).0, 2);
        assert_eq!(*lock(&net.log), ["browse 2"]);
    }

    #[test]
    fn leaving_drops_the_queued_browse() {
        let net = ListNet::default();
        let (release, gate) = mpsc::channel();
        let (h, rx) = holding(
            net.clone(),
            Gated(Mutex::new(gate)),
            "dropped",
            Duration::ZERO,
        );
        h.set_browsing(true);
        h.enqueue(Job::Browse(list_at(1)));
        h.enqueue(Job::Refresh);
        h.set_browsing(false);
        release.send(()).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::Refreshed(Ok(())))
        );
        assert_eq!(*lock(&net.log), ["refresh"]);
    }

    #[test]
    fn browsing_holds_the_window_past_the_linger_and_up_to_the_hold() {
        let wifi = FakeWifi::default();
        let hold = Duration::from_millis(600);
        let (h, rx) = holding(ListNet::default(), wifi.clone(), "hold", hold);
        h.set_browsing(true);
        h.enqueue(Job::Browse(list_at(0)));
        assert!(listed(&rx).1.is_ok());
        let t = Instant::now();
        assert!(
            !restored_within(&wifi, Duration::from_millis(300)),
            "open past the linger"
        );
        assert!(restored_within(&wifi, Duration::from_millis(900)));
        assert!(
            t.elapsed() >= Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn leaving_after_more_than_the_linger_closes_the_window_at_once() {
        let wifi = FakeWifi::default();
        let hold = Duration::from_secs(30);
        let (h, rx) = holding(ListNet::default(), wifi.clone(), "leave", hold);
        h.set_browsing(true);
        h.enqueue(Job::Browse(list_at(0)));
        assert!(listed(&rx).1.is_ok());
        assert!(!restored_within(&wifi, Duration::from_millis(200)));
        h.set_browsing(false);
        assert!(restored_within(&wifi, Duration::from_millis(500)));
    }

    #[test]
    fn a_refused_window_answers_a_browse_and_a_book_add() {
        struct NoWifi;
        impl Wifi for NoWifi {
            fn window(&self, _: &AtomicBool, _: &mut dyn FnMut()) -> Result<(), String> {
                Err("OTA not blocked".into())
            }
        }
        let (h, rx) = holding(ListNet::default(), NoWifi, "nolist", Duration::ZERO);
        h.enqueue(Job::Browse(list_at(7)));
        assert_eq!(listed(&rx), (7, Err(BrowseErr::NoConnection)));
        h.enqueue(Job::BookAdd(BookIndexEntry {
            id: "b1".into(),
            ..BookIndexEntry::default()
        }));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::BookOpened {
                id: "b1".into(),
                ok: false
            })
        );
    }

    #[test]
    fn book_add_stores_the_entry_before_it_opens_the_book() {
        let net = ListNet::default();
        let (h, rx) = holding(net.clone(), FakeWifi::default(), "bookadd", Duration::ZERO);
        h.enqueue(Job::BookAdd(BookIndexEntry {
            id: "b1".into(),
            ..BookIndexEntry::default()
        }));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(NetDone::BookOpened {
                id: "b1".into(),
                ok: true
            })
        );
        assert_eq!(*lock(&net.log), ["upsert b1", "open b1"]);
    }

    #[test]
    fn stop_cancels_a_stuck_connect_wait_within_the_bound() {
        /// A window whose connect wait only ends when the stop flag fires, as `with_wifi` does.
        struct Connecting(Arc<AtomicBool>);
        impl Wifi for Connecting {
            fn window(&self, stop: &AtomicBool, _: &mut dyn FnMut()) -> Result<(), String> {
                self.0.store(true, Ordering::SeqCst);
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err("cancelled".into())
            }
        }
        let d = tmp("cancelwait");
        let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
        let entered = Arc::new(AtomicBool::new(false));
        let mut h = NetHandle::spawn(
            FakeNet::default(),
            Connecting(Arc::clone(&entered)),
            outbox,
            Duration::ZERO,
            |_| {},
        );
        h.enqueue(Job::Refresh);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !entered.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut ops = crate::sysops::tests::Fake::default();
        let t = Instant::now();
        let joined = bounded_exit(&mut h, Duration::from_secs(3), &|| true, &mut ops, &|_| {});
        assert!(joined, "the cancelled wait lets the worker join");
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(ops.calls.is_empty(), "no forced-off needed");
        let _ = std::fs::remove_dir_all(&d);
    }
}
