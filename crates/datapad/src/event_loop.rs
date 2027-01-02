//! The session loop: input threads, the thin event loop (receive, coalesce, heartbeat, timers,
//! dispatch to [`Session`] handlers) and the one applier of their draw requests.

use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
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
use crate::view::{drain_step, resolve, DownClock, View};
use evdev::{decode_event, RawEvent, EVENT_SIZE};

const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);

/// One session-loop event: what the input threads send, and what the input drain sets aside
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
    let stale = s.gate.power_stale(at);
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
            NetCmd::Job(job) => {
                let refresh = job == Job::Refresh;
                if net.enqueue(job) && refresh {
                    logf!("refresh: queued");
                }
            }
            NetCmd::OutboxChanged => net.outbox_changed(),
            NetCmd::DropPrefetch => net.drop_prefetch(),
        }
    }
    if disp.fb.orientation() != s.orientation {
        disp.fb.set_orientation(s.orientation);
    }
    let mut shown = Shown::default();
    for d in req.draws {
        // What was drawn, its submission and its completion: each instant taken here in the arm, stamped once below.
        let report = match d {
            Draw::Busy => {
                s.render(now_secs());
                if let Some(f) = &s.frame {
                    // Status line is antialiased gray text: DU (2-level) garbles and ghosts it, so
                    // it takes GL16; the refresh segment is pure black/white and keeps the fast DU.
                    let [status, button] = ui::busy_rects(s.orientation);
                    disp.update(&f.surface, status, Waveform::Gl16, UpdateMode::Partial);
                    disp.update(&f.surface, button, Waveform::Du, UpdateMode::Partial);
                }
                None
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
                let done = t.complete.map(|_| Instant::now());
                if done.is_some() {
                    s.away_pending = None;
                } else {
                    logf!("display: away draw incomplete; suspend held, retrying");
                    s.away_pending = Some(Draw::Away {
                        hhmm,
                        content,
                        by_press,
                    });
                }
                Some((Drawn::Away { by_press }, t.submitted, done))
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
                    // A page turn stamps its completion: it waits under either policy.
                    shown.timing = if turned {
                        disp.whole_critical(f, w, m)
                    } else {
                        disp.whole(f, w, m)
                    };
                }
                let done = Instant::now();
                s.sched.drawn_full();
                s.policy.drawn_full();
                s.highlighted = None;
                if prefetch_index && matches!(s.view, View::Index { .. }) {
                    // Every index page show prefetches that page (never while away: taps are
                    // ignored then).
                    let ids = s.visible_rows();
                    let n = ids.len();
                    net.enqueue(Job::Prefetch(net::prefetch_ids(
                        ids,
                        &s.read_set(),
                        n,
                        s.light.away(),
                    )));
                }
                let what = if turned { Drawn::Turn } else { Drawn::Whole };
                Some((what, shown.timing.submitted, Some(done)))
            }
            Draw::Overlay => {
                // Waveform and region: the `page_turn` partial (`RedrawPolicy::overlay`) over the
                // bounding box of the pixels that changed (the strip and the panel), never a
                // whole-page full refresh, so showing or hiding does not flash the page.
                let before = s.frame.as_ref().map(|f| f.surface.clone());
                let mut submitted = None;
                s.render(now_secs());
                if let Some(f) = &s.frame {
                    let (w, m) = s.policy.overlay();
                    let (fw, fh) = f.size();
                    let rect = before
                        .as_ref()
                        .and_then(|b| display::diff_rect(b, &f.surface))
                        .or_else(|| before.is_none().then(|| Rect::new(0, 0, fw, fh)));
                    if let Some(r) = rect {
                        // Stamps its completion: waits under either policy.
                        shown.timing = disp.update_critical(&f.surface, r, w, m);
                        submitted = shown.timing.submitted;
                    }
                }
                s.highlighted = None;
                Some((Drawn::Overlay, submitted, Some(Instant::now())))
            }
            Draw::Search => {
                // The query row and the results area only. The results are antialiased gray text,
                // so a gray partial (GL16, as the status line), never the 2-level DU.
                s.render(now_secs());
                shown.rendered = Some(Instant::now());
                let mut submitted = None;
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
                        submitted = shown.timing.submitted;
                    }
                }
                Some((Drawn::Search, submitted, None))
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
                None
            }
            Draw::Tick { wave, dynamic } => {
                s.render(now_secs());
                s.frame.as_ref().and_then(|f| {
                    let (w, m) = match wave {
                        Wave::Nav => s.policy.nav(),
                        Wave::Fixed(w, m) => (w, m),
                    };
                    if dynamic {
                        for r in &f.dynamic {
                            disp.update(&f.surface, *r, w, m);
                        }
                        None
                    } else {
                        let t = disp.whole(f, w, m);
                        Some((Drawn::Tick, t.submitted, Some(Instant::now())))
                    }
                })
            }
        };
        if let Some((what, submitted, done)) = report {
            s.gate.sent(what, submitted);
            if let Some(at) = done {
                s.gate.drawn(what, at);
            }
        }
    }
    shown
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

