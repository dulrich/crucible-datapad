//! The session loop: input threads, the thin event loop (receive, coalesce, heartbeat, timers,
//! dispatch to [`Session`] handlers) and the one applier of their draw requests.

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use feeds::cache::{now_secs, Cache};
use screen::{Rect, Screen, UpdateMode, Waveform};

use crate::bookshelf::{self, ShelfResult, ShelfStart};
use crate::coalesce;
use crate::config::{self, Config};
use crate::display::{self, invert_outline, ms_since, target_rect, Display, Timing, HIGHLIGHT_PX};
use crate::effects::{self, FxDone};
use crate::input::{is_power_press, Gesture, Recogniser};
use crate::lifecycle::{self, beat, STOP};
use crate::light::Light;
use crate::logf;
use crate::net::{self, Job, NetDone, NetHandle, Outbox, RealWifi};
use crate::session::{state_path, Draw, Drawn, NetCmd, Req, Session, Sys, Wave};
use crate::state::State;
use crate::store::DeviceNet;
use crate::suspend::{Idle, Suspender};
use crate::sysops::{self, RealOps};
use crate::uevent;
use crate::usb;
use crate::view::{drain_step, is_stale, key_step, resolve, DownClock, View};
use evdev::{decode_event, RawEvent, EVENT_SIZE};

const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);

/// One session-loop event: what the input threads send, and what the page-turn drain sets aside
/// (a drained touch is held as the gesture it completed).
enum Event {
    Touch(RawEvent),
    /// A recognised gesture (only ever held by the drain, never sent).
    Gesture(Gesture),
    /// event0 KEY_POWER value 1.
    Power,
    /// A network worker result.
    Net(NetDone),
    /// A UDC link edge (`online` true, `offline` false).
    UsbLink(bool),
    /// A charger edge (present true, absent false).
    PowerSource(bool),
    /// An effects worker result (a light write, a battery read).
    Fx(FxDone),
    /// An off-loop Bookshelf `cc.db` read finished.
    Shelf(ShelfResult),
}

fn input_thread(tx: mpsc::Sender<(Instant, Event)>) {
    let Some(f) = sysops::touch_file().and_then(|f| f.try_clone().ok()) else {
        logf!("input: touch node not open, no input");
        return;
    };
    std::thread::spawn(move || {
        let mut f: File = f;
        let mut b = [0u8; EVENT_SIZE];
        loop {
            if let Err(e) = f.read_exact(&mut b) {
                logf!("input: read failed: {e}");
                return;
            }
            if tx
                .send((Instant::now(), Event::Touch(decode_event(&b))))
                .is_err()
            {
                return;
            }
        }
    });
}

/// The power key node: opened read-only and never grabbed, so powerd keeps seeing the key too.
const POWER_KEY: &str = "/dev/input/event0";

/// Start the power key reader; `true` when it is live (the node opened). Auto-away runs only then.
fn power_thread(tx: mpsc::Sender<(Instant, Event)>) -> bool {
    let mut f = match File::open(POWER_KEY) {
        Ok(f) => f,
        Err(e) => {
            logf!("power key: open {POWER_KEY}: {e}; no away screen this session");
            return false;
        }
    };
    logf!("power key: reading {POWER_KEY} (no grab)");
    std::thread::spawn(move || {
        let mut b = [0u8; EVENT_SIZE];
        loop {
            if let Err(e) = f.read_exact(&mut b) {
                logf!("power key: read failed: {e}");
                return;
            }
            if is_power_press(decode_event(&b)) && tx.send((Instant::now(), Event::Power)).is_err()
            {
                return;
            }
        }
    });
    true
}

/// Starts the Bookshelf read on a short-lived named thread; nothing joins it, so a result after
/// the session ended is never read.
struct ShelfThread {
    tx: Arc<Mutex<mpsc::Sender<(Instant, Event)>>>,
}

impl ShelfStart for ShelfThread {
    fn start(&mut self) -> bool {
        let tx = Arc::clone(&self.tx);
        match std::thread::Builder::new()
            .name("shelf-query".into())
            .spawn(move || {
                let r = bookshelf::query_shelf();
                let _ = net::lock(&tx).send((Instant::now(), Event::Shelf(r)));
            }) {
            Ok(_) => true,
            Err(e) => {
                logf!("bookshelf: query thread: {e}");
                false
            }
        }
    }
}

