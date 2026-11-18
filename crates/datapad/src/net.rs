//! The device network worker: the only Wi-Fi user of the session.
//!
//! - Pure policy (host-tested): the job [`Queue`] (Refresh dedupe, Fetch priority, prefetch dedupe),
//!   the mark-read [`Outbox`] (toggle rule, versioned flush settle), the stale-by-rev rule
//!   ([`needs_fetch`]) and prefetch selection ([`prefetch_ids`]).
//! - The worker thread ([`NetHandle::spawn`]) blocks until a job is queued, opens one Wi-Fi window
//!   ([`Wifi`]), flushes the outbox first, drains the queue in priority order, lingers for more
//!   jobs, then closes the window. I/O is behind [`Net`] so the loop runs on host with fakes.
//! - Shutdown: [`NetHandle`] is owned by `event_loop::session()`; dropping it (every return path) sets the
//!   stop flag, wakes the worker and **joins** it, so `with_wifi`'s guard has restored the prior
//!   `wirelessEnable` before `lifecycle::finish()` runs. Stop is checked between requests and in the
//!   linger wait: the join waits for at most one in-flight request (bounded by the per-call
//!   timeout of that fetch: 15 s in `store.rs`, 30 s in `away.rs`) or the Wi-Fi connect wait, plus the restore. The panic-hook path (`finish()` from the hook) cannot
//!   join the worker; that risk is unchanged from before (a panic mid-window may leave Wi-Fi on).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use feeds::wifi::{with_wifi, Lipc, RealLipc, WifiError, WifiOpts};

use crate::logf;
use crate::sysops::SystemOps;

/// Poison-tolerant lock: a panicked holder never wedges the session.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- jobs ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// Feeds + reading index.
    Refresh,
    /// Send the outbox.
    Flush,
    /// Fetch these items if uncached or stale (JSON then images).
    Prefetch(Vec<String>),
    /// A user open of an uncached item; jumps the queue.
    Fetch(String),
    /// A user open of an exporter book (staging + swap of its current rev); jumps the queue like
    /// `Fetch`.
    BookOpen(String),
    /// Fetch the images of `section` and the next one of the book's complete rev `rev`
    /// (prefetch class: FIFO, dropped with the prefetch).
    BookImages {
        id: String,
        rev: String,
        section: u32,
    },
}

/// Pending jobs. Pop order: user opens (`Fetch`/`BookOpen`, latest first), Flush, Refresh, book
/// image jobs (FIFO), Prefetch batches (FIFO).
#[derive(Debug, Default)]
pub struct Queue {
    /// `Job::Fetch` / `Job::BookOpen`, newest at the front.
    user: VecDeque<Job>,
    flush: bool,
    refresh: bool,
    refresh_running: bool,
    prefetch: VecDeque<Vec<String>>,
    book_images: VecDeque<(String, String, u32)>,
}

impl Queue {
    /// Queue `job`; `false` when it was a duplicate (Refresh queued or running, Fetch of a queued
    /// id, Prefetch whose ids are all already queued).
    pub fn push(&mut self, job: Job) -> bool {
        match job {
            Job::Refresh => {
                if self.refresh || self.refresh_running {
                    return false;
                }
                self.refresh = true;
                true
            }
            Job::Flush => !std::mem::replace(&mut self.flush, true),
            j @ (Job::Fetch(_) | Job::BookOpen(_)) => {
                if self.user.contains(&j) {
                    return false;
                }
                self.user.push_front(j);
                true
            }
            Job::BookImages { id, rev, section } => {
                let k = (id, rev, section);
                if self.book_images.contains(&k) {
                    return false;
                }
                self.book_images.push_back(k);
                true
            }
            Job::Prefetch(ids) => {
                let mut fresh: Vec<String> = Vec::new();
                for id in ids {
                    let queued = self.user.contains(&Job::Fetch(id.clone()))
                        || fresh.contains(&id)
                        || self.prefetch.iter().any(|b| b.contains(&id));
                    if !queued {
                        fresh.push(id);
                    }
                }
                if fresh.is_empty() {
                    return false;
                }
                self.prefetch.push_back(fresh);
                true
            }
        }
    }