/// The USB hand-back's own order, after the display drain of [`Live::end`]: the effects close, the state save, the marker (from then on nothing under `/mnt/us` is written, in either process), then a bounded net shutdown that never leaves a window's Wi-Fi on. Every other exit saves the state before the effects close, writes no marker and joins the net worker unbounded.
fn usb_hand_back(s: &mut Session, net: &mut NetHandle) {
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
}

/// Why the loop ended; [`Live::end`] runs the steps of each.
enum End {
    /// The corner hold, `Exit Datapad` or a signal.
    Leave,
    /// A USB link edge under `usb.mode` `handback`.
    UsbPlug,
    /// The dashboard's USB button.
    UsbButton,
    /// A stock-reader book (raw path).
    Book(String),
}

/// The device session: [`setup`], then [`run_loop`] until an exit path returns.
pub fn session(cfg: Config, disp: Display, state: State, light_ok: bool) -> (i32, After) {
    run_loop(setup(cfg, disp, state, light_ok))
}

/// What [`setup`] hands the loop: the session, its display, the net worker (dropped, cancel +
/// join so Wi-Fi is restored, on every return from the loop, before run() calls finish()), the
/// event receiver, the recogniser and the session's start instant. Fields drop in this order: the net worker is joined before the display and the session go.
struct Live {
    rx: mpsc::Receiver<(Instant, Event)>,
    net: NetHandle,
    disp: Display,
    s: Session,
    rec: Recogniser,
    t0: Instant,
    /// Each contact's touch-down instant, whichever receive path saw its down.
    clock: DownClock,
    last_beat: Instant,
    last_tick: Option<Instant>,
    input_alive: bool,
    /// Set aside by the input drain, processed before the next receive.
    held: Option<(Instant, Event)>,
    sleeper: Suspender,
    /// The suspend point drains the display at most once per latest submission while away.
    drained_at: Option<u32>,
}

impl Live {
    /// The shutdown order of every exit: the display drain first, then the state save and the effects close (the USB hand-back keeps its own order, [`usb_hand_back`]); `run()` restores after it. The net worker is joined when `self` drops, on a book open before the last log line.
    fn end(mut self, how: End) -> (i32, After) {
        // Before the USB marker, so `logf!` is still allowed here.
        let n = self.disp.drain(display::WAIT);
        if n > 0 {
            logf!("display: exit drain expired, {n} unresolved");
        }
        let after = match how {
            End::Leave => After::None,
            End::Book(path) => After::OpenBook(path),
            End::UsbPlug => {
                usb_hand_back(&mut self.s, &mut self.net);
                return (0, After::None);
            }
            End::UsbButton => {
                usb_line("usb button: hand-back and relaunch");
                usb_hand_back(&mut self.s, &mut self.net);
                return (0, After::UsbRelaunch);
            }
        };
        self.s.on_exit();
        self.s.fx.close();
        if let Some(path) = after.book() {
            // The open happens in run() after finish(); the net worker joins here first.
            logf!("bookshelf: ending the session to open {path}; joining the net worker");
            drop(self.net);
            logf!("bookshelf: net worker joined");
        }
        (0, after)
    }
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
        sleeper: Suspender::new(s.suspend_enabled()),
        s,
        disp,
        net,
        rx,
        rec,
        t0,
        clock: DownClock::default(),
        last_beat: Instant::now(),
        last_tick: None,
        input_alive: true,
        held: None,
        drained_at: None,
    }
}

