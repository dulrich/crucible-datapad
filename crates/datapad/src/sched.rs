//! Pure redraw / refresh scheduler, driven by a clock the caller supplies (fake in tests).

pub const SUSPEND_GAP_SECS: u64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redraw {
    None,
    /// DU partial of the frame's dynamic rects.
    Partial,
    /// GC16 full screen.
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub refresh_feeds: bool,
    pub redraw: Redraw,
    /// The `Full` redraw was caused only by this tick's refresh start (nav policy applies);
    /// any other cause (first tick, screen change, away exit, suspend gap) keeps GC16 Full.
    pub refresh_full: bool,
    /// A suspend gap was detected this tick (feed staleness must be re-evaluated).
    pub resumed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// Monotonic seconds (CLOCK_MONOTONIC: stops during suspend).
    pub mono: f64,
    /// Wall-clock unix seconds (runs through suspend).
    pub wall: u64,
    /// Paused (the power-key away state): ticks skip, and the first tick after it ends is one full.
    pub screensaver: bool,
}

#[derive(Debug)]
pub struct Scheduler {
    refresh_secs: u64,
    full_every: u32,
    last: Option<(f64, u64)>,
    last_minute: Option<u64>,
    partials: u32,
    last_refresh: Option<u64>,
    in_saver: bool,
    need_full: bool,
}

impl Scheduler {
    pub fn new(refresh_secs: u64, full_every: u32) -> Scheduler {
        Scheduler {
            refresh_secs,
            full_every: full_every.max(1),
            last: None,
            last_minute: None,
            partials: 0,
            last_refresh: None,
            in_saver: false,
            need_full: true,
        }
    }

    /// The screen changed (navigation, new feed data): next tick draws GC16 full.
    pub fn screen_changed(&mut self) {
        self.need_full = true;
    }

    /// A feed refresh ran (successful or not) at `wall`; on-demand refreshes reset the cadence too.
    pub fn refreshed(&mut self, wall: u64) {
        self.last_refresh = Some(wall);
    }

    /// The caller drew the whole screen itself (a tap-driven view change): no pending full, and the
    /// partial count starts over.
    pub fn drawn_full(&mut self) {
        self.need_full = false;
        self.partials = 0;
    }

    pub fn tick(&mut self, t: Tick) -> Plan {
        let mut resumed = false;
        if let Some((m0, w0)) = self.last {
            let dm = (t.mono - m0).max(0.0) as u64;
            let dw = t.wall.saturating_sub(w0);
            if dw > dm + SUSPEND_GAP_SECS {
                resumed = true;
                self.need_full = true;
            }
        }
        self.last = Some((t.mono, t.wall));
        if t.screensaver {
            self.in_saver = true;
            return Plan {
                refresh_feeds: false,
                redraw: Redraw::None,
                refresh_full: false,
                resumed,
            };
        }
        if std::mem::take(&mut self.in_saver) {
            self.need_full = true;
        }
        let refresh_feeds = match self.last_refresh {
            None => true,
            Some(r) => t.wall.saturating_sub(r) >= self.refresh_secs,
        };
        let other_full = self.need_full;
        if refresh_feeds {
            self.last_refresh = Some(t.wall);
            self.need_full = true;
        }
        let minute = t.wall / 60;
        let new_minute = self.last_minute != Some(minute);
        self.last_minute = Some(minute);
        let redraw = if std::mem::take(&mut self.need_full) {
            self.partials = 0;
            Redraw::Full
        } else if new_minute {
            if self.partials >= self.full_every {
                self.partials = 0;
                Redraw::Full
            } else {
                self.partials += 1;
                Redraw::Partial
            }
        } else {
            Redraw::None
        };
        Plan {
            refresh_feeds,
            redraw,
            refresh_full: redraw == Redraw::Full && refresh_feeds && !other_full,
            resumed,
        }
    }
}