    pub fn pop(&mut self) -> Option<Job> {
        if let Some(j) = self.user.pop_front() {
            return Some(j);
        }
        if std::mem::take(&mut self.flush) {
            return Some(Job::Flush);
        }
        if std::mem::take(&mut self.refresh) {
            self.refresh_running = true;
            return Some(Job::Refresh);
        }
        if let Some((id, rev, section)) = self.book_images.pop_front() {
            return Some(Job::BookImages { id, rev, section });
        }
        self.prefetch.pop_front().map(Job::Prefetch)
    }

    /// The running Refresh finished (a new one may be queued again).
    pub fn refresh_done(&mut self) {
        self.refresh_running = false;
    }

    pub fn is_empty(&self) -> bool {
        self.user.is_empty()
            && !self.flush
            && !self.refresh
            && self.prefetch.is_empty()
            && self.book_images.is_empty()
    }

    pub fn drop_prefetch(&mut self) {
        self.prefetch.clear();
        self.book_images.clear();
    }

    /// Everything queued, in pop order (used when a window could not be opened).
    pub fn drain(&mut self) -> Vec<Job> {
        std::iter::from_fn(|| self.pop()).collect()
    }
}

// ---- outbox ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    value: bool,
    /// Bumped on every toggle (process-unique); a flush removes the entry only if unchanged.
    version: u64,
    inflight: bool,
}

/// How the exporter answered one mark write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 2xx: the vault holds the value.
    Sent,
    /// 404: the item left the exported set; nothing to retry.
    Gone,
    /// 409 / 502 / 503 / other / network error: retried next window.
    Kept(String),
}

pub fn outcome(r: &Result<u16, String>) -> Outcome {
    match r {
        Ok(c) if (200..300).contains(c) => Outcome::Sent,
        Ok(404) => Outcome::Gone,
        Ok(c) => Outcome::Kept(format!("status {c}")),
        Err(e) => Outcome::Kept(e.clone()),
    }
}

/// Queued mark-read writes, persisted as `{ "<id>": bool }` (latest value per id), plus the ids the
/// exporter confirmed `true` this session (memory only, hidden until an index no longer lists them).
#[derive(Debug)]
pub struct Outbox {
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
    confirmed: HashSet<String>,
    next: u64,
}

impl Outbox {
    pub fn empty(path: &Path) -> Outbox {
        Outbox {
            path: path.to_path_buf(),
            entries: BTreeMap::new(),
            confirmed: HashSet::new(),
            next: 0,
        }
    }