/// The event loop: turns until a signal or a turn ends it, then the one shutdown.
fn run_loop(mut live: Live) -> (i32, After) {
    loop {
        if STOP.load(Ordering::SeqCst) {
            logf!("signal received, exiting");
            return live.end(End::Leave);
        }
        if let ControlFlow::Break(how) = live.turn() {
            return live.end(how);
        }
    }
}

/// What one event came to.
struct Seen {
    /// The instant of the touch or gesture, else the start of the turn.
    ev_at: Instant,
    /// The turn's wall clock.
    now: u64,
    gesture: Option<Gesture>,
    /// The touch-down instant of a tap or swipe.
    g_down: Option<Instant>,
    /// A fresh power press was handled.
    power: bool,
}

/// Milliseconds from the session start, the recogniser's clock.
fn ms(t0: Instant, t: Instant) -> u64 {
    t.duration_since(t0).as_millis() as u64
}

impl Live {
    /// One turn: one event (a held one first, else a receive), one dispatch over it, then the
    /// highlight clear, the heartbeat, the tick and the suspend point.
    fn turn(&mut self) -> ControlFlow<End> {
        let start = Instant::now();
        let (ev, timed_out) = self.receive();
        let seen = self.on_event(ev, start)?;
        self.on_gesture(&seen)?;
        if let Some(r) = self.s.highlighted.filter(|_| !self.rec.is_down()) {
            // No redraw replaced the highlight (drag, or a tap that changed nothing): clear it.
            if let Some(f) = &self.s.frame {
                let (w, m) = self.s.policy.highlight_clear();
                self.disp.update(&f.surface, r, w, m);
            }
            self.s.highlighted = None;
        }
        let acted = seen.gesture.is_some() || seen.power;
        if self.last_beat.elapsed() >= HEARTBEAT_EVERY {
            beat();
            self.last_beat = Instant::now();
        }
        if self
            .last_tick
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            && !acted
        {
            return ControlFlow::Continue(());
        }
        self.last_tick = Some(Instant::now());
        self.tick(seen.now);
        self.suspend_point(timed_out && !acted);
        ControlFlow::Continue(())
    }

    fn apply(&mut self, req: Req) -> Shown {
        apply(&mut self.s, &mut self.disp, &self.net, req)
    }

    fn note_input(&mut self, t: Instant) {
        self.s.note_input(t.duration_since(self.t0).as_secs_f64());
    }

    /// The next event, and whether the receive timed out with nothing pending: the only state the
    /// suspend point accepts.
    fn receive(&mut self) -> (Option<(Instant, Event)>, bool) {
        let timeout = if self.rec.is_down() {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(500)
        };
        let mut timed_out = false;
        // A held event's idle reset was taken when the drain set it aside.
        let ev = if let Some(h) = self.held.take() {
            Some(h)
        } else if self.input_alive {
            match self.rx.recv_timeout(timeout) {
                Ok((t, e)) => {
                    // Any touch resets the idle clock (contact down and the exit hold included), as
                    // does a power press.
                    if matches!(e, Event::Touch(_) | Event::Power) {
                        self.note_input(t);
                    }
                    Some((t, e))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    timed_out = true;
                    None
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    logf!("input threads ended; exit only via signal or watchdog");
                    self.input_alive = false;
                    None
                }
            }
        } else {
            std::thread::sleep(timeout);
            None
        };
        (ev, timed_out)
    }

