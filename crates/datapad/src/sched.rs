//! Pure redraw / refresh scheduler, driven by a clock the caller supplies (fake in tests), and the one
//! redraw policy that maps every redraw cause to its waveform and update mode.

use screen::{UpdateMode, Waveform};

use crate::config::{NavMode, Waveforms};
use crate::logf;

pub const SUSPEND_GAP_SECS: u64 = 60;

/// Why the scheduler wants a redraw this tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// The session's first tick.
    Start,
    /// [`Scheduler::screen_changed`] (navigation, new feed data, away exit by power press).
    ScreenChanged,
    /// The first tick after the away pause.
    AwayExit,
    /// Wall clock jumped past monotonic (the device slept).
    SuspendGap,
    /// Only this tick's feed refresh start (the nav policy applies).
    RefreshStart,
    /// A new minute (clock partial, or the every-Nth GC16 full).
    Minute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub refresh_feeds: bool,
    /// The redraw cause, if a redraw is due.
    pub due: Option<Due>,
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
    last: Option<(f64, u64)>,
    last_minute: Option<u64>,
    last_refresh: Option<u64>,
    in_saver: bool,
    /// A GC16 full is pending, for this (first) cause.
    pending: Option<Due>,
}

impl Scheduler {
    pub fn new(refresh_secs: u64) -> Scheduler {
        Scheduler {
            refresh_secs,
            last: None,
            last_minute: None,
            last_refresh: None,
            in_saver: false,
            pending: Some(Due::Start),
        }
    }

    /// A Settings change of the feed interval: measured from the last refresh, it applies to the
    /// next due check (nothing is refreshed at once).
    pub fn set_refresh_secs(&mut self, refresh_secs: u64) {
        self.refresh_secs = refresh_secs;
    }

    /// Seconds since the last refresh start (scheduled, manual or power-triggered), `None` before the first.
    pub fn refresh_age(&self, wall: u64) -> Option<u64> {
        self.last_refresh.map(|r| wall.saturating_sub(r))
    }

    fn pend(&mut self, due: Due) {
        self.pending.get_or_insert(due);
    }

    /// The screen changed (navigation, new feed data): next tick draws GC16 full.
    pub fn screen_changed(&mut self) {
        self.pend(Due::ScreenChanged);
    }

    /// A feed refresh ran (successful or not) at `wall`; on-demand refreshes reset the cadence too.
    pub fn refreshed(&mut self, wall: u64) {
        self.last_refresh = Some(wall);
    }

    /// The caller drew the whole screen itself (a tap-driven view change): no pending full. The
    /// caller also restarts the minute count ([`RedrawPolicy::drawn_full`]).
    pub fn drawn_full(&mut self) {
        self.pending = None;
    }

    pub fn tick(&mut self, t: Tick) -> Plan {
        let mut resumed = false;
        if let Some((m0, w0)) = self.last {
            let dm = (t.mono - m0).max(0.0) as u64;
            let dw = t.wall.saturating_sub(w0);
            if dw > dm + SUSPEND_GAP_SECS {
                resumed = true;
                self.pend(Due::SuspendGap);
            }
        }
        self.last = Some((t.mono, t.wall));
        if t.screensaver {
            self.in_saver = true;
            return Plan {
                refresh_feeds: false,
                due: None,
                resumed,
            };
        }
        if std::mem::take(&mut self.in_saver) {
            self.pend(Due::AwayExit);
        }
        let refresh_feeds = match self.last_refresh {
            None => true,
            Some(r) => t.wall.saturating_sub(r) >= self.refresh_secs,
        };
        if refresh_feeds {
            self.last_refresh = Some(t.wall);
        }
        let minute = t.wall / 60;
        let new_minute = self.last_minute != Some(minute);
        self.last_minute = Some(minute);
        let due = match self.pending.take() {
            Some(d) => Some(d),
            None if refresh_feeds => Some(Due::RefreshStart),
            None if new_minute => Some(Due::Minute),
            None => None,
        };
        Plan {
            refresh_feeds,
            due,
            resumed,
        }
    }
}

