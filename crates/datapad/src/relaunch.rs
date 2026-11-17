//! `datapad relaunch-wait`: spawned detached by `run()` after the USB button's restore. It waits for
//! the host to take the drive (`driveModeState` 1), then for the eject to bring the storage back
//! (`driveModeState` 0 and `userstoreIsAvailable` 1), settles, re-checks, and replaces itself with the
//! launcher. It only polls volumd after the restore CONTed it, logs only to [`USB_LOG`] and never
//! writes under `/mnt/us`.
//!
//! [`USB_LOG`]: crate::lifecycle::USB_LOG

use std::time::Duration;

use crate::lifecycle::usb_log;
use crate::sysops::{RealOps, SystemOps};

pub const VOLUMD: &str = "com.lab126.volumd";
pub const PIDFILE: &str = "/tmp/datapad-relaunch.pid";
pub const LAUNCHER: &str = "/mnt/us/documents/datapad.sh";
pub const POLL: Duration = Duration::from_secs(2);
/// Phase 1 cap: no export within this → the host never took the drive; exit without relaunch.
pub const EXPORT_WAIT_MS: u64 = 300_000;
pub const SETTLE_MS: u64 = 5_000;

/// One poll of volumd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obs {
    /// `driveModeState` 1.
    Exported,
    /// `driveModeState` 0 and `userstoreIsAvailable` 1.
    Back,
    /// A transient (2, 3), 0 without the userstore, a lipc error or an unparsable value.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    WaitExport,
    WaitBack,
    Settle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Stay in (or move to) this phase; the bool says the phase changed (restart its clock).
    Poll(Phase, bool),
    /// No export within the cap.
    Exit,
    Launch,
}

/// The pure step: `elapsed_ms` is the time spent in `phase` so far.
pub fn decide(phase: Phase, obs: Obs, elapsed_ms: u64) -> Next {
    match phase {
        Phase::WaitExport if obs == Obs::Exported => Next::Poll(Phase::WaitBack, true),
        Phase::WaitExport if elapsed_ms >= EXPORT_WAIT_MS => Next::Exit,
        Phase::WaitExport => Next::Poll(Phase::WaitExport, false),
        Phase::WaitBack if obs == Obs::Back => Next::Poll(Phase::Settle, true),
        Phase::WaitBack => Next::Poll(Phase::WaitBack, false),
        // The settle's last observation is the re-check immediately before the exec.
        Phase::Settle if obs != Obs::Back => Next::Poll(Phase::WaitBack, true),
        Phase::Settle if elapsed_ms >= SETTLE_MS => Next::Launch,
        Phase::Settle => Next::Poll(Phase::Settle, false),
    }
}

/// Read volumd once; unknowns are logged and never count as back.
pub fn observe(ops: &mut dyn SystemOps, log: &dyn Fn(&str)) -> Obs {
    let dms = match ops.lipc_get(VOLUMD, "driveModeState") {
        Ok(s) => s,
        Err(e) => {
            log(&format!("relaunch: driveModeState: {e}"));
            return Obs::Other;
        }
    };
    match dms.trim().parse::<u8>() {
        Ok(1) => Obs::Exported,
        Ok(0) => match ops.lipc_get(VOLUMD, "userstoreIsAvailable") {
            Ok(u) if u.trim() == "1" => Obs::Back,
            Ok(_) => Obs::Other,
            Err(e) => {
                log(&format!("relaunch: userstoreIsAvailable: {e}"));
                Obs::Other
            }
        },
        Ok(_) => Obs::Other,
        Err(_) => {
            log(&format!("relaunch: driveModeState unparsable {dms:?}"));
            Obs::Other
        }
    }
}

/// The waiting loop: true means launch, false means exit without relaunching.
pub fn wait(
    ops: &mut dyn SystemOps,
    now_ms: &mut dyn FnMut() -> u64,
    sleep: &mut dyn FnMut(Duration),
    log: &dyn Fn(&str),
) -> bool {
    let mut phase = Phase::WaitExport;
    let mut since = now_ms();
    log("relaunch: waiting for the host to take the drive");
    loop {
        let obs = observe(ops, log);
        match decide(phase, obs, now_ms().saturating_sub(since)) {
            Next::Exit => {
                log(&format!(
                    "relaunch: no export within {} s; not relaunching",
                    EXPORT_WAIT_MS / 1000
                ));
                return false;
            }
            Next::Launch => {
                log("relaunch: storage back and settled; launching");
                return true;
            }
            Next::Poll(p, changed) => {
                if changed {
                    log(&format!("relaunch: {phase:?} -> {p:?}"));
                    phase = p;
                    since = now_ms();
                }
            }
        }
        sleep(POLL);
    }
}

/// Another live waiter holds the pidfile.
/// `pidfile` names a live process whose cmdline contains `tag`; a stale pidfile reads as none (the
/// caller overwrites it).
pub fn other_waiter_alive(pidfile: &str, tag: &str) -> bool {
    let Some(pid) = std::fs::read_to_string(pidfile)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return false;
    };
    pid != std::process::id()
        && std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|c| String::from_utf8_lossy(&c).contains(tag))
}