    /// Dispatch one event and take the gesture it completed (or the exit hold that ran out).
    fn on_event(
        &mut self,
        ev: Option<(Instant, Event)>,
        mut ev_at: Instant,
    ) -> ControlFlow<End, Seen> {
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
                gesture = self.rec.event(raw, ms(self.t0, t));
            }
            Some((t, Event::Gesture(g))) => {
                ev_at = t;
                gesture = Some(g);
            }
            // Staleness is judged with the press's own instant (a held press keeps it).
            Some((t, Event::Power)) => {
                power = fresh_power(&self.s, t);
                if power {
                    let req = self.s.on_power(now);
                    self.apply(req);
                }
            }
            // Returns here, before the tick and the suspend point, so it also pre-empts a re-suspend.
            Some((_, Event::UsbLink(online))) => {
                // Logged before the hand-back return, so a recurrence of the button question leaves evidence.
                logf!("usb: udc {}", if online { "online" } else { "offline" });
                match usb::edge_action(self.s.cfg.usb, online) {
                    usb::EdgeAction::HandBack => return ControlFlow::Break(End::UsbPlug),
                    usb::EdgeAction::Ignore => {}
                    usb::EdgeAction::SetLink(l) => {
                        usb::set_link(l);
                        usb_line(&format!("usb link: {l:?}"));
                        if matches!(self.s.view, View::Dashboard) && !self.s.light.away() {
                            let req = Req {
                                draws: vec![Draw::Whole {
                                    wave: Wave::Nav,
                                    turned: false,
                                    prefetch_index: false,
                                }],
                                ..Req::default()
                            };
                            self.apply(req);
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
                let req = self
                    .s
                    .on_power_source(present, now, self.t0.elapsed().as_secs_f64());
                self.apply(req);
            }
            Some((_, Event::Fx(d))) => self.s.on_fx(d),
            Some((_, Event::Shelf(r))) => {
                let req = self.s.on_shelf(r);
                self.apply(req);
            }
            Some((_, Event::Net(d))) => {
                let req = self.s.on_net(d);
                self.apply(req);
            }
        }
        // Every iteration without a gesture polls, whatever its event, so the exit hold fires
        // under non-touch traffic.
        let gesture = gesture.or_else(|| self.rec.poll(ms(self.t0, hold_clock)));
        // Fed before the away arm, so a down made while away is kept for its release.
        let g_down = self.clock.feed(gesture.as_ref(), ev_at, self.rec.is_down());
        ControlFlow::Continue(Seen {
            ev_at,
            now,
            gesture,
            g_down,
            power,
        })
    }

    /// Act on the turn's gesture. An exit is returned before its request is applied.
    fn on_gesture(&mut self, seen: &Seen) -> ControlFlow<End> {
        let &Seen { ev_at, now, .. } = seen;
        match seen.gesture {
            // The top-left exit zone stays live while away: it is the safety hatch.
            Some(Gesture::Exit) => {
                logf!("exit gesture");
                return ControlFlow::Break(End::Leave);
            }
            Some(g) if self.s.light.away() => logf!("away: ignoring {g:?}"),
            Some(Gesture::Down(x, y)) => {
                let req = self.s.on_down(x, y, ev_at);
                self.apply(req);
            }
            Some(g @ (Gesture::Tap(..) | Gesture::Swipe(_))) => {
                let s = &mut self.s;
                let t_down = seen.g_down.unwrap_or(ev_at);
                // A swipe maps to a page turn and never activates the target under its start;
                // like a tap it abandons a pending uncached open.
                let (x, y) = match g {
                    Gesture::Tap(x, y) => (x, y),
                    _ => (0, 0),
                };
                let target = resolve(&s.view, s.frame.as_ref(), s.controls_shown(), g);
                let orientation = s.orientation;
                // Touches and presses the drain consumes still count as input (idle reset).
                let mut drained_input: Option<Instant> = None;
                // Taps the drain merged into this one (beyond the first).
                let mut coalesced = 0usize;
                // The last search key the drain folded in (its release instant).
                let mut last_key: Option<Instant> = None;
                let handler_start = Instant::now();
                let in_tab = match g {
                    Gesture::Tap(..) => Session::tab_cell_hit(s.frame.as_ref(), x, y),
                    _ => None,
                };
                let req = s.on_tap_at(target.as_ref(), in_tab, t_down, now, |s, first| {
                    let d = coalesce::drain(
                        first,
                        || self.rx.try_recv().ok(),
                        |(at, item)| {
                            if matches!(item, Event::Touch(_) | Event::Power) {
                                drained_input = Some(at);
                            }
                            let Event::Touch(ev) = item else {
                                self.held = Some((at, item));
                                return coalesce::Step::Barrier(());
                            };
                            let g = self.rec.event(ev, ms(self.t0, at));
                            let step = drain_step(
                                &s.view,
                                s.frame.as_ref(),
                                s.controls_shown(),
                                s.gate.turn_quiet(),
                                g,
                                at,
                                |g| self.held = Some((at, Event::Gesture(g))),
                            );
                            let barrier = matches!(step, coalesce::Step::Barrier(()));
                            self.clock
                                .drained(g.as_ref(), at, self.rec.is_down(), barrier);
                            if matches!(step, coalesce::Step::Key(_)) {
                                last_key = Some(at);
                            }
                            step
                        },
                    );
                    coalesced = d.turns - 1;
                    d
                });
                if let Some(at) = drained_input {
                    self.note_input(at);
                }
                if self.s.orientation != orientation {
                    self.rec.set_orientation(self.s.orientation);
                }
                match std::mem::take(&mut self.s.after) {
                    After::None => {}
                    After::Exit => return ControlFlow::Break(End::Leave),
                    After::UsbRelaunch => return ControlFlow::Break(End::UsbButton),
                    After::OpenBook(path) => return ControlFlow::Break(End::Book(path)),
                }
                let shown = self.apply(req);
                if last_key.is_some() {
                    // The triggering key's touch-down highlight: a drained down may leave the
                    // recogniser down, so the clear in `turn` would skip it; clear it here.
                    if let Some(r) = self.s.highlighted.take() {
                        if let Some(f) = &self.s.frame {
                            let (w, m) = self.s.policy.highlight_clear();
                            self.disp.update(&f.surface, r, w, m);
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
                    ms(self.t0, ev_at),
                    ms_since(ev_at, Some(handler_start)),
                    shown.timing.fence.as_millis(),
                    ms(self.t0, last_key.unwrap_or(ev_at)),
                );
            }
            None => {}
        }
        ControlFlow::Continue(())
    }

    /// The tick, then the retry of an incomplete away draw.
    fn tick(&mut self, now: u64) {
        let req = self.s.on_tick(now, self.t0.elapsed().as_secs_f64());
        self.apply(req);
        // An incomplete away draw is retried once per iteration (while still away).
        if let Some(d) = self.s.away_pending.take() {
            if self.s.light.away() {
                let req = Req {
                    draws: vec![d],
                    ..Req::default()
                };
                self.apply(req);
            }
        }
    }

    /// The suspend point (after the tick, so a due away-mode tick has been applied). A new `Event`
    /// variant (e.g. a USB plug) arriving after a resume pre-empts the re-suspend: the receive
    /// then does not time out.
    /// `quiet`: the receive timed out and the turn did nothing.
    fn suspend_point(&mut self, quiet: bool) {
        self.sleeper.set_enabled(self.s.suspend_enabled());
        // Away entry (and so its grace) counts from a completed away draw.
        if self.s.away_pending.is_none()
            && self.sleeper.track(
                self.s.light.away(),
                Instant::now(),
                now_secs(),
                self.s.battery,
            )
        {
            self.s.request_battery();
        }
        let quiet = quiet && self.held.is_none() && !self.rec.is_down();
        if !self.s.light.away() {
            self.drained_at = None;
        } else if quiet
            && self.s.away_pending.is_none()
            && !self.disp.settled()
            && self.drained_at != Some(self.disp.last_marker())
        {
            // Delay suspend until the display settles, not refuse it forever.
            self.drained_at = Some(self.disp.last_marker());
            let n = self.disp.drain(display::WAIT);
            if n > 0 {
                logf!("display: away drain expired, {n} unresolved");
            }
        }
        let idle = Idle {
            quiet,
            net: self.net.idle(),
            light: self.s.fx.light_idle(),
            display: self.s.away_pending.is_none() && self.disp.settled(),
        };
        if self
            .sleeper
            .step(self.s.ops.as_mut(), idle, Instant::now(), &now_secs, &beat)
        {
            self.last_beat = Instant::now();
        }
    }
}