/// Waveform and mode of a whole-frame redraw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    /// The nav decision ([`RedrawPolicy::nav`]), resolved and logged when drawn.
    Nav,
    Fixed(Waveform, UpdateMode),
}

/// The one redraw policy: owns the nav, page-turn and minute cadences and maps every redraw cause
/// to its waveform and update mode.
#[derive(Debug)]
pub struct RedrawPolicy {
    wf: Waveforms,
    /// Minute partials: GC16 full after this many.
    minute_every: u32,
    minutes: u32,
    turns: u32,
    navs: u32,
}

impl RedrawPolicy {
    pub fn new(wf: Waveforms, full_refresh_every: u32) -> RedrawPolicy {
        RedrawPolicy {
            wf,
            minute_every: full_refresh_every.max(1),
            minutes: 0,
            turns: 0,
            navs: 0,
        }
    }

    /// The next nav redraw (view change, refresh landed, item open, refresh start), logged so
    /// device observations match the log. Under `partial`, every `nav_full_every`-th is GC16 full.
    pub fn nav(&mut self) -> (Waveform, UpdateMode) {
        let r = if self.wf.nav_mode == NavMode::Full {
            (self.wf.nav, UpdateMode::Full)
        } else {
            self.navs += 1;
            if self.navs >= self.wf.nav_full_every.max(1) {
                self.navs = 0;
                (Waveform::Gc16, UpdateMode::Full)
            } else {
                (self.wf.nav, UpdateMode::Partial)
            }
        };
        match r.1 {
            UpdateMode::Full => logf!("nav redraw: full {:?}", r.0),
            UpdateMode::Partial => logf!("nav redraw: partial {:?}", r.0),
        }
        r
    }

    /// One page turn: every `page_full_every`-th is a full `nav` refresh (never the nav cadence),
    /// the rest `page_turn` partials.
    pub fn page_turn(&mut self) -> Wave {
        self.turns += 1;
        if self.turns >= self.wf.page_full_every.max(1) {
            self.turns = 0;
            Wave::Fixed(self.wf.nav, UpdateMode::Full)
        } else {
            Wave::Fixed(self.wf.page_turn, UpdateMode::Partial)
        }
    }

    /// Showing or hiding the reader controls: a `page_turn` partial (the quick no-flash page
    /// waveform, never a full-flash) over only the pixels that changed; it neither counts toward
    /// nor resets the page-turn cadence.
    pub fn overlay(&self) -> (Waveform, UpdateMode) {
        (self.wf.page_turn, UpdateMode::Partial)
    }

    /// A view change (a full nav redraw happens anyway): restart the page-turn count.
    pub fn view_changed(&mut self) {
        self.turns = 0;
    }

    /// Rotation: GC16 full, and the page-turn count restarts.
    pub fn rotate(&mut self) -> Wave {
        self.turns = 0;
        Wave::Fixed(Waveform::Gc16, UpdateMode::Full)
    }

    /// The away screen and the first paint.
    pub fn away(&self) -> (Waveform, UpdateMode) {
        (Waveform::Gc16, UpdateMode::Full)
    }

    /// The whole screen was drawn by a handler: the minute partial count starts over.
    pub fn drawn_full(&mut self) {
        self.minutes = 0;
    }

    /// A scheduler redraw: its wave, and whether it covers only the frame's dynamic rects.
    pub fn due(&mut self, due: Due) -> (Wave, bool) {
        match due {
            Due::Minute if self.minutes < self.minute_every => {
                self.minutes += 1;
                (Wave::Fixed(self.wf.clock, UpdateMode::Partial), true)
            }
            Due::RefreshStart => {
                self.minutes = 0;
                (Wave::Nav, false)
            }
            _ => {
                self.minutes = 0;
                (Wave::Fixed(Waveform::Gc16, UpdateMode::Full), false)
            }
        }
    }

    /// The touch-down highlight flash (always a partial).
    pub fn highlight(&self) -> Waveform {
        self.wf.highlight
    }

