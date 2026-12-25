//! The I/O seams (`Net`, `Wifi`), the radio window and its bounded exit.

use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use feeds::models::{BookIndexEntry, BookList, BookListQuery};
use feeds::wifi::{with_wifi, Lipc, RealLipc, WifiError, WifiOpts};

use crate::logf;
use crate::net::NetHandle;
use crate::sysops::SystemOps;

// ---- I/O seams ----

/// Why a book list request gave no page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseErr {
    /// Everything but the two below, a refused window included.
    NoConnection,
    /// The exporter serves no books (404) or its first scan is running (503).
    NotServed,
}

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
    /// A Wi-Fi window opened (CONNECTED, route up); called before any other method in it.
    fn window_opened(&mut self) {}
    /// The window ends: nothing made for it may outlive this call (the radio is restored next).
    fn window_closed(&mut self) {}
    /// Fetch every feed and the reading index into the cache (stop checked between requests).
    fn refresh(&mut self, stop: &AtomicBool);
    /// Uncached or stale (see [`needs_fetch`]).
    fn needs_fetch(&mut self, id: &str) -> bool;
    /// Item JSON then all its images (re-downloaded); records the rev only on full success.
    fn fetch_item(&mut self, id: &str, stop: &AtomicBool) -> Fetched;
    /// `POST /reading/<id>/read`; `Ok(status)` for any HTTP answer, `Err` for transport failures
    /// and a stop.
    fn post_read(&mut self, id: &str, read: bool, stop: &AtomicBool) -> Result<u16, String>;
    /// Re-read the local books index by lookup (an error, 404 or 503 keeps the previous one);
    /// `true` = a new index was stored.
    fn refresh_books(&mut self, _stop: &AtomicBool) -> bool {
        false
    }
    /// Open transaction of one book (`books::BookStore::open`); `true` = a complete rev is readable.
    fn open_book(&mut self, _id: &str, _stop: &AtomicBool) -> bool {
        false
    }
    /// Put a browsed book's entry into the local index (before its open).
    fn upsert_book(&mut self, _entry: &BookIndexEntry, _stop: &AtomicBool) {}
    /// One page of the exporter's book list.
    fn browse(
        &mut self,
        _query: &BookListQuery,
        _stop: &AtomicBool,
    ) -> Result<BookList, BrowseErr> {
        Err(BrowseErr::NoConnection)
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

/// The device: `with_wifi` (OTA check, enable, wait for CONNECTED, restore on drop), then a short
/// wait for the route.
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
        let r = with_wifi(&RealLipc, Path::new("/"), opts, || {
            let t = Instant::now();
            let up = wait_route(stop, ROUTE_WAIT, ROUTE_POLL, &has_route);
            let ms = t.elapsed().as_millis();
            match up {
                true if ms < ROUTE_POLL.as_millis() => {}
                true => logf!("net: route up {ms} ms after CONNECTED"),
                false => logf!("net: no route {ms} ms after CONNECTED; going on"),
            }
            f();
        });
        // `with_wifi` has restored the prior value on every path by now.
        RADIO_ON_BY_WINDOW.store(false, Ordering::SeqCst);
        r.map_err(|e| e.to_string())
    }
}

/// `wifid` reports CONNECTED once it has an address; the default route is set by another process
/// (`cmd`) up to about a second later, and until then every call fails with ENETUNREACH.
const ROUTE_WAIT: Duration = Duration::from_secs(5);
const ROUTE_POLL: Duration = Duration::from_millis(50);

/// Whether the kernel has a route off the local network. Connecting a UDP socket only looks the
/// route up, it sends nothing; the address is a documentation one (RFC 5737).
fn has_route() -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|s| s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)))
        .is_ok()
}

/// Poll `route` until it holds, `bound` has passed or `stop` is set; returns whether it held. The
/// window goes on without one: a feed on the local network needs no default route.
fn wait_route(
    stop: &AtomicBool,
    bound: Duration,
    poll: Duration,
    route: &dyn Fn() -> bool,
) -> bool {
    let t = Instant::now();
    loop {
        if route() {
            return true;
        }
        if stop.load(Ordering::SeqCst) || t.elapsed() >= bound {
            return false;
        }
        std::thread::sleep(poll);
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
    /// A `Job::Browse` finished (or its window was refused).
    BookList {
        query: BookListQuery,
        result: Result<BookList, BrowseErr>,
    },
    /// A Refresh stored a new books index.
    BookIndex,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::lock;
    use std::collections::VecDeque;
    use std::sync::Mutex;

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
    fn route_wait_ends_with_the_route_the_bound_or_a_stop() {
        let (ms, long) = (Duration::from_millis, Duration::from_secs(60));
        let go = AtomicBool::new(false);
        let asked = std::cell::Cell::new(0);
        let third = || {
            asked.set(asked.get() + 1);
            asked.get() == 3
        };
        assert!(wait_route(&go, long, ms(1), &third));
        assert_eq!(asked.get(), 3, "asked until it held, then no more");

        assert!(!wait_route(&go, ms(20), ms(1), &|| false), "bounded");

        let t = Instant::now();
        assert!(!wait_route(&AtomicBool::new(true), long, ms(1), &|| false));
        assert!(t.elapsed() < Duration::from_secs(5), "a stop ends it");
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
