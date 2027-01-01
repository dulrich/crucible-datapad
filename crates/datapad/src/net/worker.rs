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
mod tests;
