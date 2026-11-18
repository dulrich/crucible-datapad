//! `datapad relaunch-wait`: spawned detached by `run()` after the USB button's restore. It waits for
//! the host to take the drive (`driveModeState` 1), then for the eject to bring the storage back
//! (`driveModeState` 0 and `userstoreIsAvailable` 1), settles, re-checks, and replaces itself with the
//! launcher. It only polls volumd after the restore CONTed it, logs only to [`USB_LOG`] and never
//! writes under `/mnt/us`.
//!
//! [`USB_LOG`]: crate::lifecycle::USB_LOG

use std::time::Duration;

use crate::lifecycle::USB_LOG;
use crate::log::line_to;
use crate::sysops::SystemOps;
pub use crate::waiter::Vol as Obs;
use crate::waiter::{self, Step};

pub const VOLUMD: &str = "com.lab126.volumd";
pub const PIDFILE: &str = "/tmp/datapad-relaunch.pid";
pub const LAUNCHER: &str = "/mnt/us/documents/datapad.sh";
pub const POLL: Duration = Duration::from_secs(2);
/// Phase 1 cap: no export within this → the host never took the drive; exit without relaunch.
pub const EXPORT_WAIT_MS: u64 = 300_000;
pub const SETTLE_MS: u64 = 5_000;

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

/// The waiting loop: true means launch, false means exit without relaunching.
pub fn wait(
    ops: &mut dyn SystemOps,
    now_ms: &mut dyn FnMut() -> u64,
    sleep: &mut dyn FnMut(Duration),
    log: &dyn Fn(&str),
) -> bool {
    log("relaunch: waiting for the host to take the drive");
    waiter::poll_loop(Phase::WaitExport, POLL, now_ms, sleep, |phase, elapsed| {
        let obs = waiter::volumd(ops, log);
        match decide(phase, obs, elapsed()) {
            Next::Exit => {
                log(&format!(
                    "relaunch: no export within {} s; not relaunching",
                    EXPORT_WAIT_MS / 1000
                ));
                Step::Done(false)
            }
            Next::Launch => {
                log("relaunch: storage back and settled; launching");
                Step::Done(true)
            }
            Next::Poll(p, true) => {
                log(&format!("relaunch: {phase:?} -> {p:?}"));
                Step::Enter(p)
            }
            Next::Poll(_, false) => Step::Stay,
        }
    })
}

pub fn run() -> i32 {
    waiter::run(
        PIDFILE,
        "relaunch-wait",
        "relaunch",
        &|m| line_to(USB_LOG, m),
        &|m| line_to(USB_LOG, &format!("relaunch: {m}")),
        wait,
    )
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
