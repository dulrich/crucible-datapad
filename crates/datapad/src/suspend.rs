//! Suspend while away: between the power press that enters away and the next one, the session writes
//! `mem` to `/sys/power/state` once quiescent (measured premises: spike
//! `references/kindle-pw3-suspend-spike-2026-11-15.md`, R1–R3). The wake press is read by the loop as
//! usual and exits away; a resume without one re-suspends after [`RESUME_GRACE`].

use std::time::{Duration, Instant};

use crate::logf;
use crate::sysops::{SystemOps, POWERD};

/// After the away frame is drawn: a quick second press or the exit corner still works awake.
pub const AWAY_GRACE: Duration = Duration::from_secs(5);
/// After a resume without a power press (spurious wake): wait this long, then suspend again.
pub const RESUME_GRACE: Duration = Duration::from_secs(3);
/// Awake time after a failed suspend write.
pub const BACKOFF: Duration = Duration::from_secs(45);
/// Consecutive failed writes before giving up for the away interval.
pub const MAX_FAILURES: u32 = 3;
pub const CMD: &str = "com.lab126.cmd";

/// Why the session stays awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    NotAway,
    Disabled,
    Grace,
    /// An event pending, a gesture in progress, or the receive did not time out.
    Busy,
    NetBusy,
    Backoff,
    /// [`MAX_FAILURES`] reached this away interval.
    GaveUp,
    /// `wirelessEnable` did not read `0` (or could not be read) this away interval.
    RadioOn,
}

/// `wirelessEnable` as far as the decision knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radio {
    Unread,
    Off,
    NotOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Stay(Why),
    /// Everything else holds: read `wirelessEnable` and decide again.
    ReadRadio,
    Suspend,
}

#[derive(Debug, Clone, Copy)]
pub struct Inputs {
    pub away: bool,
    pub enabled: bool,
    pub grace_elapsed: bool,
    pub quiet: bool,
    pub net_idle: bool,
    pub backoff: bool,
    pub failures: u32,
    pub radio: Radio,
}

/// The pure suspend decision; the radio is read last (it costs an lipc call).
pub fn decide(i: &Inputs) -> Decision {
    let stay = if !i.away {
        Why::NotAway
    } else if !i.enabled {
        Why::Disabled
    } else if i.failures >= MAX_FAILURES {
        Why::GaveUp
    } else if i.radio == Radio::NotOff {
        Why::RadioOn
    } else if i.backoff {
        Why::Backoff
    } else if !i.grace_elapsed {
        Why::Grace
    } else if !i.quiet {
        Why::Busy
    } else if !i.net_idle {
        Why::NetBusy
    } else {
        return match i.radio {
            Radio::Off => Decision::Suspend,
            _ => Decision::ReadRadio,
        };
    };
    Decision::Stay(stay)
}

/// Only a reading that trims to `0` is off; `1`, an error or anything else is not.
pub fn radio_of(r: &Result<String, String>) -> Radio {
    match r {
        Ok(v) if v.trim() == "0" => Radio::Off,
        _ => Radio::NotOff,
    }
}

fn batt(ops: &mut dyn SystemOps) -> String {
    match ops.lipc_get(POWERD, "battLevel") {
        Ok(v) => v.trim().to_string(),
        Err(e) => format!("? ({e})"),
    }
}

/// Per-session suspend state; one away interval at a time.
pub struct Suspender {
    enabled: bool,
    /// When the session went away (after the away frame was drawn).
    away_at: Option<Instant>,
    resumed_at: Option<Instant>,
    retry_at: Option<Instant>,
    failures: u32,
    /// Sticky for the away interval once the radio did not read `0`.
    radio_on: bool,
}

impl Suspender {
    pub fn new(enabled: bool) -> Suspender {
        Suspender {
            enabled,
            away_at: None,
            resumed_at: None,
            retry_at: None,
            failures: 0,
            radio_on: false,
        }
    }

    /// Follow the away state (call after the away frame was applied): entry logs the battery, exit
    /// resets the interval (failure count, radio verdict).
    pub fn track(&mut self, ops: &mut dyn SystemOps, away: bool, now: Instant, wall: u64) {
        match (away, self.away_at.is_some()) {
            (true, false) => {
                self.away_at = Some(now);
                logf!("suspend: away entry batt={} wall={wall}", batt(ops));
            }
            (false, true) => *self = Suspender::new(self.enabled),
            _ => {}
        }
    }

