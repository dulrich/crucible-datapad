//! Suspend while away: between the power press that enters away and the next one, the session writes
//! `mem` to `/sys/power/state` once quiescent (measured premises from a suspend spike,
//! R1–R3). The wake press is read by the loop as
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
/// Margin after the Wi-Fi driver is first seen unloaded before `mem` may be written. Measured teardown
/// after `wirelessEnable 0` runs 1.8-2.1 s until `ath6kl_sdio` leaves `/proc/modules`
/// (measured on device, teardown log); the unload is the last step, so this
/// margin only covers the gap between the unload and the observation.
pub const DRIVER_MARGIN: Duration = Duration::from_secs(1);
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
    /// A light write is pending or in flight on the effects worker (away entry must end dark first).
    LightBusy,
    Backoff,
    /// [`MAX_FAILURES`] reached this away interval.
    GaveUp,
    /// `wirelessEnable` did not read `0` (or could not be read) this away interval.
    RadioOn,
    /// The Wi-Fi driver is still loaded, or was first seen unloaded less than [`DRIVER_MARGIN`] ago.
    /// Not sticky: re-checked on the next loop iteration.
    DriverTeardown,
    /// The away frame has not completed, or a display update is still unresolved.
    DisplayBusy,
}

/// The Wi-Fi driver as far as the decision knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    Unread,
    /// Loaded, or unloaded for less than [`DRIVER_MARGIN`].
    Waiting,
    /// Unloaded for at least [`DRIVER_MARGIN`].
    Gone,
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
    /// Everything else holds and the radio is off: read the driver state and decide again.
    ReadDriver,
    Suspend,
}