/// Result of a power-key press on the away state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwayStep {
    /// New away state (feeds `Tick.screensaver`).
    pub away: bool,
    /// `flIntensity` to set.
    pub light: u8,
    /// Draw the away screen now (entering); leaving relies on the scheduler's single full redraw.
    pub draw_away: bool,
}

/// Power press: present → away (light 0, away screen); away → present (the selected `level`).
pub fn power_press(away: bool, level: u8) -> AwayStep {
    if away {
        AwayStep {
            away: false,
            light: level,
            draw_away: false,
        }
    } else {
        AwayStep {
            away: true,
            light: 0,
            draw_away: true,
        }
    }
}

/// Page-turn waveform cadence: every `every`-th turn is a full `nav` refresh, the rest `page_turn`.
#[derive(Debug)]
pub struct Turns {
    every: u32,
    n: u32,
}

impl Turns {
    pub fn new(every: u32) -> Turns {
        Turns {
            every: every.max(1),
            n: 0,
        }
    }

    /// Count one page turn; true when this one is the full.
    pub fn turn(&mut self) -> bool {
        self.n += 1;
        if self.n >= self.every {
            self.n = 0;
            true
        } else {
            false
        }
    }

    /// A full nav redraw happened anyway (view change): restart the count.
    pub fn reset(&mut self) {
        self.n = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Clock {
        mono: f64,
        wall: u64,
        saver: bool,
    }
    impl Clock {
        fn adv(&mut self, s: SchedulerRef<'_>, secs: u64) -> Vec<Plan> {
            let mut out = vec![];
            for _ in 0..secs {
                self.mono += 1.0;
                self.wall += 1;
                out.push(s.0.tick(self.t()));
            }
            out
        }
        fn t(&self) -> Tick {
            Tick {
                mono: self.mono,
                wall: self.wall,
                screensaver: self.saver,
            }
        }
    }
    struct SchedulerRef<'a>(&'a mut Scheduler);

    fn count(p: &[Plan], r: Redraw) -> usize {
        p.iter().filter(|p| p.redraw == r).count()
    }

    fn start() -> (Scheduler, Clock) {
        let mut s = Scheduler::new(1800, 10);
        let c = Clock {
            mono: 0.0,
            wall: 1_794_484_800, // minute boundary
            saver: false,
        };
        let p = s.tick(c.t());
        assert_eq!(p.redraw, Redraw::Full);
        assert!(p.refresh_feeds);
        (s, c)
    }

    #[test]
    fn minute_partials_and_full_every_n() {
        let (mut s, mut c) = start();
        let p = c.adv(SchedulerRef(&mut s), 60 * 11);
        assert_eq!(count(&p, Redraw::Partial), 10);
        assert_eq!(count(&p, Redraw::Full), 1);
        assert_eq!(p[60 * 11 - 1].redraw, Redraw::Full, "11th minute is GC16");
        assert_eq!(p[59].redraw, Redraw::Partial);
        assert_eq!(p[58].redraw, Redraw::None);
    }

    #[test]
    fn screen_change_forces_full_and_resets_count() {
        let (mut s, mut c) = start();
        c.adv(SchedulerRef(&mut s), 60 * 5);
        s.screen_changed();
        let p = c.adv(SchedulerRef(&mut s), 1);
        assert_eq!(p[0].redraw, Redraw::Full);
        let p = c.adv(SchedulerRef(&mut s), 60 * 10);
        assert_eq!(
            count(&p, Redraw::Full),
            0,
            "count restarted after the change"
        );
    }

    #[test]
    fn feed_refresh_every_30_min() {
        let (mut s, mut c) = start();
        let p = c.adv(SchedulerRef(&mut s), 3600);
        let r: Vec<usize> = (0..p.len()).filter(|&i| p[i].refresh_feeds).collect();
        assert_eq!(r, [1799, 3599]);
        assert_eq!(p[1799].redraw, Redraw::Full);
    }