    /// Clearing a highlight no redraw replaced: a `page_turn` partial of its rect.
    pub fn highlight_clear(&self) -> (Waveform, UpdateMode) {
        (self.wf.page_turn, UpdateMode::Partial)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    /// The scheduler plus the policy's minute cadence, reported in the pre-policy shape so the
    /// cadence tests keep their meaning.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Redraw {
        None,
        Partial,
        Full,
    }

    #[derive(Clone, Copy, Debug)]
    struct Plan {
        refresh_feeds: bool,
        redraw: Redraw,
        /// The full was caused only by the refresh start (nav policy applies).
        refresh_full: bool,
        resumed: bool,
    }

    #[test]
    fn refresh_age_follows_refreshed_and_the_first_tick() {
        let mut s = super::Scheduler::new(1800);
        assert_eq!(s.refresh_age(100), None);
        s.refreshed(1000);
        assert_eq!(s.refresh_age(1050), Some(50));
        assert_eq!(s.refresh_age(900), Some(0), "never negative");
    }

    #[test]
    fn powered_interval_switches_both_ways_from_the_last_refresh() {
        let at = |wall: u64| Tick {
            mono: wall as f64,
            wall,
            screensaver: false,
        };
        let mut s = super::Scheduler::new(1800);
        assert!(s.tick(at(1000)).refresh_feeds);
        s.set_refresh_secs(300);
        assert!(!s.tick(at(1299)).refresh_feeds);
        assert!(s.tick(at(1300)).refresh_feeds, "5 min after the last");
        s.set_refresh_secs(1800);
        assert!(!s.tick(at(1600)).refresh_feeds);
        assert!(s.tick(at(3100)).refresh_feeds);
    }

    #[test]
    fn refresh_interval_change_applies_to_the_next_due_check() {
        let at = |wall: u64| Tick {
            mono: wall as f64,
            wall,
            screensaver: false,
        };
        let mut s = super::Scheduler::new(1800);
        assert!(s.tick(at(1000)).refresh_feeds, "first tick refreshes");
        assert!(
            !s.tick(at(2000)).refresh_feeds,
            "1000 s into a 1800 s interval"
        );
        s.set_refresh_secs(900);
        assert!(s.tick(at(2001)).refresh_feeds, "1001 s >= 900 s");
    }

    struct Scheduler {
        s: super::Scheduler,
        p: RedrawPolicy,
    }

    impl Scheduler {
        fn new(refresh_secs: u64, full_every: u32) -> Scheduler {
            Scheduler {
                s: super::Scheduler::new(refresh_secs),
                p: RedrawPolicy::new(Config::default().waveforms, full_every),
            }
        }
        fn tick(&mut self, t: Tick) -> Plan {
            let plan = self.s.tick(t);
            let redraw = match plan.due.map(|d| self.p.due(d)) {
                None => Redraw::None,
                Some((_, true)) => Redraw::Partial,
                Some((_, false)) => Redraw::Full,
            };
            Plan {
                refresh_feeds: plan.refresh_feeds,
                redraw,
                refresh_full: plan.due == Some(Due::RefreshStart),
                resumed: plan.resumed,
            }
        }
        fn screen_changed(&mut self) {
            self.s.screen_changed();
        }
        fn drawn_full(&mut self) {
            self.s.drawn_full();
            self.p.drawn_full();
        }
    }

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

    fn policy(json: &str, every: u32) -> RedrawPolicy {
        let (c, e) = Config::parse(json);
        assert_eq!((e, c.warnings.len()), (None, 0));
        RedrawPolicy::new(c.waveforms, every)
    }

    fn resolve(p: &mut RedrawPolicy, w: Wave) -> (Waveform, UpdateMode) {
        match w {
            Wave::Nav => p.nav(),
            Wave::Fixed(w, m) => (w, m),
        }
    }