/// Replace this process with the launcher (`exec sh` [`LAUNCHER`]); returns only on failure.
pub fn exec_launcher(log: &dyn Fn(&str)) -> i32 {
    use std::os::unix::process::CommandExt;
    // Replaces this image, so /tmp/datapad is released before the launcher copies over it.
    let e = std::process::Command::new("sh").arg(LAUNCHER).exec();
    log(&format!("exec sh {LAUNCHER}: {e}"));
    1
}

pub fn run() -> i32 {
    if other_waiter_alive(PIDFILE, "relaunch-wait") {
        usb_log("relaunch: another waiter is live; exiting");
        return 0;
    }
    if let Err(e) = std::fs::write(PIDFILE, format!("{}\n", std::process::id())) {
        usb_log(&format!("relaunch: pidfile: {e}"));
    }
    let t0 = std::time::Instant::now();
    let go = wait(
        &mut RealOps,
        &mut || t0.elapsed().as_millis() as u64,
        &mut std::thread::sleep,
        &usb_log,
    );
    // exec keeps the pid: a pidfile left behind would name the launcher's shell.
    let _ = std::fs::remove_file(PIDFILE);
    if !go {
        return 0;
    }
    exec_launcher(&|m| usb_log(&format!("relaunch: {m}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::VecDeque;

    /// Scripted volumd: each poll pops one `driveModeState` (Err = lipc failure);
    /// `userstoreIsAvailable` is always `1`. An exhausted script repeats the last entry.
    struct Vol {
        dms: VecDeque<Result<&'static str, ()>>,
        last: Result<&'static str, ()>,
    }

    impl SystemOps for Vol {
        fn lipc_set(&mut self, _: &str, _: &str, _: &str) -> Result<(), String> {
            Err("no set".into())
        }
        fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
            assert_eq!(p, VOLUMD);
            if k == "userstoreIsAvailable" {
                return Ok("1".into());
            }
            if let Some(v) = self.dms.pop_front() {
                self.last = v;
            }
            self.last
                .map(String::from)
                .map_err(|()| "lipc failed".into())
        }
        fn killall(&mut self, _: &str, _: &str) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_save(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_restore(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fbink_full(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn grab(&mut self, _: bool) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_write(&mut self, _: u8) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_read(&mut self) -> Option<u8> {
            None
        }
        fn light_snapshot_remove(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn backlight_off(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn suspend(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn wifi_driver_loaded(&mut self) -> bool {
            true
        }
    }

    /// Runs the loop on a fake clock (each sleep advances it); `None` = still waiting at `cap` polls.
    fn sim(script: &[Result<&'static str, ()>], cap: usize) -> Option<(bool, usize)> {
        let mut v = Vol {
            dms: script.iter().copied().collect(),
            last: Ok("0"),
        };
        let t = Cell::new(0u64);
        let polls = Cell::new(0usize);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait(
                &mut v,
                &mut || t.get(),
                &mut |d| {
                    polls.set(polls.get() + 1);
                    assert!(polls.get() < cap, "cap");
                    t.set(t.get() + d.as_millis() as u64);
                },
                &|_| {},
            )
        }));
        r.ok().map(|go| (go, polls.get()))
    }

    #[test]
    fn no_export_exits_without_launch() {
        // "0" with the userstore available is back, but never exported first.
        assert_eq!(sim(&[Ok("0")], 1000), Some((false, 150)));
    }

    #[test]
    fn export_then_back_launches_after_settle() {
        let (go, polls) = sim(
            &[Ok("0"), Ok("2"), Ok("1"), Ok("1"), Ok("3"), Ok("0")],
            1000,
        )
        .unwrap();
        assert!(go);
        assert!(polls >= 5 + 3, "settled before launch ({polls})");
    }

    #[test]
    fn exported_never_back_keeps_waiting() {
        assert_eq!(sim(&[Ok("1")], 500), None);
    }

    #[test]
    fn transients_and_errors_never_count_as_back() {
        let s = [Ok("1"), Ok("2"), Ok("3"), Err(()), Ok("x")];
        assert_eq!(sim(&s, 500), None);
        assert_eq!(
            decide(Phase::WaitBack, Obs::Other, 1 << 40),
            Next::Poll(Phase::WaitBack, false)
        );
    }

    #[test]
    fn re_export_during_settle_returns_to_wait_back() {
        assert_eq!(
            decide(Phase::Settle, Obs::Exported, 1000),
            Next::Poll(Phase::WaitBack, true)
        );
        assert_eq!(decide(Phase::Settle, Obs::Back, SETTLE_MS), Next::Launch);
        // Back, re-exported mid-settle, never back again: still waiting.
        assert_eq!(sim(&[Ok("1"), Ok("0"), Ok("1")], 500), None);
        // ... and back again: launches.
        assert!(sim(&[Ok("1"), Ok("0"), Ok("1"), Ok("0")], 500).unwrap().0);
    }
}