    /// Load `path`; missing is empty and silent, malformed is empty plus a message for the log.
    pub fn load(path: &Path) -> (Outbox, Option<String>) {
        let mut o = Outbox::empty(path);
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (o, None),
            Err(e) => return (o, Some(format!("{}: {e}", path.display()))),
        };
        match serde_json::from_str::<BTreeMap<String, bool>>(&text) {
            Ok(m) => {
                for (id, value) in m {
                    o.next += 1;
                    o.entries.insert(
                        id,
                        Entry {
                            value,
                            version: o.next,
                            inflight: false,
                        },
                    );
                }
                (o, None)
            }
            Err(e) => (o, Some(format!("{}: malformed: {e}", path.display()))),
        }
    }

    /// Atomic save (tmp + fsync + rename) of `{ "<id>": bool }`.
    pub fn save(&self) -> Result<(), String> {
        // Refused (handed back): a silent `Ok`, nothing written.
        crate::lifecycle::guarded_write(|| {
            let m: BTreeMap<&str, bool> = self
                .entries
                .iter()
                .map(|(k, e)| (k.as_str(), e.value))
                .collect();
            let body = serde_json::to_string(&m).map_err(|e| e.to_string())? + "\n";
            feeds::cache::write_atomic(&self.path, body.as_bytes())
                .map_err(|e| format!("write {}: {e}", self.path.display()))
        })
        .unwrap_or(Ok(()))
    }

    /// The device's view of the mark: the queued value, else the confirmed state.
    pub fn marked(&self, id: &str) -> bool {
        self.entries
            .get(id)
            .map_or_else(|| self.confirmed.contains(id), |e| e.value)
    }

    /// Ids hidden from the index: outbox `true` ∪ confirmed `true` (minus queued `false`).
    pub fn read_set(&self) -> HashSet<String> {
        let mut s: HashSet<String> = self
            .confirmed
            .iter()
            .filter(|id| self.entries.get(*id).is_none_or(|e| e.value))
            .cloned()
            .collect();
        s.extend(
            self.entries
                .iter()
                .filter(|(_, e)| e.value)
                .map(|(k, _)| k.clone()),
        );
        s
    }

    /// Flip the mark of `id`; returns the new mark. Going back to what the exporter already has
    /// (confirmed state) with nothing in flight drops the entry instead of queueing a write.
    pub fn toggle(&mut self, id: &str) -> bool {
        let new = !self.marked(id);
        let base = self.confirmed.contains(id);
        self.next += 1;
        let version = self.next;
        match self.entries.get_mut(id) {
            Some(e) if !e.inflight && new == base => {
                self.entries.remove(id);
            }
            Some(e) => {
                e.value = new;
                e.version = version;
            }
            None => {
                self.entries.insert(
                    id.to_string(),
                    Entry {
                        value: new,
                        version,
                        inflight: false,
                    },
                );
            }
        }
        new
    }

    /// Entries not already being sent.
    pub fn pending(&self) -> bool {
        self.entries.values().any(|e| !e.inflight)
    }

    /// `(id, value, version)` of every entry not in flight, now marked in flight.
    pub fn snapshot(&mut self) -> Vec<(String, bool, u64)> {
        self.entries
            .iter_mut()
            .filter(|(_, e)| !e.inflight)
            .map(|(k, e)| {
                e.inflight = true;
                (k.clone(), e.value, e.version)
            })
            .collect()
    }

    /// Apply the answer to a write of `(id, value, version)`. The entry is removed on Sent/Gone only
    /// if its version is still the sent one (a toggle during the write survives, audit E2).
    pub fn settle(&mut self, id: &str, value: bool, version: u64, o: &Outcome) {
        match o {
            Outcome::Sent if value => {
                self.confirmed.insert(id.to_string());
            }
            Outcome::Sent | Outcome::Gone => {
                self.confirmed.remove(id);
            }
            Outcome::Kept(_) => {}
        }
        let done = !matches!(o, Outcome::Kept(_));
        if let Some(e) = self.entries.get_mut(id) {
            e.inflight = false;
            if done && e.version == version {
                self.entries.remove(id);
            }
        }
    }

    /// A fetched index lists `listed`: confirmed ids it no longer lists are dropped.
    pub fn prune_confirmed(&mut self, listed: &HashSet<String>) {
        self.confirmed.retain(|id| listed.contains(id));
    }
}

/// Send every pending entry (lock released during each request), settle, persist. Returns the
/// number of writes attempted. Stop is checked between requests; unsent entries stay queued.
pub fn flush(
    outbox: &Mutex<Outbox>,
    post: &mut dyn FnMut(&str, bool) -> Result<u16, String>,
    stop: &AtomicBool,
) -> usize {
    let snap = lock(outbox).snapshot();
    let mut n = 0;
    for (id, value, version) in snap {
        let o = if stop.load(Ordering::SeqCst) {
            Outcome::Kept("stopping".into())
        } else {
            n += 1;
            let r = post(&id, value);
            let o = outcome(&r);
            logf!("net: flush {id} read={value}: {o:?}");
            o
        };
        lock(outbox).settle(&id, value, version, &o);
    }
    if n > 0 {
        if let Err(e) = lock(outbox).save() {
            logf!("net: outbox save: {e}");
        }
    }
    n
}

// ---- staleness and prefetch ----

