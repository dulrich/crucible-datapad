//! Process lifecycle of `datapad run`: signals, heartbeat, watchdog, time zone, takeover
//! sequencing and the single restore path ([`finish`]).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

use feeds::cache::now_secs;
use screen::{Framebuffer, Orientation, Oriented, Screen};

use crate::clock;
use crate::config::{self, Config, State};
use crate::display::Display;
use crate::event_loop::session;
use crate::logf;
use crate::sysops::{self, RealOps};
use crate::usb;
use crate::watchdog::{clean_marker_path, signal_pid, SIGTERM};

pub const HEARTBEAT: &str = "/tmp/datapad.heartbeat";
/// The USB hand-back marker (in `/tmp`, so both processes see it): once it exists neither the primary
/// nor the watchdog writes, creates, renames or deletes anything under `/mnt/us`. Only the next
/// session's start removes it.
pub const USB_MARKER: &str = "/tmp/datapad.usb-handback";
/// Live hand-back log (`/tmp`: the logs under `/mnt/us` are silent from the hand-back on).
pub const USB_LOG: &str = "/tmp/datapad-usb.log";

#[cfg(test)]
thread_local! {
    static MARKER_OVERRIDE: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test hook: point this thread's marker at a temp path (never the real `/tmp` marker).
#[cfg(test)]
pub fn test_marker(p: &Path) {
    MARKER_OVERRIDE.with(|m| *m.borrow_mut() = Some(p.to_path_buf()));
}

fn marker_path() -> std::path::PathBuf {
    #[cfg(test)]
    if let Some(p) = MARKER_OVERRIDE.with(|m| m.borrow().clone()) {
        return p;
    }
    std::path::PathBuf::from(USB_MARKER)
}

/// True once storage was handed back to USB. The shared predicate checked at every `/mnt/us` writer
/// in both processes (a file check: the watchdog is a separate process).
pub fn handed_back() -> bool {
    marker_path().exists()
}

/// [`handed_back`] inverted, as a plain `fn` for `feeds::cache::Cache::with_write_guard`.
pub fn writes_allowed() -> bool {
    !handed_back()
}

/// Create the hand-back marker (before anything else on the USB exit). Waits up to 2 s for the book
/// store gate so a store step in flight finishes first (`books` module doc); on expiry the marker
/// is written anyway and the store's next per-step check abandons.
pub fn mark_handback() -> std::io::Result<()> {
    let _gate = crate::books::gate_wait(std::time::Duration::from_secs(2));
    std::fs::write(marker_path(), b"usb\n")
}

/// Remove a marker left by an earlier session: the only deletion of it. Runs first in `run()`.
pub fn clear_stale_marker() {
    let _ = std::fs::remove_file(marker_path());
}

/// One line to [`USB_LOG`] (append, best effort).
pub fn usb_log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(USB_LOG)
    {
        let _ = writeln!(f, "{} [{}] {msg}", clock::stamp(), std::process::id());
    }
}

/// Process-wide restore state: the panic hook, signal path and normal exit share one flag.
static RESTORED: AtomicBool = AtomicBool::new(false);
pub static STOP: AtomicBool = AtomicBool::new(false);
static WATCHDOG_PID: AtomicI32 = AtomicI32::new(0);
static HEARTBEAT_N: Mutex<u64> = Mutex::new(0);
static TOOK_OVER: OnceLock<()> = OnceLock::new();

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
    fn setsid() -> i32;
}

extern "C" fn on_signal(_sig: i32) {
    // Async-signal-safe: only an atomic store; the main loop restores within a second.
    STOP.store(true, Ordering::SeqCst);
}

fn install_signals() {
    for sig in [1, 2, 15] {
        // SAFETY: `on_signal` is an `extern "C" fn(i32)` that only touches an atomic.
        unsafe {
            signal(sig, on_signal as extern "C" fn(i32) as usize);
        }
    }
}

/// Restore (once), then write the clean marker and stop the watchdog. Safe from the panic hook.
pub fn finish() {
    // Storage-silent restore: in button mode with a host online the restore CONTs a frozen volumd that
    // exports the drive at once, so the marker goes first (button, exit gesture, signal, panic alike).
    if usb::marker_before_restore(usb::mode(), usb::link()) {
        if let Err(e) = mark_handback() {
            usb_log(&format!("finish: marker FAILED: {e}"));
        }
    }
    if TOOK_OVER.get().is_some() {
        sysops::restore(&mut RealOps, &RESTORED);
    }
    let _ = std::fs::write(clean_marker_path(HEARTBEAT), b"clean\n");
    let wd = WATCHDOG_PID.swap(0, Ordering::SeqCst);
    if wd > 0 {
        signal_pid(wd, SIGTERM);
    }
}

