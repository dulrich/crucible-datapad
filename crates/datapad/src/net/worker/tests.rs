use super::*;
use crate::net::test_support::{bi, ids, tmp};
use crate::net::{bounded_exit, BrowseErr, Fetched};
use feeds::models::{BookIndexEntry, BookList, BookListQuery};
use feeds::wifi::WifiError;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

/// The same fake in every window.
fn each<N: Clone>(net: &N) -> impl FnMut() -> N {
    let net = net.clone();
    move || net.clone()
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
        each(&net),
        FakeWifi::default(),
        outbox,
        Duration::from_secs(60),
        move |d| {
            let _ = lock(&tx).send(d);
        },
    );
    let t = Duration::from_secs(5);
    h.enqueue(Job::Refresh);
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::Refreshed(Ok(()))));
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::BookIndex));
    h.enqueue(Job::BookOpen("good".into(), None));
    assert_eq!(
        rx.recv_timeout(t),
        Ok(NetDone::BookOpened {
            id: "good".into(),
            ok: true
        })
    );
    h.enqueue(Job::BookOpen("bad".into(), None));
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

/// The result goes out before the book lookups; a refresh asked for while they run comes after them.
#[test]
fn a_refresh_during_the_book_lookups_is_kept_and_runs_after_them() {
    struct Lookups(Arc<Mutex<Vec<&'static str>>>, mpsc::Receiver<()>);
    impl Net for Lookups {
        fn refresh(&mut self, _: &AtomicBool) {
            lock(&self.0).push("refresh");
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
        fn refresh_books(&mut self, _: &AtomicBool) -> bool {
            lock(&self.0).push("lookups");
            // Bounded, so that a failed assertion does not hang the join.
            let _ = self.1.recv_timeout(Duration::from_secs(20));
            lock(&self.0).push("looked up");
            true
        }
    }
    let d = tmp("lookups");
    let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
    let log = Arc::new(Mutex::new(Vec::new()));
    let (release, gate) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let mut net = Some(Lookups(Arc::clone(&log), gate));
    let h = NetHandle::spawn(
        move || net.take().expect("one window"),
        FakeWifi::default(),
        outbox,
        Duration::from_secs(60),
        move |d| {
            let _ = tx.send(d);
        },
    );
    let t = Duration::from_secs(5);
    assert!(h.enqueue(Job::Refresh));
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::Refreshed(Ok(()))));
    let deadline = Instant::now() + t;
    while lock(&log).len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!h.idle(), "the lookups still run");
    assert!(h.enqueue(Job::Refresh), "not a duplicate");
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    assert_eq!(*lock(&log), ["refresh", "lookups"], "not started beside it");
    release.send(()).unwrap();
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::BookIndex));
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::Refreshed(Ok(()))));
    release.send(()).unwrap();
    assert_eq!(rx.recv_timeout(t), Ok(NetDone::BookIndex));
    let one = ["refresh", "lookups", "looked up"];
    assert_eq!(*lock(&log), [one, one].concat());
    drop(h);
    let _ = std::fs::remove_dir_all(&d);
}

#[derive(Clone, Default)]
struct FakeWifi {
    opened: Arc<AtomicUsize>,
    restored: Arc<AtomicUsize>,
}

impl Wifi for FakeWifi {
    fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), WifiError> {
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

struct NoWifi;
impl Wifi for NoWifi {
    fn window(&self, _: &AtomicBool, _: &mut dyn FnMut()) -> Result<(), WifiError> {
        Err(WifiError::OtaNotBlocked(vec!["x".into()]))
    }
}

/// Holds the teardown (after the jobs, before `window` returns) until released.
/// A window stuck inside its jobs (e.g. a connect wait) until released.
struct SlowTeardown(Mutex<mpsc::Receiver<()>>);
impl Wifi for SlowTeardown {
    fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), WifiError> {
        f();
        let _ = lock(&self.0).recv();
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
        each(&net),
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
    impl Drop for Trace {
        fn drop(&mut self) {
            lock(&self.0).push("close");
        }
    }
    struct Radio(Arc<Mutex<Vec<&'static str>>>);
    impl Wifi for Radio {
        fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), WifiError> {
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
        let made = Arc::clone(&log);
        let mut h = NetHandle::spawn(
            move || {
                lock(&made).push("open");
                Trace(Arc::clone(&made), panics)
            },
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
    let d = tmp("idle");
    let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
    let (release, gate) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let h = NetHandle::spawn(
        FakeNet::default,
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
    let d = tmp("usbexit");
    let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
    let (release, gate) = mpsc::channel();
    let mut h = NetHandle::spawn(
        FakeNet::default,
        SlowTeardown(Mutex::new(gate)),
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
        FakeNet::default,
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
    let d = tmp("refused");
    let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let h = NetHandle::spawn(
        FakeNet::default,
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
        Ok(NetDone::Refreshed(Err(WifiError::OtaNotBlocked(vec![
            "x".into()
        ]))))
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
    fn window(&self, _: &AtomicBool, f: &mut dyn FnMut()) -> Result<(), WifiError> {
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
    let h = NetHandle::spawn_holding(each(&net), wifi, outbox, linger, hold, move |d| {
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
    let (h, rx) = holding(ListNet::default(), NoWifi, "nolist", Duration::ZERO);
    h.enqueue(Job::Browse(list_at(7)));
    assert_eq!(listed(&rx), (7, Err(BrowseErr::NoConnection)));
    h.enqueue(Job::BookOpen(
        "b1".into(),
        Some(BookIndexEntry {
            id: "b1".into(),
            ..BookIndexEntry::default()
        }),
    ));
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
    h.enqueue(Job::BookOpen(
        "b1".into(),
        Some(BookIndexEntry {
            id: "b1".into(),
            ..BookIndexEntry::default()
        }),
    ));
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
        fn window(&self, stop: &AtomicBool, _: &mut dyn FnMut()) -> Result<(), WifiError> {
            self.0.store(true, Ordering::SeqCst);
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(WifiError::Cancelled)
        }
    }
    let d = tmp("cancelwait");
    let outbox = Arc::new(Mutex::new(Outbox::empty(&d.join("o.json"))));
    let entered = Arc::new(AtomicBool::new(false));
    let mut h = NetHandle::spawn(
        FakeNet::default,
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