/// Whether an item must be (re)fetched: uncached, or the index carries a `rev` that differs from the
/// rev the cached copy was fetched against. An item cached without a stored rev (before revs were
/// recorded, or whose last re-fetch failed) is stale once the index carries one. An index entry
/// with `rev: None` (old exporter) never invalidates a cached item.
pub fn needs_fetch(cached: bool, index_rev: Option<&str>, stored_rev: Option<&str>) -> bool {
    if !cached {
        return true;
    }
    index_rev.is_some_and(|r| stored_rev != Some(r))
}

/// Prefetch candidates: the first `top` of `ids` not in the read set; nothing while away (no Wi-Fi
/// is brought up for prefetch with the screen away). Uncached/stale filtering is the worker's.
pub fn prefetch_ids(
    ids: impl IntoIterator<Item = String>,
    read: &HashSet<String>,
    top: usize,
    away: bool,
) -> Vec<String> {
    if away {
        return Vec::new();
    }
    ids.into_iter()
        .filter(|id| !read.contains(id))
        .take(top)
        .collect()
}

// ---- I/O seams ----

/// What one item fetch achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fetched {
    /// The item JSON is cached (it can be opened).
    pub json: bool,
    /// JSON and every image succeeded (the rev was recorded).
    pub complete: bool,
}

/// Network I/O, called only inside a Wi-Fi window by the worker.
pub trait Net {
    /// Fetch every feed and the reading index into the cache (stop checked between requests).
    fn refresh(&mut self, stop: &AtomicBool);
    /// Uncached or stale (see [`needs_fetch`]).
    fn needs_fetch(&mut self, id: &str) -> bool;
    /// Item JSON then all its images (re-downloaded); records the rev only on full success.
    fn fetch_item(&mut self, id: &str, stop: &AtomicBool) -> Fetched;
    /// `POST /reading/<id>/read`; `Ok(status)` for any HTTP answer, `Err` for transport failures.
    fn post_read(&mut self, id: &str, read: bool) -> Result<u16, String>;
    /// Fetch `/books/index.json` into the book store (an error or 404 keeps the previous index);
    /// `true` = a new index was stored.
    fn refresh_books(&mut self, _stop: &AtomicBool) -> bool {
        false
    }
    /// Open transaction of one book (`books::BookStore::open`); `true` = a complete rev is readable.
    fn open_book(&mut self, _id: &str, _stop: &AtomicBool) -> bool {
        false
    }
    /// Images of `section` and the next one into the complete rev `rev`.
    fn book_images(&mut self, _id: &str, _rev: &str, _section: u32, _stop: &AtomicBool) {}
}