    #[test]
    fn page_turn_cadence() {
        let mut p = policy(r#"{"waveforms":{"page_full_every":3}}"#, 10);
        let full =
            |p: &mut RedrawPolicy| p.page_turn() == Wave::Fixed(Waveform::Reagl, UpdateMode::Full);
        let v: Vec<bool> = (0..7).map(|_| full(&mut p)).collect();
        assert_eq!(v, [false, false, true, false, false, true, false]);
        p.view_changed();
        assert!(!full(&mut p));
        let _ = p.rotate();
        assert!(
            !full(&mut p) && !full(&mut p) && full(&mut p),
            "rotate restarts the count"
        );
        let mut one = policy(r#"{"waveforms":{"page_full_every":0}}"#, 10);
        assert!(
            full(&mut one) && full(&mut one),
            "every 0 clamps to every turn full"
        );
    }

    #[test]
    fn nav_policy_sequences() {
        let mut p = policy(r#"{"waveforms":{"nav_mode":"full"}}"#, 10);
        for _ in 0..7 {
            assert_eq!(p.nav(), (Waveform::Reagl, UpdateMode::Full));
        }
        let mut p = policy(
            r#"{"waveforms":{"nav_mode":"partial","nav_full_every":3}}"#,
            10,
        );
        let part = (Waveform::Reagl, UpdateMode::Partial);
        let full = (Waveform::Gc16, UpdateMode::Full);
        let got: Vec<_> = (0..7).map(|_| p.nav()).collect();
        assert_eq!(got, vec![part, part, full, part, part, full, part]);
    }

    /// Pins the device-visible `(Waveform, UpdateMode)` sequence per redraw kind, for the default
    /// config and `nav_mode: "full"` — taken from the pre-policy code (`eee69c9`).
    #[test]
    fn redraw_policy_table() {
        use UpdateMode::{Full as F, Partial as P};
        use Waveform::{Du, Gc16, Reagl};
        type Seq = Vec<(Waveform, UpdateMode)>;
        let run = |json: &str| -> [Seq; 6] {
            let fresh = || policy(json, 10);
            let mut p = fresh();
            let nav = (0..7).map(|_| resolve(&mut p, Wave::Nav)).collect();
            let mut p = fresh();
            let turns = (0..7)
                .map(|_| {
                    let w = p.page_turn();
                    resolve(&mut p, w)
                })
                .collect();
            let mut p = fresh();
            let minutes = (0..11)
                .map(|_| {
                    let (w, dynamic) = p.due(Due::Minute);
                    assert_eq!(dynamic, matches!(w, Wave::Fixed(_, P)));
                    resolve(&mut p, w)
                })
                .collect();
            let mut p = fresh();
            let others = [
                Due::Start,
                Due::ScreenChanged,
                Due::AwayExit,
                Due::SuspendGap,
            ]
            .map(|d| {
                let (w, dynamic) = p.due(d);
                assert!(!dynamic);
                resolve(&mut p, w)
            })
            .to_vec();
            let mut p = fresh();
            let (w, dynamic) = p.due(Due::RefreshStart);
            assert!(!dynamic);
            let refresh = vec![resolve(&mut p, w)];
            let mut p = fresh();
            let r = p.rotate();
            let rotate = vec![resolve(&mut p, r), p.away()];
            [nav, turns, minutes, others, refresh, rotate]
        };
        let turns = vec![
            (Reagl, P),
            (Reagl, P),
            (Reagl, P),
            (Reagl, P),
            (Reagl, P),
            (Reagl, F),
            (Reagl, P),
        ];
        let mut minutes = vec![(Du, P); 10];
        minutes.push((Gc16, F));
        let gc = vec![(Gc16, F); 4];
        let rotate = vec![(Gc16, F), (Gc16, F)];
        let mut nav = vec![(Reagl, P); 5];
        nav.extend([(Gc16, F), (Reagl, P)]);
        assert_eq!(
            run("{}"),
            [
                nav,
                turns.clone(),
                minutes.clone(),
                gc.clone(),
                vec![(Reagl, P)],
                rotate.clone()
            ]
        );
        assert_eq!(
            run(r#"{"waveforms":{"nav_mode":"full"}}"#),
            [
                vec![(Reagl, F); 7],
                turns,
                minutes,
                gc,
                vec![(Reagl, F)],
                rotate
            ]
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