/// A power press made before the last power-caused whole-frame redraw (away entry or exit) finished
/// is stale and dropped; presses during any other redraw are honored.
fn fresh_power(s: &Session, at: Instant) -> bool {
    let stale = is_stale(s.power_quiet, at);
    if stale {
        logf!("power key: dropped (pressed during redraw)");
    }
    !stale
}

/// What the applier reports for a whole-frame draw (the tap latency log).
#[derive(Default)]
struct Shown {
    rendered: Option<Instant>,
    timing: Timing,
}

/// The one place requests take effect: network commands first, then the draws in order.
fn apply(s: &mut Session, disp: &mut Display, net: &NetHandle, req: Req) -> Shown {
    // Before the commands: a list request queued by this one must find the hold on, and a view
    // left must drop the queued request.
    net.set_browsing(s.browsing());
    for c in req.net {
        match c {
            NetCmd::Refresh => {
                if net.enqueue(Job::Refresh) {
                    logf!("refresh: queued");
                }
            }
            NetCmd::Fetch(id) => {
                net.enqueue(Job::Fetch(id));
            }
            NetCmd::BookOpen(id) => {
                net.enqueue(Job::BookOpen(id));
            }
            NetCmd::BookImages { id, rev, section } => {
                net.enqueue(Job::BookImages { id, rev, section });
            }
            NetCmd::BookAdd(entry) => {
                net.enqueue(Job::BookAdd(entry));
            }
            NetCmd::Browse(query) => {
                net.enqueue(Job::Browse(query));
            }
            NetCmd::Prefetch(ids) => prefetch(net, ids),
            NetCmd::OutboxChanged => net.outbox_changed(),
            NetCmd::DropPrefetch => net.drop_prefetch(),
        }
    }
    if disp.fb.orientation() != s.orientation {
        disp.fb.set_orientation(s.orientation);
    }
    let mut shown = Shown::default();
    for d in req.draws {
        match d {
            Draw::Busy => {
                s.render(now_secs());
                if let Some(f) = &s.frame {
                    // Status line is antialiased gray text: DU (2-level) garbles and ghosts it, so
                    // it takes GL16; the refresh segment is pure black/white and keeps the fast DU.
                    let [status, button] = ui::busy_rects(s.orientation);
                    disp.update(&f.surface, status, Waveform::Gl16, UpdateMode::Partial);
                    disp.update(&f.surface, button, Waveform::Du, UpdateMode::Partial);
                }
            }
            Draw::Away {
                hhmm,
                content,
                by_press,
            } => {
                let f = ui::away_with(&s.fonts, s.orientation, &hhmm, &content);
                let (w, m) = s.policy.away();
                // Critical: suspend and the away stamps count from its completion. One immediate
                // retry of the draw (not the transition); still incomplete, the loop retries it.
                let mut t = disp.whole_critical(&f, w, m);
                if t.complete.is_none() {
                    t = disp.whole_critical(&f, w, m);
                }
                s.highlighted = None;
                s.whole_replaced();
                if t.complete.is_some() {
                    s.away_pending = None;
                    s.drawn(Drawn::Away { by_press }, Instant::now());
                } else {
                    logf!("display: away draw incomplete; suspend held, retrying");
                    s.away_pending = Some(Draw::Away {
                        hhmm,
                        content,
                        by_press,
                    });
                }
            }
            Draw::Whole {
                wave,
                turned,
                prefetch_index,
            } => {
                s.render(now_secs());
                shown.rendered = Some(Instant::now());
                if let Some(f) = &s.frame {
                    let (w, m) = match wave {
                        Wave::Nav => s.policy.nav(),
                        Wave::Fixed(w, m) => (w, m),
                    };
                    // A page turn stamps `turn_quiet`: it waits under either policy.
                    shown.timing = if turned {
                        disp.whole_critical(f, w, m)
                    } else {
                        disp.whole(f, w, m)
                    };
                }
                // Every whole-frame send (page turns too) stamps `nav_quiet` at its submission.
                if let Some(t) = shown.timing.submitted {
                    s.nav_quiet = Some(t);
                }
                s.whole_sent(shown.timing.submitted.is_some());
                s.drawn(Drawn::Whole, Instant::now());
                if turned {
                    s.turn_quiet = Some(Instant::now());
                }
                s.sched.drawn_full();
                s.policy.drawn_full();
                s.highlighted = None;
                if prefetch_index && matches!(s.view, View::Index { .. }) {
                    // Every index page show prefetches that page (never while away: taps are
                    // ignored then).
                    let ids = s.visible_rows();
                    let n = ids.len();
                    prefetch(
                        net,
                        net::prefetch_ids(ids, &s.read_set(), n, s.light.away()),
                    );
                }
            }
            Draw::Overlay => {
                // Waveform and region: the `page_turn` partial (`RedrawPolicy::overlay`) over the
                // bounding box of the pixels that changed (the strip and the panel), never a
                // whole-page full refresh, so showing or hiding does not flash the page.
                let before = s.frame.as_ref().map(|f| f.surface.clone());
                s.render(now_secs());
                if let Some(f) = &s.frame {
                    let (w, m) = s.policy.overlay();
                    let (fw, fh) = f.size();
                    let rect = before
                        .as_ref()
                        .and_then(|b| display::diff_rect(b, &f.surface))
                        .or_else(|| before.is_none().then(|| Rect::new(0, 0, fw, fh)));
                    if let Some(r) = rect {
                        // Stamps `overlay_quiet`: waits under either policy.
                        shown.timing = disp.update_critical(&f.surface, r, w, m);
                        if let Some(t) = shown.timing.submitted {
                            s.nav_quiet = Some(t);
                        }
                    }
                }
                s.highlighted = None;
                s.whole_replaced();
                s.drawn(Drawn::Whole, Instant::now());
                s.overlay_quiet = Some(Instant::now());
            }
            Draw::Search => {
                // The query row and the results area only. The results are antialiased gray text,
                // so a gray partial (GL16, as the status line), never the 2-level DU.
                s.render(now_secs());
                shown.rendered = Some(Instant::now());
                if let Some(f) = &s.frame {
                    // One update over both rects (they are stacked, 8 px apart): two updates
                    // each waited ~0.5 s for the panel, so a key took twice as long.
                    let x0 = f.dynamic.iter().map(|r| r.x).min();
                    let y0 = f.dynamic.iter().map(|r| r.y).min();
                    let x1 = f.dynamic.iter().map(|r| r.x + r.w as i32).max();
                    let y1 = f.dynamic.iter().map(|r| r.y + r.h as i32).max();
                    if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (x0, y0, x1, y1) {
                        let r = Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
                        shown.timing =
                            disp.update(&f.surface, r, Waveform::Gl16, UpdateMode::Partial);
                        if let Some(t) = shown.timing.submitted {
                            s.search_quiet = Some(t);
                        }
                    }
                }
            }
            Draw::Highlight(x, y) => {
                if let Some(f) = s.frame.as_mut() {
                    if let Some(r) = target_rect(f, x, y) {
                        invert_outline(&mut f.surface, r, HIGHLIGHT_PX);
                        disp.flash(&f.surface, r, s.policy.highlight());
                        invert_outline(&mut f.surface, r, HIGHLIGHT_PX);
                        s.highlighted = Some(r);
                    }
                }
            }
            Draw::Tick { wave, dynamic } => {
                s.render(now_secs());
                if let Some(f) = &s.frame {
                    let (w, m) = match wave {
                        Wave::Nav => s.policy.nav(),
                        Wave::Fixed(w, m) => (w, m),
                    };
                    if dynamic {
                        for r in &f.dynamic {
                            disp.update(&f.surface, *r, w, m);
                        }
                    } else {
                        // The scheduler's whole draw (how a power wake lands) stamps `nav_quiet`.
                        if let Some(t) = disp.whole(f, w, m).submitted {
                            s.nav_quiet = Some(t);
                        }
                        s.whole_replaced();
                        s.drawn(Drawn::Tick, Instant::now());
                    }
                }
            }
        }
    }
    shown
}