    #[test]
    fn screensaver_skips_then_single_full() {
        let (mut s, mut c) = start();
        c.saver = true;
        let p = c.adv(SchedulerRef(&mut s), 600);
        assert!(p
            .iter()
            .all(|p| p.redraw == Redraw::None && !p.refresh_feeds));
        c.saver = false;
        let p = c.adv(SchedulerRef(&mut s), 30);
        assert_eq!(count(&p, Redraw::Full), 1);
        assert_eq!(p[0].redraw, Redraw::Full);
    }

    #[test]
    fn suspend_gap_forces_redraw() {
        let (mut s, mut c) = start();
        c.adv(SchedulerRef(&mut s), 10);
        c.wall += 600; // wall jumps, monotonic did not
        let p = s.tick(c.t());
        assert!(p.resumed);
        assert_eq!(p.redraw, Redraw::Full);
        // a 30 s jitter is not a suspend
        c.wall += 30;
        assert!(!s.tick(c.t()).resumed);
    }

    #[test]
    fn away_toggle_drives_screensaver_path() {
        let (mut s, mut c) = start();
        let a = power_press(false, 4);
        assert_eq!(
            a,
            AwayStep {
                away: true,
                light: 0,
                draw_away: true
            }
        );
        c.saver = a.away;
        let p = c.adv(SchedulerRef(&mut s), 3600 * 2);
        assert!(p
            .iter()
            .all(|p| p.redraw == Redraw::None && !p.refresh_feeds));
        let b = power_press(a.away, 4);
        assert_eq!(
            b,
            AwayStep {
                away: false,
                light: 4,
                draw_away: false
            }
        );
        c.saver = b.away;
        let p = c.adv(SchedulerRef(&mut s), 30);
        assert_eq!(count(&p, Redraw::Full), 1, "one full redraw on return");
        assert_eq!(p[0].redraw, Redraw::Full);
    }

    #[test]
    fn refresh_full_cause_only_for_refresh_start() {
        let (mut s, mut c) = start();
        assert!(!s.tick(c.t()).refresh_full, "first tick has another cause");
        // Periodic refresh start: the only cause.
        let p = c.adv(SchedulerRef(&mut s), 1800);
        assert_eq!(p[1799].redraw, Redraw::Full);
        assert!(p[1799].refresh_full);
        assert!(p.iter().all(|p| !p.refresh_full || p.refresh_feeds));
        // Refresh start together with a screen change: GC16 wins.
        c.adv(SchedulerRef(&mut s), 1799);
        s.screen_changed();
        let p = c.adv(SchedulerRef(&mut s), 1);
        assert!(p[0].refresh_feeds && p[0].redraw == Redraw::Full && !p[0].refresh_full);
        // Periodic clock full (no refresh) is not the refresh cause.
        let p = c.adv(SchedulerRef(&mut s), 60 * 11);
        assert_eq!(count(&p, Redraw::Full), 1);
        assert!(p.iter().all(|p| !p.refresh_full));
        // Suspend gap and away exit are not refresh causes.
        c.mono += 1.0;
        c.wall += 600;
        let p = s.tick(c.t());
        assert!(p.resumed && p.redraw == Redraw::Full && !p.refresh_full);
        c.saver = true;
        c.adv(SchedulerRef(&mut s), 5);
        c.saver = false;
        let p = c.adv(SchedulerRef(&mut s), 1);
        assert_eq!(p[0].redraw, Redraw::Full);
        assert!(!p[0].refresh_full);
    }

    #[test]
    fn page_turn_cadence() {
        let mut t = Turns::new(3);
        let v: Vec<bool> = (0..7).map(|_| t.turn()).collect();
        assert_eq!(v, [false, false, true, false, false, true, false]);
        t.reset();
        assert!(!t.turn());
        let mut one = Turns::new(0);
        assert!(
            one.turn() && one.turn(),
            "every 0 clamps to every turn full"
        );
    }

    #[test]
    fn drawn_full_clears_pending_full() {
        let (mut s, mut c) = start();
        s.screen_changed();
        s.drawn_full();
        let p = c.adv(SchedulerRef(&mut s), 1);
        assert_eq!(p[0].redraw, Redraw::None);
    }
}
