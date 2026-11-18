//! The detached waiters' shared runner (`relaunch-wait`, `book-wait`): the pidfile, the clock, the
//! poll loop, the pidfile cleanup and the exec of the launcher, plus the volumd observation both
//! read. Each waiter keeps its own `observe` and its own pure `decide` table; this module never
//! writes under `/mnt/us` (pidfiles and logs live in `/tmp`).

use std::time::Duration;

use crate::relaunch::{LAUNCHER, VOLUMD};
use crate::sysops::{RealOps, SystemOps};

/// One poll of volumd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vol {
    /// `driveModeState` 1.
    Exported,
    /// `driveModeState` 0 and `userstoreIsAvailable` 1.
    Back,
    /// A transient (2, 3), 0 without the userstore, a lipc error or an unparsable value.
    Other,
}

/// Read volumd once; unknowns are logged and never count as back.
pub fn volumd(ops: &mut dyn SystemOps, log: &dyn Fn(&str)) -> Vol {
    let dms = match ops.lipc_get(VOLUMD, "driveModeState") {
        Ok(s) => s,
        Err(e) => {
            log(&format!("relaunch: driveModeState: {e}"));
            return Vol::Other;
        }
    };
    match dms.trim().parse::<u8>() {
        Ok(1) => Vol::Exported,
        Ok(0) => match ops.lipc_get(VOLUMD, "userstoreIsAvailable") {
            Ok(u) if u.trim() == "1" => Vol::Back,
            Ok(_) => Vol::Other,
            Err(e) => {
                log(&format!("relaunch: userstoreIsAvailable: {e}"));
                Vol::Other
            }
        },
        Ok(_) => Vol::Other,
        Err(_) => {
            log(&format!("relaunch: driveModeState unparsable {dms:?}"));
            Vol::Other
        }
    }
}

/// What one poll step decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<P> {
    /// Stay in the current phase (its clock keeps running).
    Stay,
    /// Move to this phase and restart its clock.
    Enter(P),
    /// Leave the loop: true means launch, false means exit without relaunching.
    Done(bool),
}

/// The poll loop: `step(phase, elapsed_ms)` observes and decides (logging as it goes); a phase
/// change restarts the clock; every non-final step is followed by one `sleep(poll)`. The step
/// calls `elapsed_ms()` after its observation, so the time the observation took counts.
pub fn poll_loop<P: Copy>(
    start: P,
    poll: Duration,
    now_ms: &mut dyn FnMut() -> u64,
    sleep: &mut dyn FnMut(Duration),
    mut step: impl FnMut(P, &mut dyn FnMut() -> u64) -> Step<P>,
) -> bool {
    let mut phase = start;
    let mut since = now_ms();
    loop {
        let next = step(phase, &mut || now_ms().saturating_sub(since));
        match next {
            Step::Done(go) => return go,
            Step::Enter(p) => {
                phase = p;
                since = now_ms();
            }
            Step::Stay => {}
        }
        sleep(poll);
    }
}

/// A waiter process: refuse when another live waiter holds `pidfile`, write it, run `wait` on the
/// real clock, remove the pidfile, then (on `true`) replace this process with the launcher.
/// `name` prefixes the pidfile log lines; `tag` is what the other waiter's cmdline contains.
pub fn run(
    pidfile: &str,
    tag: &str,
    name: &str,
    log: &dyn Fn(&str),
    exec_log: &dyn Fn(&str),
    wait: impl FnOnce(
        &mut dyn SystemOps,
        &mut dyn FnMut() -> u64,
        &mut dyn FnMut(Duration),
        &dyn Fn(&str),
    ) -> bool,
) -> i32 {
    if other_waiter_alive(pidfile, tag) {
        log(&format!("{name}: another waiter is live; exiting"));
        return 0;
    }
    if let Err(e) = std::fs::write(pidfile, format!("{}\n", std::process::id())) {
        log(&format!("{name}: pidfile: {e}"));
    }
    let t0 = std::time::Instant::now();
    let go = wait(
        &mut RealOps,
        &mut || t0.elapsed().as_millis() as u64,
        &mut std::thread::sleep,
        log,
    );
    // exec keeps the pid: a pidfile left behind would name the launcher's shell.
    let _ = std::fs::remove_file(pidfile);
    if !go {
        return 0;
    }
    exec_launcher(exec_log)
}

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
fn exec_launcher(log: &dyn Fn(&str)) -> i32 {
    use std::os::unix::process::CommandExt;
    // Replaces this image, so /tmp/datapad is released before the launcher copies over it.
    let e = std::process::Command::new("sh").arg(LAUNCHER).exec();
    log(&format!("exec sh {LAUNCHER}: {e}"));
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn poll_loop_restarts_the_clock_on_a_phase_change_and_sleeps_between_steps() {
        let t = Cell::new(0u64);
        let seen = std::cell::RefCell::new(Vec::new());
        let go = poll_loop(
            0u8,
            Duration::from_millis(10),
            &mut || t.get(),
            &mut |d| t.set(t.get() + d.as_millis() as u64),
            |p, elapsed| {
                // The observation takes 3 ms, and that time counts as elapsed.
                t.set(t.get() + 3);
                let el = elapsed();
                seen.borrow_mut().push((p, el));
                match (p, el) {
                    (0, 29) => Step::Enter(1),
                    (1, 13) => Step::Done(true),
                    _ => Step::Stay,
                }
            },
        );
        assert!(go);
        assert_eq!(*seen.borrow(), [(0, 3), (0, 16), (0, 29), (1, 13)]);
    }
}