/// Queue a prefetch of `ids` (already filtered by [`net::prefetch_ids`]).
fn prefetch(net: &NetHandle, ids: Vec<String>) {
    if !ids.is_empty() {
        net.enqueue(Job::Prefetch(ids));
    }
}

/// What `run()` does after the restore, as the session ended: the session's typed exit intent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum After {
    /// Exit gesture, signal, input loss: restore only.
    #[default]
    None,
    /// Settings' `Exit Datapad` button: `on_exit` and the normal restore, as the exit gesture.
    Exit,
    /// The USB button: the hand-back ran; spawn `relaunch-wait` after the restore.
    UsbRelaunch,
    /// A Bookshelf book (raw path): spawn `book-wait` for it after the restore.
    OpenBook(String),
}

impl After {
    /// The book to open, for [`After::OpenBook`].
    pub fn book(&self) -> Option<&str> {
        match self {
            After::OpenBook(p) => Some(p),
            _ => None,
        }
    }
}

fn usb_line(msg: &str) {
    crate::log::line_to(lifecycle::USB_LOG, msg);
}

/// How long the USB exit waits for the net worker before it gives up and exits anyway.
const USB_JOIN_BOUND: Duration = Duration::from_secs(3);

/// The USB hand-back: marker first (from then on nothing under `/mnt/us` is written, in either
/// process), then a bounded net shutdown that never leaves a window's Wi-Fi on; the caller returns the
/// normal exit code so `run()` restores and `finish()`es.
fn usb_hand_back(s: &mut Session, net: &mut NetHandle) -> i32 {
    // The light worker stops before the marker and the restore (it writes nothing under `/mnt/us`).
    s.fx.close();
    // The open item's page goes into state.json before the marker (nothing writes after it).
    s.on_exit();
    if let Err(e) = lifecycle::mark_handback() {
        usb_line(&format!("usb host: marker FAILED: {e}"));
    }
    usb_line("usb host: hand-back");
    net::bounded_exit(
        net,
        USB_JOIN_BOUND,
        &net::radio_on_by_window,
        s.ops.as_mut(),
        &usb_line,
    );
    0
}

