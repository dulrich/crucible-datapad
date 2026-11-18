//! `datapad watchdog`: an independent process that restores the stock UI if the primary hangs or dies.
//! The heartbeat file holds a counter the primary bumps; staleness is measured on the watchdog's own
//! monotonic clock (a suspend stops both processes, so it never reads as a hang).

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::logf;
use crate::sysops::{restore, RealOps};

pub const STALE_SECS: u64 = 120;
pub const POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Wait,
    /// Clean marker present: the primary restored itself.
    Exit,
    /// Primary gone without a clean marker.
    Restore,
    /// Heartbeat stale: SIGKILL the primary, then restore.
    KillAndRestore,
}

pub fn decide(clean_marker: bool, primary_alive: bool, heartbeat_age_secs: u64) -> Decision {
    if clean_marker {
        Decision::Exit
    } else if !primary_alive {
        Decision::Restore
    } else if heartbeat_age_secs > STALE_SECS {
        Decision::KillAndRestore
    } else {
        Decision::Wait
    }
}

pub fn clean_marker_path(heartbeat: &str) -> String {
    format!("{heartbeat}.clean")
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
pub const SIGKILL: i32 = 9;
pub const SIGTERM: i32 = 15;

pub fn signal_pid(pid: i32, sig: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill(2) takes plain integers; pid > 0 so it never targets a process group.
    unsafe { kill(pid, sig) == 0 }
}

pub fn alive(pid: i32) -> bool {
    signal_pid(pid, 0)
}

pub fn run(pid: i32, heartbeat: &str) -> i32 {
    crate::log::init("watchdog");
    logf!("watchdog: primary pid {pid}, heartbeat {heartbeat}");
    let marker = clean_marker_path(heartbeat);
    let mut last_val = std::fs::read_to_string(heartbeat).ok();
    let mut last_change = Instant::now();
    loop {
        std::thread::sleep(POLL);
        let v = std::fs::read_to_string(heartbeat).ok();
        if v.is_some() && v != last_val {
            last_val = v;
            last_change = Instant::now();
        }
        let d = decide(
            Path::new(&marker).exists(),
            alive(pid),
            last_change.elapsed().as_secs(),
        );
        match d {
            Decision::Wait => continue,
            Decision::Exit => {
                logf!("watchdog: clean exit marker, leaving");
                return 0;
            }
            Decision::KillAndRestore => {
                logf!("watchdog: heartbeat stale > {STALE_SECS} s, SIGKILL {pid}");
                signal_pid(pid, SIGKILL);
                for _ in 0..50 {
                    if !alive(pid) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            Decision::Restore => logf!("watchdog: primary {pid} gone without clean marker"),
        }
        // The restore CONTs volumd; with a cable in it may export the drive at once, so nothing under
        // /mnt/us may be written after it. The watchdog knows neither mode nor link: the charger decides.
        if crate::usb::charger_present() {
            if let Err(e) = crate::lifecycle::mark_handback() {
                crate::log::line_to(
                    crate::lifecycle::USB_LOG,
                    &format!("watchdog: marker FAILED: {e}"),
                );
            }
        }
        restore(&mut RealOps, &AtomicBool::new(false));
        logf!("watchdog: restored, exiting");
        return 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions() {
        assert_eq!(decide(false, true, 10), Decision::Wait);
        assert_eq!(decide(false, true, 120), Decision::Wait);
        assert_eq!(decide(false, true, 121), Decision::KillAndRestore);
        assert_eq!(decide(false, false, 0), Decision::Restore);
        assert_eq!(decide(false, false, 500), Decision::Restore);
        assert_eq!(decide(true, false, 500), Decision::Exit);
        assert_eq!(decide(true, true, 500), Decision::Exit);
    }

    #[test]
    fn self_is_alive() {
        assert!(alive(std::process::id() as i32));
        assert!(!alive(0));
    }
}