    fn inputs(&self, quiet: bool, net_idle: bool, now: Instant, radio: Radio) -> Inputs {
        let since = |t: Option<Instant>, g: Duration| t.is_none_or(|t| now.duration_since(t) >= g);
        Inputs {
            away: self.away_at.is_some(),
            enabled: self.enabled,
            grace_elapsed: self
                .away_at
                .is_some_and(|t| now.duration_since(t) >= AWAY_GRACE)
                && since(self.resumed_at, RESUME_GRACE),
            quiet,
            net_idle,
            backoff: self.retry_at.is_some_and(|t| now < t),
            failures: self.failures,
            radio: if self.radio_on { Radio::NotOff } else { radio },
        }
    }

    /// One loop iteration's suspend point. Returns true when a suspend write returned (the device has
    /// resumed, or the write failed). `wall` is wall-clock seconds; `beat` the heartbeat.
    pub fn step(
        &mut self,
        ops: &mut dyn SystemOps,
        quiet: bool,
        net_idle: bool,
        now: Instant,
        wall: &dyn Fn() -> u64,
        beat: &dyn Fn(),
    ) -> bool {
        let mut d = decide(&self.inputs(quiet, net_idle, now, Radio::Unread));
        if d == Decision::ReadRadio {
            let r = ops.lipc_get(CMD, "wirelessEnable");
            let radio = radio_of(&r);
            if radio != Radio::Off {
                logf!("suspend: wirelessEnable {r:?}, not 0; staying awake this away interval");
                self.radio_on = true;
            }
            d = decide(&self.inputs(quiet, net_idle, now, radio));
        }
        if d != Decision::Suspend {
            return false;
        }
        let t0 = wall();
        logf!("suspend: sleeping batt={} wall={t0}", batt(ops));
        beat();
        let r = ops.suspend();
        beat();
        let t1 = wall();
        let after = Instant::now().max(now);
        match r {
            Ok(()) => {
                self.failures = 0;
                self.resumed_at = Some(after);
                logf!(
                    "suspend: resumed asleep={}s batt={} wall={t1}",
                    t1.saturating_sub(t0),
                    batt(ops)
                );
            }
            Err(e) => {
                self.failures += 1;
                self.retry_at = Some(after + BACKOFF);
                if self.failures >= MAX_FAILURES {
                    logf!("suspend: FAILED: {e}; giving up this away interval");
                } else {
                    logf!(
                        "suspend: FAILED: {e}; retry in {}s ({}/{MAX_FAILURES})",
                        BACKOFF.as_secs(),
                        self.failures
                    );
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysops::tests::Fake;

    const OK: Inputs = Inputs {
        away: true,
        enabled: true,
        grace_elapsed: true,
        quiet: true,
        net_idle: true,
        backoff: false,
        failures: 0,
        radio: Radio::Off,
    };

    #[test]
    fn decide_needs_every_condition() {
        assert_eq!(decide(&OK), Decision::Suspend);
        let unread = Inputs {
            radio: Radio::Unread,
            ..OK
        };
        assert_eq!(decide(&unread), Decision::ReadRadio);
        for (i, why) in [
            (Inputs { away: false, ..OK }, Why::NotAway),
            (
                Inputs {
                    enabled: false,
                    ..OK
                },
                Why::Disabled,
            ),
            (
                Inputs {
                    grace_elapsed: false,
                    ..OK
                },
                Why::Grace,
            ),
            (Inputs { quiet: false, ..OK }, Why::Busy),
            (
                Inputs {
                    net_idle: false,
                    ..OK
                },
                Why::NetBusy,
            ),
            (
                Inputs {
                    backoff: true,
                    ..OK
                },
                Why::Backoff,
            ),
            (Inputs { failures: 3, ..OK }, Why::GaveUp),
            (
                Inputs {
                    radio: Radio::NotOff,
                    ..OK
                },
                Why::RadioOn,
            ),
        ] {
            assert_eq!(decide(&i), Decision::Stay(why));
        }
        assert_eq!(radio_of(&Ok(" 0\n".into())), Radio::Off);
        for r in [Ok("1".into()), Ok("".into()), Err("lipc".into())] {
            assert_eq!(radio_of(&r), Radio::NotOff);
        }
    }

    fn radio(v: &'static str) -> Fake {
        Fake {
            values: vec![("wirelessEnable", v), ("battLevel", "80")],
            ..Fake::default()
        }
    }

    fn suspends(f: &Fake) -> usize {
        f.calls.iter().filter(|c| *c == "suspend").count()
    }

    /// Enter away at `t0` and step at `t0 + secs`.
    fn step(s: &mut Suspender, f: &mut Fake, at: Instant, net_idle: bool) -> bool {
        s.step(f, true, net_idle, at, &|| 1000, &|| {})
    }

    #[test]
    fn suspends_only_after_grace_with_idle_net_and_radio_off() {
        let t0 = Instant::now();
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        assert!(!step(&mut s, &mut f, t0, true), "not away");
        s.track(&mut f, true, t0, 1000);
        assert!(
            !step(&mut s, &mut f, t0 + Duration::from_secs(2), true),
            "grace"
        );
        let late = t0 + AWAY_GRACE;
        assert!(!step(&mut s, &mut f, late, false), "window open");
        assert!(!s.step(&mut f, false, true, late, &|| 1000, &|| {}), "busy");
        assert_eq!(suspends(&f), 0);
        assert!(step(&mut s, &mut f, late, true));
        assert_eq!(suspends(&f), 1);
        assert!(f
            .calls
            .contains(&"get com.lab126.cmd wirelessEnable".to_string()));
        // Disabled never suspends.
        let mut f = radio("0");
        let mut s = Suspender::new(false);
        s.track(&mut f, true, t0, 1000);
        assert!(!step(&mut s, &mut f, late, true));
        assert_eq!(suspends(&f), 0);
    }

    #[test]
    fn radio_on_or_unreadable_stays_awake_for_the_interval() {
        let t0 = Instant::now();
        let late = t0 + AWAY_GRACE;
        let mut unreadable = radio("0");
        unreadable.fail = vec!["get com.lab126.cmd wirelessEnable".into()];
        for mut f in [radio("1"), unreadable] {
            let mut s = Suspender::new(true);
            s.track(&mut f, true, t0, 1000);
            assert!(!step(&mut s, &mut f, late, true));
            f.values = vec![("wirelessEnable", "0")];
            f.fail.clear();
            assert!(!step(&mut s, &mut f, late, true), "sticky this interval");
            assert_eq!(suspends(&f), 0);
            // A new away interval reads it again.
            s.track(&mut f, false, late, 1000);
            s.track(&mut f, true, late, 1000);
            assert!(step(&mut s, &mut f, late + AWAY_GRACE, true));
        }
    }

    #[test]
    fn resume_without_press_resuspends_after_grace() {
        let t0 = Instant::now();
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        s.track(&mut f, true, t0, 1000);
        let late = Instant::now() + AWAY_GRACE;
        assert!(step(&mut s, &mut f, late, true));
        // Still away, no press: held within the resume grace, then suspends again.
        assert!(!step(&mut s, &mut f, late + Duration::from_secs(1), true));
        assert!(step(&mut s, &mut f, late + RESUME_GRACE, true));
        assert_eq!(suspends(&f), 2);
    }

    #[test]
    fn failure_backoff_give_up_and_reset_on_away_exit() {
        let t0 = Instant::now();
        let mut f = radio("0");
        f.fail = vec!["suspend".into()];
        let mut s = Suspender::new(true);
        s.track(&mut f, true, t0, 1000);
        let mut at = Instant::now() + AWAY_GRACE;
        for n in 1..=MAX_FAILURES {
            assert!(step(&mut s, &mut f, at, true));
            assert_eq!(suspends(&f), n as usize);
            assert!(
                !step(&mut s, &mut f, at + Duration::from_secs(1), true),
                "backoff"
            );
            at += BACKOFF + Duration::from_secs(1);
        }
        assert!(!step(&mut s, &mut f, at + BACKOFF, true), "gave up");
        assert_eq!(suspends(&f), MAX_FAILURES as usize);
        // Away exit resets; the next interval tries again.
        f.fail.clear();
        s.track(&mut f, false, at, 1000);
        s.track(&mut f, true, at, 1000);
        assert!(step(&mut s, &mut f, at + AWAY_GRACE, true));
        assert_eq!(
            f.calls.last().map(String::as_str),
            Some("get com.lab126.powerd battLevel")
        );
    }
}