/// Every normal exit path drains the display first (before `on_exit`, the effects close, the USB
/// marker and the net drop), so `logf!` is still allowed here.
fn exit_drain(disp: &mut Display) {
    let n = disp.drain(display::WAIT);
    if n > 0 {
        logf!("display: exit drain expired, {n} unresolved");
    }
}

/// The device session: [`setup`], then [`run_loop`] until an exit path returns.
pub fn session(cfg: Config, disp: Display, state: State, light_ok: bool) -> (i32, After) {
    run_loop(setup(cfg, disp, state, light_ok))
}

/// What [`setup`] hands the loop: the session, its display, the net worker (dropped, cancel +
/// join so Wi-Fi is restored, on every return from the loop, before run() calls finish()), the
/// event receiver, the recogniser and the session's start instant.
struct Live {
    s: Session,
    disp: Display,
    net: NetHandle,
    rx: mpsc::Receiver<(Instant, Event)>,
    rec: Recogniser,
    t0: Instant,
}

/// Start the input, power key, uevent, net, effects and shelf sources, build the session and draw
/// the first (cached) paint.
fn setup(cfg: Config, mut disp: Display, state: State, light_ok: bool) -> Live {
    disp.set_policy(cfg.display_wait);
    logf!("display: wait={}", cfg.display_wait.name());
    let (tx, rx) = mpsc::channel();
    input_thread(tx.clone());
    let power_key_live = power_thread(tx.clone());
    {
        // A stale marker was cleared at the start of run(), before this thread exists.
        let utx = tx.clone();
        uevent::spawn(move |e| {
            let m = match e {
                uevent::Edge::Udc(online) => Event::UsbLink(online),
                uevent::Edge::Charger(present) => Event::PowerSource(present),
            };
            utx.send((Instant::now(), m)).is_ok()
        });
    }
    let (outbox, err) = Outbox::load(Path::new(config::OUTBOX_PATH));
    if let Some(e) = err {
        logf!("outbox: {e}; starting empty");
    }
    let outbox = Arc::new(Mutex::new(outbox));
    let linger = Duration::from_secs(cfg.net_linger_secs);
    // Owned by the loop ([`Live`]): dropped (cancel + join, so Wi-Fi is restored) on every return,
    // before run() calls finish().
    let fx_tx = Mutex::new(tx.clone());
    let shelf_tx = Arc::new(Mutex::new(tx.clone()));
    let tx = Mutex::new(tx);
    let t0 = Instant::now();
    // B6: the recogniser works in the opened panel's (portrait) pixels.
    let g = disp.fb.inner().geometry();
    let rec = Recogniser::new(g.width, g.height, ui::EXIT_SIZE, state.orientation);
    let mut ops = RealOps;
    let light = Light::new(
        &mut ops,
        light_ok,
        state.prefs.light_levels_or(&cfg),
        state.light,
    );
    // Light writes and battery reads leave the main loop (closed before every restore).
    let fx = effects::Worker::spawn(RealOps, move |d| {
        let _ = net::lock(&fx_tx).send((Instant::now(), Event::Fx(d)));
    });
    let mut s = Session::new(
        cfg,
        Cache::new(feeds::cache::DEFAULT_DIR).with_write_guard(lifecycle::writes_allowed),
        &state,
        light,
        Sys {
            ops: Box::new(ops),
            fx: Box::new(fx),
            shelf: Box::new(ShelfThread { tx: shelf_tx }),
        },
        outbox,
        state_path(),
    );
    let (net_cfg, shelf_ids) = (s.cfg.clone(), Arc::clone(&s.shelf_ids));
    let net = NetHandle::spawn(
        move || {
            DeviceNet::new(
                net_cfg.clone(),
                Cache::new(feeds::cache::DEFAULT_DIR).with_write_guard(lifecycle::writes_allowed),
            )
            .with_shelf_ids(Arc::clone(&shelf_ids))
        },
        RealWifi,
        Arc::clone(&s.outbox),
        linger,
        move |d| {
            let _ = net::lock(&tx).send((Instant::now(), Event::Net(d)));
        },
    );
    // The first battery read stays on the main loop; later ones go through the worker.
    s.battery = effects::read_battery(s.ops.as_mut());
    s.power_key_live = power_key_live;
    let powered = usb::charger_present();
    s.seed_power(powered, 0.0);
    logf!(
        "power: charger {} (start), auto-away {} min, power key {}",
        if powered { "present" } else { "absent" },
        s.auto_away_min(),
        if power_key_live { "live" } else { "not live" }
    );
    s.light.apply(s.fx.as_mut());
    // First paint from the file cache, before the scheduler's first tick brings Wi-Fi up for the
    // initial refresh (which then redraws): the dashboard appears in ~1 s, not after the fetches.
    s.render(now_secs());
    if let Some(f) = &s.frame {
        let (w, m) = s.policy.away();
        disp.whole_critical(f, w, m);
        logf!("first paint (cached): {} ms", t0.elapsed().as_millis());
    }
    Live {
        s,
        disp,
        net,
        rx,
        rec,
        t0,
    }
}