/// One Wi-Fi window around `f`, restoring the prior state afterwards.
pub trait Wifi {
    /// `stop` is the worker's cancel flag: a connect wait in progress gives up (restoring the prior
    /// radio state) when it is set.
    fn window(&self, stop: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String>;
}

/// The device: `with_wifi` (OTA check, enable, wait for CONNECTED, restore on drop).
pub struct RealWifi;

/// Set while a [`RealWifi`] window may have turned the radio on (prior `wirelessEnable` was `0`):
/// read by the bounded USB exit, which must not leave that radio on if the worker is still inside the
/// window when the wait gives up.
static RADIO_ON_BY_WINDOW: AtomicBool = AtomicBool::new(false);

/// Whether a window of this session may currently have the radio on that it turned on.
pub fn radio_on_by_window() -> bool {
    RADIO_ON_BY_WINDOW.load(Ordering::SeqCst)
}

impl Wifi for RealWifi {
    fn window(&self, stop: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), String> {
        // Record the prior before `with_wifi` can enable (a failed read counts as "off": a spurious
        // `wirelessEnable 0` write on the exit path is harmless, a radio left on is not).
        let was_off = RealLipc
            .get_prop("com.lab126.cmd", "wirelessEnable")
            .map_or(true, |v| v.trim() == "0");
        RADIO_ON_BY_WINDOW.store(was_off, Ordering::SeqCst);
        let opts = WifiOpts {
            cancel: Some(stop),
            ..WifiOpts::default()
        };
        let r = with_wifi(&RealLipc, Path::new("/"), opts, f);
        // `with_wifi` has restored the prior value on every path by now.
        RADIO_ON_BY_WINDOW.store(false, Ordering::SeqCst);
        r.map_err(|e| e.to_string())
    }
}

/// The USB-exit shutdown: give the worker up to `bound` to finish; when it does not, make sure the
/// radio a window turned on (`radio_on()`) is off again via `ops` and go on (process exit ends the
/// worker). Returns whether the worker joined in time. `log` receives one line about the outcome.
pub fn bounded_exit(
    net: &mut NetHandle,
    bound: Duration,
    radio_on: &dyn Fn() -> bool,
    ops: &mut dyn SystemOps,
    log: &dyn Fn(&str),
) -> bool {
    let t = Instant::now();
    if net.shutdown_bounded(bound) {
        log(&format!(
            "net worker joined in {} ms",
            t.elapsed().as_millis()
        ));
        return true;
    }
    log(&format!(
        "net worker still busy after {} ms; giving up",
        bound.as_millis()
    ));
    if radio_on() {
        force_radio_off(
            &mut |v| match v {
                Some(v) => ops
                    .lipc_set("com.lab126.cmd", "wirelessEnable", v)
                    .map(|()| String::new()),
                None => ops.lipc_get("com.lab126.cmd", "wirelessEnable"),
            },
            READBACK_POLL,
            READBACK_RETRY_AFTER,
            READBACK_DEADLINE,
            log,
        );
    }
    false
}

/// Read-back cadence of the forced-off fallback: poll every 250 ms, re-issue the set once if the
/// radio still reads on after 1 s, give up reporting after 2 s.
const READBACK_POLL: Duration = Duration::from_millis(250);
const READBACK_RETRY_AFTER: Duration = Duration::from_millis(1000);
const READBACK_DEADLINE: Duration = Duration::from_millis(2000);

/// Set `wirelessEnable 0`, then read it back until it trims to `0` (see the `READBACK_*` consts).
/// Every reading, with elapsed ms, and the outcome go to `log`. Returns whether it read `0`.
fn force_radio_off(
    io: &mut dyn FnMut(Option<&str>) -> Result<String, String>,
    poll: Duration,
    retry_after: Duration,
    deadline: Duration,
    log: &dyn Fn(&str),
) -> bool {
    let t = Instant::now();
    log(&format!(
        "radio left on by a window: wirelessEnable 0 -> {:?}",
        io(Some("0")).map(|_| ())
    ));
    let mut retried = false;
    loop {
        std::thread::sleep(poll);
        let ms = t.elapsed().as_millis();
        let r = io(None);
        log(&format!("wirelessEnable read-back at {ms} ms: {r:?}"));
        if r.as_ref().is_ok_and(|v| v.trim() == "0") {
            log(&format!("radio confirmed off after {ms} ms"));
            return true;
        }
        let el = t.elapsed();
        if el >= deadline {
            log(&format!("radio still on after {ms} ms: giving up"));
            return false;
        }
        if !retried && el >= retry_after {
            retried = true;
            log(&format!(
                "wirelessEnable re-issued at {ms} ms: 0 -> {:?}",
                io(Some("0")).map(|_| ())
            ));
        }
    }
}

/// Whether a refused window's error text is the wedge kind: a lipc failure or the CONNECTED
/// timeout (`feeds::wifi::WifiError::{Lipc, ConnectTimeout}`, as rendered by `to_string`). OTA not
/// blocked, an unexpected prior value and a cancel are not.
pub fn is_wedge(err: &str) -> bool {
    err.starts_with("lipc: ") || err == WifiError::ConnectTimeout.to_string()
}

/// Results for the main loop (sent as `In::Net`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetDone {
    /// A Refresh finished; `Err` = the window was refused (OTA, lipc, connect timeout).
    Refreshed(Result<(), String>),
    /// A user-requested Fetch finished; `ok` = the item JSON is cached.
    Fetched { id: String, ok: bool },
    /// A `Job::BookOpen` finished; `ok` = a complete rev is readable (possibly the old one).
    BookOpened { id: String, ok: bool },
    /// A Refresh stored a new books index.
    BookIndex,
}