pub fn beat() {
    if let Ok(mut n) = HEARTBEAT_N.try_lock() {
        *n += 1;
        let _ = std::fs::write(HEARTBEAT, format!("{}\n", *n));
    }
}

fn spawn_watchdog() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args([
        "watchdog",
        "--pid",
        &std::process::id().to_string(),
        "--heartbeat",
        HEARTBEAT,
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    // SAFETY: the closure runs in the forked child before exec and only calls setsid(2), which is
    // async-signal-safe; its failure is ignored (the child still runs, just in our session).
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| format!("spawn watchdog: {e}"))?;
    WATCHDOG_PID.store(child.id() as i32, Ordering::SeqCst);
    logf!("watchdog pid {}", child.id());
    // Reap it in the background so a finished watchdog never lingers as a zombie.
    std::thread::spawn(move || {
        let mut c = child;
        let _ = c.wait();
    });
    Ok(())
}

/// The USB button's waiter, spawned after the restore.
fn spawn_relaunch_waiter() -> Result<(), String> {
    let pid = spawn_detached(&["relaunch-wait"]).map_err(|e| format!("relaunch: {e}"))?;
    usb_log(&format!("relaunch: waiter pid {pid}"));
    Ok(())
}

/// A waiter (`/tmp/datapad <args>`), spawned after the restore: detached (own session, cwd `/`,
/// null stdio); `run()` exits right after, so no reaper. Returns the child's pid.
fn spawn_detached(args: &[&str]) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: as in `spawn_watchdog`: only the async-signal-safe setsid(2) runs in the child.
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
    #[allow(
        clippy::zombie_processes,
        reason = "run() exits right after; init reaps it"
    )]
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", args.join(" ")))?;
    Ok(child.id())
}

/// The session has returned (its net worker joined): restore via `finish`, then, for a Bookshelf
/// open request, spawn `book-wait` (it starts the reader once Home settles; a failed spawn starts
/// it directly). The open is attempted even if the restore
/// logged failures: the stock UI is what the user needs.
pub fn close_out(
    book: Option<String>,
    finish: &mut dyn FnMut(),
    ops: &mut dyn sysops::SystemOps,
    spawn: &mut dyn FnMut(&str) -> Result<(), String>,
    log: &dyn Fn(&str),
) {
    if book.is_some() {
        log("book: session ended, net joined; restoring");
    }
    finish();
    if let Some(p) = book {
        log(&format!("book: restored; opening {p}"));
        crate::bookshelf::open_after_restore(ops, &p, spawn, log);
    }
}

/// Logs what the device offers for local time, then applies the configured `TZ` override. Runs before
/// any thread or child is spawned (the watchdog inherits the environment).
fn apply_tz(tz: Option<&str>) {
    let env_tz = std::env::var("TZ").unwrap_or_else(|_| "<unset>".into());
    let etc = std::fs::read_link("/etc/localtime")
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| {
            std::fs::metadata("/etc/localtime")
                .map_or_else(|_| "<absent>".into(), |m| format!("<file {} B>", m.len()))
        });
    logf!("tz: env TZ={env_tz}, /etc/localtime -> {etc}");
    if let Some(tz) = tz.map(str::trim).filter(|t| !t.is_empty()) {
        clock::set_tz(tz);
        logf!("tz: config tz={tz} applied");
    }
    let now = now_secs();
    let l = clock::local(now);
    let utc_min = (now / 60) % (24 * 60);
    logf!(
        "tz: local {:02}:{:02}, utc {:02}:{:02}",
        l.hour,
        l.minute,
        utc_min / 60,
        utc_min % 60
    );
}