#[derive(Debug, Clone, Copy)]
pub struct Inputs {
    pub away: bool,
    pub enabled: bool,
    pub grace_elapsed: bool,
    pub quiet: bool,
    pub net_idle: bool,
    pub light_idle: bool,
    /// The away frame completed and no display update is unresolved.
    pub display_idle: bool,
    pub backoff: bool,
    pub failures: u32,
    pub radio: Radio,
    pub driver: Driver,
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
    } else if !i.light_idle {
        Why::LightBusy
    } else if !i.display_idle {
        Why::DisplayBusy
    } else if !i.net_idle {
        Why::NetBusy
    } else {
        return match (i.radio, i.driver) {
            (Radio::Off, Driver::Gone) => Decision::Suspend,
            (Radio::Off, Driver::Waiting) => Decision::Stay(Why::DriverTeardown),
            (Radio::Off, Driver::Unread) => Decision::ReadDriver,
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

/// What the loop iteration reports for the suspend point.
#[derive(Debug, Clone, Copy)]
pub struct Idle {
    /// The receive timed out with nothing held, no contact down, no gesture and no power press.
    pub quiet: bool,
    /// No network window is open or queued.
    pub net: bool,
    /// No light write is pending or in flight.
    pub light: bool,
    /// The away frame completed and every display update resolved.
    pub display: bool,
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
    /// When the driver was first seen unloaded (cleared whenever it reads loaded or the net is busy).
    driver_gone_at: Option<Instant>,
    /// When the teardown gate first blocked this away interval (cleared when it logs the clear).
    wait_since: Option<Instant>,
    /// The block was logged this away interval.
    wait_logged: bool,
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
            driver_gone_at: None,
            wait_since: None,
            wait_logged: false,
        }
    }

    /// The suspend setting in force from the next away entry: a value offered during an away
    /// interval is ignored (the caller offers it again every loop, so it lands after the exit).
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.away_at.is_none() {
            self.enabled = enabled;
        }
    }

    /// Follow the away state (call after the away frame was applied): entry logs the last known
    /// battery `batt` (no lipc call here) and returns true, so the caller can request a fresh read;
    /// exit resets the interval (failure count, radio verdict).
    pub fn track(&mut self, away: bool, now: Instant, wall: u64, batt: Option<u8>) -> bool {
        match (away, self.away_at.is_some()) {
            (true, false) => {
                self.away_at = Some(now);
                let b = batt.map_or_else(|| "?".to_string(), |b| b.to_string());
                logf!("suspend: away entry batt={b} wall={wall}");
                return true;
            }
            (false, true) => *self = Suspender::new(self.enabled),
            _ => {}
        }
        false
    }

    fn inputs(&self, idle: Idle, now: Instant, radio: Radio, driver: Driver) -> Inputs {
        let since = |t: Option<Instant>, g: Duration| t.is_none_or(|t| now.duration_since(t) >= g);
        Inputs {
            away: self.away_at.is_some(),
            enabled: self.enabled,
            grace_elapsed: self
                .away_at
                .is_some_and(|t| now.duration_since(t) >= AWAY_GRACE)
                && since(self.resumed_at, RESUME_GRACE),
            quiet: idle.quiet,
            net_idle: idle.net,
            light_idle: idle.light,
            display_idle: idle.display,
            backoff: self.retry_at.is_some_and(|t| now < t),
            failures: self.failures,
            radio: if self.radio_on { Radio::NotOff } else { radio },
            driver,
        }
    }

    /// Read whether the Wi-Fi driver is loaded and fold it into the first-seen-unloaded stamp.
    fn read_driver(&mut self, ops: &mut dyn SystemOps, now: Instant) -> Driver {
        if ops.wifi_driver_loaded() {
            self.driver_gone_at = None;
            return Driver::Waiting;
        }
        let since = *self.driver_gone_at.get_or_insert(now);
        if now.duration_since(since) >= DRIVER_MARGIN {
            Driver::Gone
        } else {
            Driver::Waiting
        }
    }

    /// Log the teardown gate: once when it first blocks, once when it clears (with the wait).
    fn gate_log(&mut self, d: Decision, now: Instant) {
        match d {
            Decision::Stay(Why::DriverTeardown) => {
                self.wait_since.get_or_insert(now);
                if !self.wait_logged {
                    self.wait_logged = true;
                    logf!("suspend: waiting for wi-fi driver teardown");
                }
            }
            Decision::Suspend => {
                if let Some(t) = self.wait_since.take() {
                    logf!(
                        "suspend: wi-fi driver gone after {} ms",
                        now.duration_since(t).as_millis()
                    );
                }
            }
            _ => {}
        }
    }

    /// One loop iteration's suspend point. Returns true when a suspend write returned (the device has
    /// resumed, or the write failed). `wall` is wall-clock seconds; `beat` the heartbeat.
    pub fn step(
        &mut self,
        ops: &mut dyn SystemOps,
        idle: Idle,
        now: Instant,
        wall: &dyn Fn() -> u64,
        beat: &dyn Fn(),
    ) -> bool {
        if !idle.net {
            // A window may have the radio up: any earlier "driver gone" observation is void.
            self.driver_gone_at = None;
        }
        let mut d = decide(&self.inputs(idle, now, Radio::Unread, Driver::Unread));
        if d == Decision::ReadRadio {
            let r = ops.lipc_get(CMD, "wirelessEnable");
            let radio = radio_of(&r);
            if radio != Radio::Off {
                logf!("suspend: wirelessEnable {r:?}, not 0; staying awake this away interval");
                self.radio_on = true;
            }
            d = decide(&self.inputs(idle, now, radio, Driver::Unread));
        }
        if d == Decision::ReadDriver {
            let driver = self.read_driver(ops, now);
            d = decide(&self.inputs(idle, now, Radio::Off, driver));
            self.gate_log(d, now);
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

    fn idle_of(quiet: bool, net: bool, light: bool) -> Idle {
        Idle {
            quiet,
            net,
            light,
            display: true,
        }
    }
    use crate::sysops::tests::Fake;

    const OK: Inputs = Inputs {
        away: true,
        enabled: true,
        grace_elapsed: true,
        quiet: true,
        net_idle: true,
        light_idle: true,
        display_idle: true,
        backoff: false,
        failures: 0,
        radio: Radio::Off,
        driver: Driver::Gone,
    };

    #[test]
    fn decide_needs_every_condition() {
        assert_eq!(decide(&OK), Decision::Suspend);
        let unread = Inputs {
            radio: Radio::Unread,
            ..OK
        };
        assert_eq!(decide(&unread), Decision::ReadRadio);
        let unread = Inputs {
            driver: Driver::Unread,
            ..OK
        };
        assert_eq!(decide(&unread), Decision::ReadDriver);
        let waiting = Inputs {
            driver: Driver::Waiting,
            ..OK
        };
        assert_eq!(decide(&waiting), Decision::Stay(Why::DriverTeardown));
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
                    light_idle: false,
                    ..OK
                },
                Why::LightBusy,
            ),
            (
                Inputs {
                    display_idle: false,
                    ..OK
                },
                Why::DisplayBusy,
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

    /// Observe the driver unloaded at `at`, then step once the margin has passed (what suspends).
    fn settled(s: &mut Suspender, f: &mut Fake, at: Instant) -> bool {
        assert!(!step(s, f, at, true), "first observation waits the margin");
        step(s, f, at + DRIVER_MARGIN, true)
    }

    /// Enter away at `t0` and step at `t0 + secs`.
    fn step(s: &mut Suspender, f: &mut Fake, at: Instant, net_idle: bool) -> bool {
        s.step(f, idle_of(true, net_idle, true), at, &|| 1000, &|| {})
    }

    #[test]
    fn suspends_only_after_grace_with_idle_net_and_radio_off() {
        let t0 = Instant::now();
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        assert!(!step(&mut s, &mut f, t0, true), "not away");
        s.track(true, t0, 1000, None);
        assert!(
            !step(&mut s, &mut f, t0 + Duration::from_secs(2), true),
            "grace"
        );
        let late = t0 + AWAY_GRACE;
        assert!(!step(&mut s, &mut f, late, false), "window open");
        assert!(
            !s.step(&mut f, idle_of(false, true, true), late, &|| 1000, &|| {}),
            "busy"
        );
        assert_eq!(suspends(&f), 0);
        assert!(settled(&mut s, &mut f, late));
        assert_eq!(suspends(&f), 1);
        assert!(f
            .calls
            .contains(&"get com.lab126.cmd wirelessEnable".to_string()));
        // Disabled never suspends.
        let mut f = radio("0");
        let mut s = Suspender::new(false);
        s.track(true, t0, 1000, None);
        assert!(!step(&mut s, &mut f, late, true));
        assert_eq!(suspends(&f), 0);
    }

    #[test]
    fn suspend_setting_lands_at_the_next_away_entry() {
        let t0 = Instant::now();
        let late = t0 + AWAY_GRACE;
        // Disabled at start; switched on while awake: the next away interval suspends.
        let mut f = radio("0");
        let mut s = Suspender::new(false);
        s.set_enabled(true);
        s.track(true, t0, 1000, None);
        assert!(settled(&mut s, &mut f, late));
        // Switched off during an away interval: ignored until the exit, then in force.
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        s.track(true, t0, 1000, None);
        s.set_enabled(false);
        assert!(
            settled(&mut s, &mut f, late),
            "this interval keeps its value"
        );
        s.track(false, late, 1000, None);
        s.set_enabled(false);
        s.track(true, late, 1000, None);
        assert!(!step(&mut s, &mut f, late + AWAY_GRACE, true));
    }

    #[test]
    fn radio_on_or_unreadable_stays_awake_for_the_interval() {
        let t0 = Instant::now();
        let late = t0 + AWAY_GRACE;
        let mut unreadable = radio("0");
        unreadable.fail = vec!["get com.lab126.cmd wirelessEnable".into()];
        for mut f in [radio("1"), unreadable] {
            let mut s = Suspender::new(true);
            s.track(true, t0, 1000, None);
            assert!(!step(&mut s, &mut f, late, true));
            f.values = vec![("wirelessEnable", "0")];
            f.fail.clear();
            assert!(!step(&mut s, &mut f, late, true), "sticky this interval");
            assert_eq!(suspends(&f), 0);
            // A new away interval reads it again.
            s.track(false, late, 1000, None);
            s.track(true, late, 1000, None);
            assert!(settled(&mut s, &mut f, late + AWAY_GRACE));
        }
    }

    #[test]
    fn teardown_gate_holds_while_loaded_and_through_the_margin() {
        let t0 = Instant::now();
        let late = t0 + AWAY_GRACE;
        let mut f = radio("0");
        f.driver_loaded = true;
        let mut s = Suspender::new(true);
        s.track(true, t0, 1000, None);
        for ms in [0, 500, 1500, 5000] {
            assert!(!step(
                &mut s,
                &mut f,
                late + Duration::from_millis(ms),
                true
            ));
        }
        assert_eq!(suspends(&f), 0, "loaded: stays awake, not sticky");
        // Unloaded: the margin runs from the first observation.
        f.driver_loaded = false;
        let seen = late + Duration::from_secs(6);
        assert!(!step(&mut s, &mut f, seen, true));
        let almost = DRIVER_MARGIN - Duration::from_millis(1);
        assert!(!step(&mut s, &mut f, seen + almost, true));
        assert_eq!(suspends(&f), 0);
        assert!(step(&mut s, &mut f, seen + DRIVER_MARGIN, true));
        assert_eq!(suspends(&f), 1);
        // Loaded again (a window ran): the observation is void, the margin starts over.
        f.driver_loaded = true;
        let again = seen + Duration::from_secs(60);
        assert!(!step(&mut s, &mut f, again, true));
        f.driver_loaded = false;
        assert!(!step(&mut s, &mut f, again + Duration::from_secs(1), true));
        assert!(step(
            &mut s,
            &mut f,
            again + Duration::from_secs(1) + DRIVER_MARGIN,
            true
        ));
    }

    #[test]
    fn teardown_gate_not_read_until_everything_else_holds_and_error_is_loaded() {
        let t0 = Instant::now();
        let late = t0 + AWAY_GRACE;
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        s.track(true, t0, 1000, None);
        assert!(
            !step(&mut s, &mut f, t0 + Duration::from_secs(1), true),
            "grace"
        );
        assert!(!step(&mut s, &mut f, late, false), "window open");
        assert!(!f.calls.iter().any(|c| c == "wifi driver"));
        // An unreadable /proc/modules counts as loaded.
        f.fail = vec!["wifi driver".into()];
        for ms in [0u64, 2000, 10_000] {
            assert!(!step(
                &mut s,
                &mut f,
                late + Duration::from_millis(ms),
                true
            ));
        }
        assert_eq!(suspends(&f), 0);
    }

    #[test]
    fn resume_without_press_resuspends_after_grace() {
        let t0 = Instant::now();
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        s.track(true, t0, 1000, None);
        let late = Instant::now() + AWAY_GRACE;
        assert!(settled(&mut s, &mut f, late));
        let late = late + DRIVER_MARGIN;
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
        s.track(true, t0, 1000, None);
        let mut at = Instant::now() + AWAY_GRACE;
        assert!(!step(&mut s, &mut f, at, true), "observe the driver");
        at += DRIVER_MARGIN;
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
        s.track(false, at, 1000, None);
        s.track(true, at, 1000, None);
        assert!(settled(&mut s, &mut f, at + AWAY_GRACE));
        assert_eq!(
            f.calls.last().map(String::as_str),
            Some("get com.lab126.powerd battLevel")
        );
    }

    #[test]
    fn suspend_waits_for_the_away_light_write() {
        use crate::effects::{tests::kit, Effects};
        let mut k = kit();
        let t0 = Instant::now();
        let mut f = radio("0");
        let mut s = Suspender::new(true);
        // Away entry: the light off is submitted, the write is gated (in flight).
        k.w.light(true, 0);
        assert_eq!(k.started.recv_timeout(Duration::from_secs(5)), Ok(0));
        s.track(true, t0, 1000, None);
        let late = t0 + AWAY_GRACE;
        let st = |s: &mut Suspender, f: &mut Fake, at: Instant, idle: bool| {
            s.step(f, idle_of(true, true, idle), at, &|| 1000, &|| {})
        };
        assert!(
            !st(&mut s, &mut f, late, k.w.light_idle()),
            "light in flight"
        );
        assert!(!st(&mut s, &mut f, late + DRIVER_MARGIN, k.w.light_idle()));
        assert_eq!(suspends(&f), 0, "skipped while the light call is pending");
        k.release.send(()).unwrap();
        k.done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(k.w.light_idle());
        let at = late + DRIVER_MARGIN * 2;
        assert!(!st(&mut s, &mut f, at, k.w.light_idle()), "driver margin");
        assert!(st(&mut s, &mut f, at + DRIVER_MARGIN, k.w.light_idle()));
        assert_eq!(suspends(&f), 1, "the next quiet pass suspends");
        assert_eq!(
            *k.calls.lock().unwrap(),
            ["set flIntensity 0", "backlight off"]
        );
    }
}
