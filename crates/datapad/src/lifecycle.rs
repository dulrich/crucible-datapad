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
use crate::watchdog::{clean_marker_path, signal_pid, SIGTERM};

pub const HEARTBEAT: &str = "/tmp/datapad.heartbeat";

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
    crate::log::init("datapad");
    logf!("datapad {} starting", env!("FLEET_BUILD_ID"));
    let (cfg, err) = Config::load(config::DEFAULT_PATH);
    if let Some(e) = err {
        logf!("config: {e}; running on defaults");
    }
    apply_tz(cfg.tz.as_deref());
    let _ = std::fs::remove_file(clean_marker_path(HEARTBEAT));
    beat();
    let (state, err) = State::load(Path::new(config::STATE_PATH));
    if let Some(e) = err {
        logf!("state: {e}; using defaults");
    }
    logf!(
        "state: orientation {:?}, light {}",
        state.orientation,
        state.light
    );
    let (wf, errs) = cfg.waveforms.resolve();
    for e in errs {
        logf!("config: {e}");
    }
    logf!(
        "waveforms: {wf:?} (nav_mode {:?}, nav_full_every {})",
        wf.nav_mode,
        wf.nav_full_every
    );
    let (glyphs, gerr) = cfg.unsupported_glyphs_policy();
    if let Some(e) = gerr {
        logf!("config: {e}");
    }
    logf!("unsupported_glyphs: {glyphs:?}");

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
    let light_ok = match sysops::takeover(&mut RealOps) {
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
            clock: wf.clock,
        },
        wf,
        state,
        light_ok,
    );
    finish();
    logf!("datapad exiting ({code})");
    code
}