/// The event loop: one event per iteration (a held one first, else a receive), one dispatch over
/// it, then the highlight clear, the heartbeat, the tick and the suspend point.
fn run_loop(live: Live) -> (i32, After) {
    let Live {
        mut s,
        mut disp,
        mut net,
        rx,
        mut rec,
        t0,
    } = live;
    let ms = |t: Instant| t.duration_since(t0).as_millis() as u64;
    let secs = |t: Instant| t.duration_since(t0).as_secs_f64();
    // Each contact's touch-down instant, whichever receive path saw its down.
    let clock: Cell<DownClock> = Cell::new(DownClock::default());
    let feed = |g: Option<&Gesture>, at: Instant, contact: bool| {
        let mut c = clock.get();
        let d = c.feed(g, at, contact);
        clock.set(c);
        d
    };
    let drained = |g: Option<&Gesture>, at: Instant, contact: bool, held: bool| {
        let mut c = clock.get();
        c.drained(g, at, contact, held);
        clock.set(c);
    };
    let mut last_beat = Instant::now();
    let mut last_tick: Option<Instant> = None;
    let mut input_alive = true;
    // Set aside by the page-turn drain, processed before the next receive.
    let mut held: Option<(Instant, Event)> = None;
    let mut sleeper = Suspender::new(s.suspend_enabled());
    // The suspend point drains the display at most once per latest submission while away.
    let mut drained_at: Option<u32> = None;
    loop {
        if STOP.load(Ordering::SeqCst) {
            logf!("signal received, exiting");
            exit_drain(&mut disp);
            s.on_exit();
            s.fx.close();
            return (0, After::None);
        }
        let timeout = if rec.is_down() {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(500)
        };
        let mut ev_at = Instant::now();
        // The receive timed out with nothing pending: the only state the suspend point accepts.
        let mut timed_out = false;
        // A held event's idle reset was taken when the drain set it aside.
        let ev = if let Some(h) = held.take() {
            Some(h)
        } else if input_alive {
            match rx.recv_timeout(timeout) {
                Ok((t, e)) => {
                    // Any touch resets the idle clock (contact down and the exit hold included), as
                    // does a power press.
                    if matches!(e, Event::Touch(_) | Event::Power) {
                        s.note_input(secs(t));
                    }
                    Some((t, e))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    timed_out = true;
                    None
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    logf!("input threads ended; exit only via signal or watchdog");
                    input_alive = false;
                    None
                }
            }
        } else {
            std::thread::sleep(timeout);
            None
        };
        let mut now = now_secs();
        let mut gesture = None;
        let mut power = false;
        // The exit hold's clock: a queued event's own instant, the wall clock only when nothing was
        // received. Polling a backlog with `now` aged a queued short tap in the corner past the hold
        // (a tap on `home` behind ~6 s of key redraws exited, 2026-11-28 trial).
        let hold_clock = ev.as_ref().map_or_else(Instant::now, |(t, _)| *t);
        match ev {
            None => {}
            Some((t, Event::Touch(raw))) => {
                ev_at = t;
                gesture = rec.event(raw, ms(t));
            }
            Some((t, Event::Gesture(g))) => {
                ev_at = t;
                gesture = Some(g);
            }
            // Staleness is judged with the press's own instant (a held press keeps it).
            Some((t, Event::Power)) => {
                power = fresh_power(&s, t);
                if power {
                    let req = s.on_power(now);
                    apply(&mut s, &mut disp, &net, req);
                }
            }
            // Returns here, before the tick and the suspend point, so it also pre-empts a re-suspend.
            Some((_, Event::UsbLink(online))) => {
                // Logged before the hand-back return, so a recurrence of the button question leaves evidence.
                logf!("usb: udc {}", if online { "online" } else { "offline" });
                match usb::edge_action(s.cfg.usb, online) {
                    usb::EdgeAction::HandBack => {
                        exit_drain(&mut disp);
                        return (usb_hand_back(&mut s, &mut net), After::None);
                    }
                    usb::EdgeAction::Ignore => {}
                    usb::EdgeAction::SetLink(l) => {
                        usb::set_link(l);
                        usb_line(&format!("usb link: {l:?}"));
                        if matches!(s.view, View::Dashboard) && !s.light.away() {
                            let req = Req {
                                draws: vec![Draw::Whole {
                                    wave: Wave::Nav,
                                    turned: false,
                                    prefetch_index: false,
                                }],
                                ..Req::default()
                            };
                            apply(&mut s, &mut disp, &net, req);
                        }
                    }
                }
                // The tick's clock is read after the edge, as before the event merge.
                now = now_secs();
            }
            Some((_, Event::PowerSource(present))) => {
                logf!(
                    "power: charger {}",
                    if present { "present" } else { "absent" }
                );
                let req = s.on_power_source(present, now, t0.elapsed().as_secs_f64());
                apply(&mut s, &mut disp, &net, req);
            }
            Some((_, Event::Fx(d))) => s.on_fx(d),
            Some((_, Event::Shelf(r))) => {
                let req = s.on_shelf(r);
                apply(&mut s, &mut disp, &net, req);
            }
            Some((_, Event::Net(d))) => {
                let req = s.on_net(d);
                apply(&mut s, &mut disp, &net, req);
            }
        }
        // Every iteration without a gesture polls, whatever its event, so the exit hold fires
        // under non-touch traffic.
        let gesture = gesture.or_else(|| rec.poll(ms(hold_clock)));
        // Fed before the away arm, so a down made while away is kept for its release.
        let g_down = feed(gesture.as_ref(), ev_at, rec.is_down());
        match gesture {
            // The top-left exit zone stays live while away: it is the safety hatch.
            Some(Gesture::Exit) => {
                logf!("exit gesture");
                exit_drain(&mut disp);
                s.on_exit();
                s.fx.close();
                return (0, After::None);
            }
            Some(g) if s.light.away() => logf!("away: ignoring {g:?}"),
            Some(Gesture::Down(x, y)) => {
                let req = s.on_down(x, y, ev_at);
                apply(&mut s, &mut disp, &net, req);
            }
            Some(g @ (Gesture::Tap(..) | Gesture::Swipe(_))) => {
                let t_down = g_down.unwrap_or(ev_at);
                // A swipe maps to a page turn and never activates the target under its start;
                // like a tap it abandons a pending uncached open.
                let (x, y) = match g {
                    Gesture::Tap(x, y) => (x, y),
                    _ => (0, 0),
                };
                let target = resolve(&s.view, s.frame.as_ref(), s.controls_shown(), g);
                let orientation = s.orientation;
                // Touches and presses the drain consumes still count as input (idle reset).
                // Shared by the page-turn and key drains, of which only one runs.
                let drained_input: Cell<Option<Instant>> = Cell::new(None);
                let held_c: Cell<Option<(Instant, Event)>> = Cell::new(None);
                let rec_c = RefCell::new(&mut rec);
                // Gestures the page-turn drain merged into this one (turns beyond the first).
                let coalesced = Cell::new(0usize);
                // The last search key the key drain folded in (its release instant).
                let last_key: Cell<Option<Instant>> = Cell::new(None);
                let handler_start = Instant::now();
                let in_tab = match g {
                    Gesture::Tap(..) => Session::tab_cell_hit(s.frame.as_ref(), x, y),
                    _ => None,
                };
                let req = s.on_tap_at(
                    target.as_ref(),
                    in_tab,
                    t_down,
                    now,
                    |s, first| {
                        let dr = coalesce::drain(
                            first,
                            || rx.try_recv().ok(),
                            |(at, item)| match item {
                                Event::Touch(ev) => {
                                    drained_input.set(Some(at));
                                    let mut r = rec_c.borrow_mut();
                                    let g = r.event(ev, ms(at));
                                    let step = drain_step(
                                        &s.view,
                                        s.frame.as_ref(),
                                        s.controls_shown(),
                                        s.turn_quiet,
                                        g,
                                        at,
                                        |g| (at, Event::Gesture(g)),
                                    );
                                    let held = matches!(step, coalesce::Step::Barrier(_));
                                    drained(g.as_ref(), at, r.is_down(), held);
                                    step
                                }
                                Event::Power => {
                                    drained_input.set(Some(at));
                                    coalesce::Step::Barrier((at, Event::Power))
                                }
                                other => coalesce::Step::Barrier((at, other)),
                            },
                        );
                        held_c.set(dr.barrier);
                        coalesced.set(dr.turns.saturating_sub(1));
                        (dr.delta, dr.turns)
                    },
                    |s| {
                        let kb = coalesce::drain_keys(
                            || rx.try_recv().ok(),
                            |(at, item)| match item {
                                Event::Touch(ev) => {
                                    drained_input.set(Some(at));
                                    let mut r = rec_c.borrow_mut();
                                    let g = r.event(ev, ms(at));
                                    let step = key_step(
                                        &s.view,
                                        s.frame.as_ref(),
                                        s.controls_shown(),
                                        g,
                                        |g| (at, Event::Gesture(g)),
                                    );
                                    let held = matches!(step, coalesce::KeyStep::Barrier(_));
                                    drained(g.as_ref(), at, r.is_down(), held);
                                    if matches!(step, coalesce::KeyStep::Key(_)) {
                                        last_key.set(Some(at));
                                    }
                                    step
                                }
                                Event::Power => {
                                    drained_input.set(Some(at));
                                    coalesce::KeyStep::Barrier((at, Event::Power))
                                }
                                other => coalesce::KeyStep::Barrier((at, other)),
                            },
                        );
                        held_c.set(kb.barrier);
                        coalesced.set(kb.keys.len());
                        kb.keys
                    },
                );
                let (drained_input, coalesced, last_key) =
                    (drained_input.get(), coalesced.get(), last_key.get());
                if let Some(h) = held_c.take() {
                    held = Some(h);
                }
                if let Some(at) = drained_input {
                    s.note_input(secs(at));
                }
                if s.orientation != orientation {
                    rec.set_orientation(s.orientation);
                }
                match std::mem::take(&mut s.after) {
                    After::None => {}
                    After::Exit => {
                        exit_drain(&mut disp);
                        s.on_exit();
                        s.fx.close();
                        return (0, After::None);
                    }
                    After::UsbRelaunch => {
                        exit_drain(&mut disp);
                        usb_line("usb button: hand-back and relaunch");
                        return (usb_hand_back(&mut s, &mut net), After::UsbRelaunch);
                    }
                    After::OpenBook(path) => {
                        exit_drain(&mut disp);
                        s.on_exit();
                        s.fx.close();
                        // The open happens in run() after finish(); the net worker joins here first.
                        logf!(
                            "bookshelf: ending the session to open {path}; joining the net worker"
                        );
                        drop(net);
                        logf!("bookshelf: net worker joined");
                        return (0, After::OpenBook(path));
                    }
                }
                let shown = apply(&mut s, &mut disp, &net, req);
                if last_key.is_some() {
                    // The triggering key's touch-down highlight: a drained down may leave the
                    // recogniser down, so the loop's clear below would skip it; clear it here.
                    if let Some(r) = s.highlighted.take() {
                        if let Some(f) = &s.frame {
                            let (w, m) = s.policy.highlight_clear();
                            disp.update(&f.surface, r, w, m);
                        }
                    }
                }
                logf!(
                    "tap {x},{y} {target:?} recognized={} handled={} rendered={} submitted={} complete={} ms at={} dispatch={} fence={} coalesced={coalesced} last={}",
                    ms_since(t_down, Some(ev_at)),
                    ms_since(handler_start, shown.rendered),
                    ms_since(t_down, shown.rendered),
                    ms_since(t_down, shown.timing.submitted),
                    ms_since(t_down, shown.timing.complete),
                    ms(ev_at),
                    ms_since(ev_at, Some(handler_start)),
                    shown.timing.fence.as_millis(),
                    ms(last_key.unwrap_or(ev_at)),
                );
            }
            None => {}
        }
        if let Some(r) = s.highlighted.filter(|_| !rec.is_down()) {
            // No redraw replaced the highlight (drag, or a tap that changed nothing): clear it.
            if let Some(f) = &s.frame {
                let (w, m) = s.policy.highlight_clear();
                disp.update(&f.surface, r, w, m);
            }
            s.highlighted = None;
        }
        if last_beat.elapsed() >= HEARTBEAT_EVERY {
            beat();
            last_beat = Instant::now();
        }
        if last_tick.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            && gesture.is_none()
            && !power
        {
            continue;
        }
        last_tick = Some(Instant::now());
        let req = s.on_tick(now, t0.elapsed().as_secs_f64());
        apply(&mut s, &mut disp, &net, req);
        // The suspend point (after the tick, so a due away-mode tick has been applied). A new `Event`
        // variant (e.g. a USB plug) arriving after a resume pre-empts the re-suspend: the receive
        // then does not time out.
        // An incomplete away draw is retried once per iteration (while still away).
        if let Some(d) = s.away_pending.take() {
            if s.light.away() {
                let req = Req {
                    draws: vec![d],
                    ..Req::default()
                };
                apply(&mut s, &mut disp, &net, req);
            }
        }
        sleeper.set_enabled(s.suspend_enabled());
        // Away entry (and so its grace) counts from a completed away draw.
        if s.away_pending.is_none()
            && sleeper.track(s.light.away(), Instant::now(), now_secs(), s.battery)
        {
            s.request_battery();
        }
        let quiet = timed_out && held.is_none() && !rec.is_down() && gesture.is_none() && !power;
        if !s.light.away() {
            drained_at = None;
        } else if quiet
            && s.away_pending.is_none()
            && !disp.settled()
            && drained_at != Some(disp.last_marker())
        {
            // Delay suspend until the display settles, not refuse it forever.
            drained_at = Some(disp.last_marker());
            let n = disp.drain(display::WAIT);
            if n > 0 {
                logf!("display: away drain expired, {n} unresolved");
            }
        }
        let idle = Idle {
            quiet,
            net: net.idle(),
            light: s.fx.light_idle(),
            display: s.away_pending.is_none() && disp.settled(),
        };
        if sleeper.step(s.ops.as_mut(), idle, Instant::now(), &now_secs, &beat) {
            last_beat = Instant::now();
        }
    }
}