// ---- worker ----

#[derive(Default)]
struct Inner {
    queue: Queue,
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
        mut net: N,
        wifi: W,
        outbox: Arc<Mutex<Outbox>>,
        linger: Duration,
        done: impl Fn(NetDone) + Send + 'static,
    ) -> NetHandle
    where
        N: Net + Send + 'static,
        W: Wifi + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        let sh = Arc::clone(&shared);
        let join = std::thread::spawn(move || {
            worker_loop(&sh, &mut net, &wifi, &outbox, linger, &done);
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

fn worker_loop<N: Net, W: Wifi>(
    sh: &Shared,
    net: &mut N,
    wifi: &W,
    outbox: &Mutex<Outbox>,
    linger: Duration,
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
            if lock(outbox).pending() {
                flush(outbox, &mut |id, v| net.post_read(id, v), stop);
            }
            while let Some(job) = next_job(sh, linger) {
                jobs += 1;
                run_job(sh, net, outbox, job, done);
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
                    Job::Flush | Job::Prefetch(_) | Job::BookImages { .. } => {}
                }
            }
        }
    }
}

/// The next job, waiting up to `linger` for one; `None` (window closes) on timeout or stop.
fn next_job(sh: &Shared, linger: Duration) -> Option<Job> {
    let deadline = Instant::now() + linger;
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
        Job::BookImages { id, rev, section } => net.book_images(&id, &rev, section, stop),
        Job::Flush => {
            flush(outbox, &mut |id, v| net.post_read(id, v), stop);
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
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-net-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn wedge_kinds_are_lipc_and_connect_timeout_only() {
        let wedge = [WifiError::Lipc("cmState".into()), WifiError::ConnectTimeout];
        let other = [
            WifiError::OtaNotBlocked(vec!["x".into()]),
            WifiError::UnexpectedPrior("maybe".into()),
            WifiError::Cancelled,
        ];
        assert!(wedge.iter().all(|e| is_wedge(&e.to_string())));
        assert!(!other.iter().any(|e| is_wedge(&e.to_string())));
    }

    #[test]
    fn refresh_is_never_duplicated() {
        let mut q = Queue::default();
        assert!(q.push(Job::Refresh));
        assert!(!q.push(Job::Refresh), "queued");
        assert_eq!(q.pop(), Some(Job::Refresh));
        assert!(!q.push(Job::Refresh), "running");
        q.refresh_done();
        assert!(q.push(Job::Refresh), "after completion");
    }

    #[test]
    fn fetch_jumps_and_prefetch_dedupes() {
        let mut q = Queue::default();
        assert!(q.push(Job::Prefetch(ids(&["a", "b", "a"]))));
        assert!(!q.push(Job::Prefetch(ids(&["b"]))), "already queued");
        assert!(q.push(Job::Prefetch(ids(&["b", "c"]))));
        q.push(Job::Refresh);
        q.push(Job::Flush);
        q.push(Job::Fetch("x".into()));
        q.push(Job::Fetch("y".into()));
        assert!(!q.push(Job::Fetch("y".into())));
        assert_eq!(
            q.drain(),
            vec![
                Job::Fetch("y".into()),
                Job::Fetch("x".into()),
                Job::Flush,
                Job::Refresh,
                Job::Prefetch(ids(&["a", "b"])),
                Job::Prefetch(ids(&["c"])),
            ]
        );
        assert!(q.is_empty());
    }

    #[test]
    fn outbox_toggle_persist_round_trip() {
        let d = tmp("outbox");
        let p = d.join("outbox.json");
        let (mut o, e) = Outbox::load(&p);
        assert!(e.is_none(), "missing file is silent");
        assert!(o.toggle("a"));
        assert!(o.toggle("b"));
        assert!(!o.toggle("b"), "unsent unmark");
        o.save().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":true}\n");
        let (o2, _) = Outbox::load(&p);
        assert_eq!(o2.read_set(), HashSet::from(["a".to_string()]));
        assert!(o2.marked("a") && !o2.marked("b"));
        std::fs::write(&p, "nope").unwrap();
        let (o3, e) = Outbox::load(&p);
        assert!(e.is_some() && o3.read_set().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unmark_after_confirm_queues_false() {
        let d = tmp("confirm");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        lock(&m).toggle("a");
        let stop = AtomicBool::new(false);
        flush(&m, &mut |_, _| Ok(200), &stop);
        assert!(lock(&m).read_set().contains("a"), "confirmed stays hidden");
        assert!(!lock(&m).pending());
        assert!(!lock(&m).toggle("a"));
        assert!(lock(&m).pending(), "unmark of a sent mark is a false write");
        assert!(lock(&m).read_set().is_empty());
        lock(&m).prune_confirmed(&HashSet::new());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn flush_outcomes() {
        let d = tmp("outcomes");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        for id in ["ok", "gone", "held", "bad", "err", "off"] {
            lock(&m).toggle(id);
        }
        let stop = AtomicBool::new(false);
        let n = flush(
            &m,
            &mut |id, _| match id {
                "ok" => Ok(200),
                "gone" => Ok(404),
                "held" => Ok(409),
                "bad" => Ok(502),
                "off" => Ok(503),
                _ => Err("connect refused".into()),
            },
            &stop,
        );
        assert_eq!(n, 6);
        let o = lock(&m);
        let left: Vec<&String> = o.entries.keys().collect();
        assert_eq!(left, ["bad", "err", "held", "off"]);
        assert!(o.pending(), "kept entries are no longer in flight");
        assert!(o.confirmed.contains("ok") && !o.confirmed.contains("gone"));
        let saved = std::fs::read_to_string(d.join("o.json")).unwrap();
        assert_eq!(
            saved,
            "{\"bad\":true,\"err\":true,\"held\":true,\"off\":true}\n"
        );
        drop(o);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Audit E2: a toggle while the write is in flight survives the 200 and is sent next window.
    #[test]
    fn toggle_during_inflight_write_survives() {
        let d = tmp("e2");
        let m = Mutex::new(Outbox::empty(&d.join("o.json")));
        lock(&m).toggle("a");
        let stop = AtomicBool::new(false);
        flush(
            &m,
            &mut |id, v| {
                assert!(v);
                assert!(!lock(&m).toggle(id), "user unmarks mid-request");
                Ok(200)
            },
            &stop,
        );
        let o = lock(&m);
        assert_eq!(
            o.entries.get("a").map(|e| (e.value, e.inflight)),
            Some((false, false)),
            "the newer false is still queued"
        );
        assert!(!o.marked("a") && o.read_set().is_empty());
        drop(o);
        let mut sent = Vec::new();
        flush(
            &m,
            &mut |id, v| {
                sent.push((id.to_string(), v));
                Ok(200)
            },
            &stop,
        );
        assert_eq!(sent, [("a".to_string(), false)]);
        assert!(lock(&m).entries.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_by_rev() {
        assert!(needs_fetch(false, None, None), "uncached");
        assert!(
            !needs_fetch(true, None, None),
            "old exporter never invalidates"
        );
        assert!(!needs_fetch(true, None, Some("1")));
        assert!(!needs_fetch(true, Some("1"), Some("1")));
        assert!(needs_fetch(true, Some("2"), Some("1")), "changed rev");
        assert!(needs_fetch(true, Some("2"), None), "cached without a rev");
        let i: feeds::models::ReadingIndex = serde_json::from_str(
            r#"{"items":[{"id":"a","title":"t","publication":null,"minutes":null,"fetchedAt":"x","rev":"00ff"},{"id":"b","title":"u","publication":null,"minutes":null,"fetchedAt":"x"}]}"#,
        )
        .unwrap();
        assert_eq!(i.items[0].rev.as_deref(), Some("00ff"));
        assert_eq!(i.items[1].rev, None);
    }

    #[test]
    fn no_prefetch_while_away() {
        let read = HashSet::from(["b".to_string()]);
        let all = ids(&["a", "b", "c", "d"]);
        assert_eq!(prefetch_ids(all.clone(), &read, 2, false), ids(&["a", "c"]));
        assert!(prefetch_ids(all.clone(), &read, 10, true).is_empty());
        assert!(prefetch_ids(all, &read, 0, false).is_empty());
        let mut q = Queue::default();
        q.push(Job::Prefetch(ids(&["a"])));
        q.push(Job::Refresh);
        q.drop_prefetch();
        assert_eq!(q.drain(), vec![Job::Refresh], "going away drops prefetch");
    }

    fn bi(id: &str, rev: &str, section: u32) -> Job {
        Job::BookImages {
            id: id.into(),
            rev: rev.into(),
            section,
        }
    }

    #[test]
    fn book_jobs_order_and_dedup() {
        let mut q = Queue::default();
        assert!(q.push(Job::Prefetch(ids(&["p"]))));
        assert!(q.push(bi("b", "r", 0)));
        assert!(q.push(bi("b", "r", 1)));
        assert!(!q.push(bi("b", "r", 0)), "duplicate image job");
        assert!(q.push(bi("b", "r2", 0)), "another rev is another job");
        assert!(q.push(Job::Fetch("f".into())));
        assert!(q.push(Job::BookOpen("x".into())));
        assert!(q.push(Job::BookOpen("y".into())));
        assert!(!q.push(Job::BookOpen("y".into())));
        assert!(q.push(Job::Refresh));
        assert_eq!(
            q.drain(),
            vec![
                Job::BookOpen("y".into()),
                Job::BookOpen("x".into()),
                Job::Fetch("f".into()),
                Job::Refresh,
                bi("b", "r", 0),
                bi("b", "r", 1),
                bi("b", "r2", 0),
                Job::Prefetch(ids(&["p"])),
            ]
        );
        q.push(bi("b", "r", 0));
        q.push(Job::BookOpen("z".into()));
        q.drop_prefetch();
        assert_eq!(q.drain(), vec![Job::BookOpen("z".into())], "images dropped");
    }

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
        fn post_read(&mut self, _: &str, _: bool) -> Result<u16, String> {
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
        fn post_read(&mut self, id: &str, read: bool) -> Result<u16, String> {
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

    fn run_force(reads: &[&str]) -> (bool, Vec<String>, usize) {
        let lines = Mutex::new(Vec::new());
        let log = |m: &str| lock(&lines).push(m.to_string());
        let mut sets = 0usize;
        let mut it = reads.iter().map(|s| s.to_string()).collect::<VecDeque<_>>();
        let last = reads.last().map(|s| s.to_string()).unwrap_or_default();
        let ok = force_radio_off(
            &mut |v| {
                if v.is_some() {
                    sets += 1;
                    Ok(String::new())
                } else {
                    Ok(it.pop_front().unwrap_or_else(|| last.clone()))
                }
            },
            Duration::from_millis(5),
            Duration::from_millis(20),
            Duration::from_millis(50),
            &log,
        );
        let l = lock(&lines).clone();
        (ok, l, sets)
    }

    #[test]
    fn readback_logs_readings_and_needs_no_retry_when_it_reads_off() {
        let (ok, lines, sets) = run_force(&["1\n", "0\n"]);
        assert!(ok);
        assert_eq!(sets, 1, "no retry");
        assert_eq!(
            lines.iter().filter(|l| l.contains("read-back at")).count(),
            2
        );
        assert!(lines.last().unwrap().contains("confirmed off"));
    }

    #[test]
    fn readback_reissues_once_and_reports_still_on() {
        let (ok, lines, sets) = run_force(&["1"]);
        assert!(!ok);
        assert_eq!(sets, 2, "one re-issue");
        assert!(lines.iter().any(|l| l.contains("re-issued")));
        assert!(lines.last().unwrap().contains("still on"));
    }
}