pub fn run() -> i32 {
    // First thing: a stale marker would silence this session's own log and storage.
    clear_stale_marker();
    crate::log::init("datapad");
    logf!("datapad {} starting", env!("FLEET_BUILD_ID"));
    let (mut cfg, err) = Config::load(config::DEFAULT_PATH);
    if let Some(e) = err {
        logf!("config: {e}; running on defaults");
    }
    // State loads before the USB mode is set: the Settings override wins for the whole launch,
    // and takeover, `finish()`, the session and the event loop all read this one value.
    let (state, state_err) = State::load(Path::new(config::STATE_PATH));
    let (usb_mode, usb_src, usb_warn) = config::resolve_usb(cfg.usb, state.usb_mode.as_deref());
    if let Some(w) = usb_warn {
        logf!("{w}");
    }
    cfg.usb = usb_mode;
    usb::set_mode(cfg.usb);
    usb::set_link(usb::start_link(usb::charger_present()));
    logf!(
        "usb: mode {:?} (from {usb_src:?}), link {:?}",
        usb::mode(),
        usb::link()
    );
    apply_tz(cfg.tz.as_deref());
    let _ = std::fs::remove_file(clean_marker_path(HEARTBEAT));
    beat();
    if let Some(e) = state_err {
        logf!("state: {e}; using defaults");
    }
    logf!(
        "state: orientation {:?}, light {}",
        state.orientation,
        state.light
    );
    for e in &cfg.warnings {
        logf!("config: {e}");
    }
    let wf = cfg.waveforms;
    logf!(
        "waveforms: {wf:?} (nav_mode {:?}, nav_full_every {})",
        wf.nav_mode,
        wf.nav_full_every
    );
    logf!("unsupported_glyphs: {:?}", cfg.unsupported_glyphs);

    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        logf!("PANIC: {info}");
        finish();
        prev(info);
    }));
    install_signals();

    if let Err(e) = spawn_watchdog() {
        logf!("{e}; refusing to take over without a watchdog");
        finish();
        return 1;
    }
    let _ = TOOK_OVER.set(());
    let light_ok = match sysops::takeover(&mut RealOps, usb::mode()) {
        Ok(l) => l,
        Err(e) => {
            logf!("takeover failed: {e}; restoring");
            finish();
            return 1;
        }
    };
    let fb = match Framebuffer::open(sysops::FB) {
        Ok(f) => f,
        Err(e) => {
            logf!("framebuffer: {e}; restoring");
            finish();
            return 1;
        }
    };
    // B6: the ui is laid out for a fixed portrait panel; refuse a framebuffer of any other size.
    let g = fb.geometry();
    let want = ui::size(Orientation::Portrait);
    if (g.width, g.height) != want {
        logf!(
            "framebuffer: {}x{} but ui expects {}x{}; restoring",
            g.width,
            g.height,
            want.0,
            want.1
        );
        finish();
        return 1;
    }
    let code = session(
        cfg,
        Display {
            fb: Oriented::new(fb, state.orientation),
            marker: 0,
        },
        state,
        light_ok,
    );
    let book = crate::bookshelf::take_open();
    if let Some(p) = &book {
        logf!(
            "bookshelf: opening {p} after the restore (log {})",
            crate::bookshelf::BOOK_LOG
        );
    }
    close_out(
        book,
        &mut finish,
        &mut RealOps,
        &mut |enc| {
            let pid = spawn_detached(&["book-wait", enc])?;
            crate::bookshelf::book_log(&format!("book: waiter pid {pid}"));
            Ok(())
        },
        &crate::bookshelf::book_log,
    );
    logf!("datapad exiting ({code})");
    if usb::relaunch_requested() {
        if let Err(e) = spawn_relaunch_waiter() {
            usb_log(&e);
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_open_op_order() {
        use crate::sysops::tests::Fake;
        use std::cell::RefCell;
        // The event loop has returned (net dropped = joined) before close_out runs.
        let ops_log = RefCell::new(vec!["session returned, net joined".to_string()]);
        let mut fake = Fake::default();
        close_out(
            Some("/mnt/us/documents/A b.kfx".into()),
            &mut || ops_log.borrow_mut().push("restore".into()),
            &mut fake,
            &mut |enc| {
                ops_log.borrow_mut().push(format!("spawn book-wait {enc}"));
                Ok(())
            },
            &|_| {},
        );
        // The spawned waiter issues the appmgrd start (after Home settles), not close_out.
        assert!(fake.calls.is_empty(), "{:?}", fake.calls);
        assert_eq!(
            *ops_log.borrow(),
            [
                "session returned, net joined",
                "restore",
                "spawn book-wait /mnt/us/documents/A%20b.kfx"
            ]
        );
        // Interleaving: a single recorder over all three steps.
        let seq = RefCell::new(Vec::<String>::new());
        struct Rec<'a>(&'a RefCell<Vec<String>>, Fake);
        impl crate::sysops::SystemOps for Rec<'_> {
            fn lipc_set(&mut self, p: &str, k: &str, v: &str) -> Result<(), String> {
                self.0.borrow_mut().push(format!("{p} {k}"));
                self.1.lipc_set(p, k, v)
            }
            fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
                self.1.lipc_get(p, k)
            }
            fn killall(&mut self, s: &str, n: &str) -> Result<(), String> {
                self.1.killall(s, n)
            }
            fn fb_save(&mut self) -> Result<(), String> {
                self.1.fb_save()
            }
            fn fb_restore(&mut self) -> Result<(), String> {
                self.1.fb_restore()
            }
            fn fbink_full(&mut self) -> Result<(), String> {
                self.1.fbink_full()
            }
            fn grab(&mut self, on: bool) -> Result<(), String> {
                self.1.grab(on)
            }
            fn light_snapshot_write(&mut self, l: u8) -> Result<(), String> {
                self.1.light_snapshot_write(l)
            }
            fn light_snapshot_read(&mut self) -> Option<u8> {
                self.1.light_snapshot_read()
            }
            fn light_snapshot_remove(&mut self) -> Result<(), String> {
                self.1.light_snapshot_remove()
            }
            fn backlight_off(&mut self) -> Result<(), String> {
                self.1.backlight_off()
            }
            fn suspend(&mut self) -> Result<(), String> {
                self.1.suspend()
            }
            fn wifi_driver_loaded(&mut self) -> bool {
                self.1.wifi_driver_loaded()
            }
        }
        let mut rec = Rec(&seq, Fake::default());
        close_out(
            Some("/x".into()),
            &mut || seq.borrow_mut().push("restore".into()),
            &mut rec,
            &mut |_| {
                seq.borrow_mut().push("spawn".into());
                Err("spawn failed".into())
            },
            &|_| {},
        );
        assert_eq!(
            *seq.borrow(),
            ["restore", "spawn", "com.lab126.appmgrd start"]
        );
        // No request: only the restore.
        let mut f = Fake::default();
        let n = std::cell::Cell::new(0);
        close_out(
            None,
            &mut || n.set(n.get() + 1),
            &mut f,
            &mut |_| Ok(()),
            &|_| {},
        );
        assert_eq!((n.get(), f.calls.len()), (1, 0));
    }

    #[test]
    fn marker_predicate_follows_the_file() {
        let d = std::env::temp_dir().join(format!("datapad-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        test_marker(&d.join("m"));
        assert!(!handed_back() && writes_allowed());
        mark_handback().unwrap();
        assert!(handed_back() && !writes_allowed());
        clear_stale_marker();
        assert!(!handed_back());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn button_path_marks_and_requests_relaunch_watchdog_marks_on_charger() {
        use crate::config::UsbMode;
        let d = std::env::temp_dir().join(format!("datapad-usbbtn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        test_marker(&d.join("m"));
        // The event loop's button branch: gated, then relaunch flag + the hand-back marker.
        assert!(usb::button_acts(UsbMode::Button, usb::Link::Button));
        usb::request_relaunch();
        mark_handback().unwrap();
        assert!(usb::relaunch_requested() && handed_back());
        // The watchdog marks when the charger file reads 1, not otherwise.
        let c = d.join("present");
        std::fs::write(&c, "1\n").unwrap();
        assert!(usb::charger_present_at(&c));
        std::fs::write(&c, "0\n").unwrap();
        assert!(!usb::charger_present_at(&c));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn marker_silences_outbox_state_cache_and_image_writes() {
        let d = std::env::temp_dir().join(format!("datapad-silence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        test_marker(&d.join("m"));
        mark_handback().unwrap();

        let (mut o, _) = crate::net::Outbox::load(&d.join("outbox.json"));
        o.toggle("a");
        assert!(o.save().is_ok());
        assert!(!d.join("outbox.json").exists(), "outbox not saved");

        let st = State {
            orientation: Orientation::Portrait,
            light: 1,
            away_next: 0,
            away_mode: None,
            ..State::default()
        };
        assert!(st.save(&d.join("state.json")).is_ok());
        assert!(!d.join("state.json").exists(), "state not saved");

        let cache = feeds::cache::Cache::new(d.join("cache")).with_write_guard(writes_allowed);
        assert!(cache.write("k", "{}").is_err());
        assert!(!d.join("cache").exists(), "cache dir not created");

        assert!(crate::store::write_image_file(&d.join("img/x/0.pgm"), b"x").is_err());
        assert!(!d.join("img").exists(), "image dir not created");

        // The watchdog is another process: it sees the same file (here: the same path check).
        assert!(handed_back());
        clear_stale_marker();
        assert!(
            o.save().is_ok() && d.join("outbox.json").exists(),
            "writes resume"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
