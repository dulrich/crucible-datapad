//! The periodic tick, power events and the refresh start.

use crate::away;
use crate::clock;
use crate::config::AwayMode;
use crate::logf;
use crate::net::Job;
use crate::sched::{Tick, Wave};
use crate::session::{Draw, NetCmd, Req, Session};
use crate::view::View;
use std::time::Instant;

/// How often the open section's images are re-read while some are missing (wall seconds).
const IMAGE_RECHECK_SECS: u64 = 5;

/// The scheduler's refresh interval while a charger is present.
pub const POWERED_REFRESH_SECS: u64 = 300;

/// A plug, or Home onto the dashboard on power, refreshes only when the last refresh is older than this.
pub const HOME_REFRESH_AGE_SECS: u64 = 120;

/// What kind of draw finished, for [`Session::drawn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drawn {
    /// The away screen; `by_press`: a power press caused it (not the idle timer).
    Away { by_press: bool },
    /// A whole-frame or overlay draw outside the scheduler's tick.
    Whole,
    /// The scheduler tick's whole-frame draw (where the away-exit redraw lands).
    Tick,
}

impl Session {
    /// Queue a Refresh on the worker and show busy at once (partials of the busy rects only; `busy_partial`
    /// false = none requested, the caller draws the whole dashboard).
    pub(super) fn start_refresh(&mut self, req: &mut Req, busy_partial: bool) {
        req.net.push(NetCmd::Job(Job::Refresh));
        if self.busy {
            return;
        }
        self.busy = true;
        if busy_partial && matches!(self.view, View::Dashboard) {
            req.draws.push(Draw::Busy);
        }
    }

    /// The one power-quiet stamper: a draw of kind `what` finished at `at`. Only a power press's
    /// draw stamps `power_quiet`: the away screen when a press drew it (the idle timer's never
    /// does, or the first wake press, made during that draw, would be dropped as stale), and every
    /// whole-frame draw of an away-exit run up to and including the tick, which ends the run.
    pub fn drawn(&mut self, what: Drawn, at: Instant) {
        match what {
            Drawn::Away { by_press } => {
                if by_press {
                    self.power_quiet = Some(at);
                }
            }
            Drawn::Whole | Drawn::Tick => {
                if self.power_run {
                    self.power_quiet = Some(at);
                    self.power_run = !matches!(what, Drawn::Tick);
                }
            }
        }
    }

    /// A power-key press: toggle away (light, prefetch) and draw the away screen on entry.
    pub fn on_power(&mut self, now: u64) -> Req {
        self.toggle_away(now, true)
    }

    /// The one away toggle, for a power press and for the idle timer (entering): light, prefetch drop,
    /// away content and `power_run` bookkeeping cannot drift between them. `by_press` is the cause of
    /// the away draw (see [`Session::drawn`]).
    fn toggle_away(&mut self, now: u64, by_press: bool) -> Req {
        let mut req = Req::default();
        let step = self.light.power(self.fx.as_mut());
        if self.light.away() {
            req.net.push(NetCmd::DropPrefetch);
        }
        if step.draw_away {
            self.power_run = false;
            let mode = self.effective_mode();
            let sel = away::load_content(
                mode,
                &self.cache,
                self.orientation,
                self.away_next,
                &self.rotation,
                self.prefs.quote_size(),
                &self.prefs.quote_sets(),
                &self.fonts,
            );
            let content = sel.content;
            if mode != AwayMode::None {
                self.rotation = sel.rotation;
                self.away_next = self.away_next.wrapping_add(1);
                self.persist();
            }
            req.draws.push(Draw::Away {
                hhmm: clock::hhmm(&clock::local(now)),
                content,
                by_press,
            });
        } else {
            // A wake always returns to the reader with the controls hidden.
            self.controls = false;
            // The scheduler's first tick out of the pause is the single full redraw.
            self.sched.screen_changed();
            self.power_run = true;
        }
        self.sync_browse(&mut req);
        req
    }

    /// Auto-away minutes in force (`0` = off).
    pub fn auto_away_min(&self) -> u8 {
        self.prefs.auto_away_min(&self.cfg)
    }

    /// A touch or power press at monotonic `mono` seconds: the idle clock restarts.
    pub fn note_input(&mut self, mono: f64) {
        self.last_input = self.last_input.max(mono);
    }

    /// Whether the idle timer should enter away at `mono`: on battery, not away, the power-key reader
    /// live (the only way back), the timer on and idle for at least the timeout.
    fn auto_away_due(&self, mono: f64) -> bool {
        let min = self.auto_away_min();
        !self.powered
            && !self.light.away()
            && self.power_key_live
            && min > 0
            && mono - self.last_input >= f64::from(min) * 60.0
    }

    /// The scheduler's refresh interval: 5 minutes on power, else the Settings interval. Scheduler only:
    /// [`Session::refresh_secs`] also feeds cache staleness and the Settings choice.
    pub fn sched_refresh_secs(&self) -> u64 {
        if self.powered {
            POWERED_REFRESH_SECS
        } else {
            self.refresh_secs()
        }
    }

    /// The session's power source at start (before the first tick): no refresh, the first tick does it.
    pub fn seed_power(&mut self, powered: bool, mono: f64) {
        self.powered = powered;
        self.last_input = mono;
        self.sched.set_refresh_secs(self.sched_refresh_secs());
    }

    /// A refresh trigger of the power logic (plug, Home): the manual Refresh rule (`start_refresh`, then the
    /// scheduler's last-refresh time moves), so that time is the single refresh age. Nothing starts while
    /// one is in flight.
    fn power_refresh(&mut self, now: u64, req: &mut Req, busy_partial: bool) {
        if self.busy {
            return;
        }
        self.start_refresh(req, busy_partial);
        self.sched.refreshed(now);
    }

    /// A charger edge: switch the scheduler cadence; a plug refreshes (while away: remembered for the first
    /// active tick), an unplug forgets that and restarts the idle clock from now. Leaving away stays the
    /// power key's, and a plug never enters away.
    pub fn on_power_source(&mut self, present: bool, now: u64, mono: f64) -> Req {
        let mut req = Req::default();
        if present == self.powered {
            return req;
        }
        self.powered = present;
        self.sched.set_refresh_secs(self.sched_refresh_secs());
        if !present {
            self.plug_pending = false;
            self.last_input = mono;
        } else if self.light.away() {
            self.plug_pending = true;
        } else {
            self.stale_power_refresh(now, &mut req, true);
        }
        req
    }

    /// The view just became the dashboard from a Home target: on power, refresh when the last refresh is
    /// older than [`HOME_REFRESH_AGE_SECS`]. `whole_coming`: the whole dashboard is redrawn anyway, so no Busy partial is requested.
    pub(super) fn home_landed(&mut self, now: u64, req: &mut Req, whole_coming: bool) {
        if self.powered {
            self.stale_power_refresh(now, req, !whole_coming);
        }
    }

    /// A power-logic refresh (plug, Home) only when the last refresh is older than
    /// [`HOME_REFRESH_AGE_SECS`] or there was none yet: a replug or a Home right after a refresh starts none.
    fn stale_power_refresh(&mut self, now: u64, req: &mut Req, busy_partial: bool) {
        let stale = self
            .sched
            .refresh_age(now)
            .is_none_or(|a| a > HOME_REFRESH_AGE_SECS);
        if stale {
            self.power_refresh(now, req, busy_partial);
        }
    }

    /// A scheduler tick: battery and refresh start when due, then the tick's redraw.
    pub fn on_tick(&mut self, now: u64, mono: f64) -> Req {
        let mut req = Req::default();
        if self.auto_away_due(mono) {
            logf!(
                "auto-away: idle {:.0} s on battery, entering away",
                mono - self.last_input
            );
            // Away is on from here: the scheduler tick below pauses, the away draw is the whole redraw.
            return self.toggle_away(now, false);
        }
        if self.plug_pending && !self.light.away() {
            // A plug seen while away: its refresh runs on the first active tick, if still powered and stale.
            self.plug_pending = false;
            if self.powered {
                self.stale_power_refresh(now, &mut req, true);
            }
        }
        let plan = self.sched.tick(Tick {
            mono,
            wall: now,
            screensaver: self.light.away(),
        });
        if plan.resumed {
            logf!("suspend gap detected; full redraw");
        }
        if plan.refresh_feeds {
            // The status line shows the last known level; the fresh read lands as an `FxDone`.
            self.request_battery();
            self.start_refresh(&mut req, true);
        }
        if let Some(due) = plan.due {
            let (wave, dynamic) = self.policy.due(due);
            req.draws.push(Draw::Tick { wave, dynamic });
        }
        // Images of the open section land on disk without an event: re-read them now and then.
        if !self.light.away()
            && matches!(self.view, View::Book { .. })
            && now.saturating_sub(self.last_img_check) >= IMAGE_RECHECK_SECS
        {
            self.last_img_check = now;
            if self.refresh_images() {
                req.draws.push(Draw::Whole {
                    wave: Wave::Nav,
                    turned: false,
                    prefetch_index: false,
                });
            }
        }
        req
    }
}

#[cfg(test)]
mod tests {
    use crate::net::{Job, NetDone};
    use crate::sched::Wave;
    use crate::session::testkit::*;
    use crate::session::{Draw, Drawn, NetCmd};
    use crate::sysops::tests::Fake;
    use crate::view::is_stale;
    use std::time::Instant;
    use ui::{CardId, Target};

    #[test]
    fn refresh_start_and_completion() {
        let mut t = session("refresh");
        let s = &mut t.s;
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!(r.net, [NetCmd::Job(Job::Refresh)]);
        assert_eq!(r.draws, [Draw::Busy]);
        assert!(s.busy);
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!((r.net, r.draws), (vec![NetCmd::Job(Job::Refresh)], vec![]));
        let r = s.on_net(NetDone::Refreshed(Err(
            feeds::wifi::WifiError::OtaNotBlocked(vec!["ota".into()]),
        )));
        assert!(!s.busy);
        assert_eq!(s.wifi_note, "refused");
        assert_eq!(r.net, [NetCmd::Job(Job::Prefetch(vec![]))]);
        assert_eq!(
            r.draws,
            [Draw::Whole {
                wave: Wave::Nav,
                turned: false,
                prefetch_index: false
            }]
        );
    }

    #[test]
    fn away_power_and_card_refresh() {
        let mut t = session("away");
        let s = &mut t.s;
        let r = s.on_power(0);
        assert_eq!(r.net, [NetCmd::DropPrefetch]);
        assert!(matches!(r.draws.as_slice(), [Draw::Away { .. }]));
        let r = s.on_net(NetDone::Refreshed(Ok(())));
        assert!(r.draws.is_empty(), "no redraw while away");
        let r = s.on_power(0);
        assert!(r.net.is_empty() && r.draws.is_empty());
        // Empty cache: the weather card is not fresh, so a tap refreshes.
        assert!(s.card_needs_refresh(&CardId::Weather, 0));
        assert!(!s.card_needs_refresh(&CardId::Clock, 0));
    }

    #[test]
    fn post_resume_press_is_fresh_and_exits_away_once() {
        use crate::suspend::{Idle, Suspender, AWAY_GRACE, DRIVER_MARGIN};
        const IDLE: Idle = Idle {
            quiet: true,
            net: true,
            light: true,
            display: true,
        };
        use crate::view::is_stale;
        let mut t = session("resume");
        let s = &mut t.s;
        s.ops = Box::new(Fake {
            values: vec![("wirelessEnable", "0")],
            ..Fake::default()
        });
        s.on_power(0);
        s.power_quiet = Some(Instant::now()); // the away draw, as `apply` sets it
        let mut z = Suspender::new(true);
        let t0 = Instant::now();
        z.track(s.light.away(), t0, 0, s.battery);
        // The driver reads unloaded: seen once, then asleep after the teardown margin.
        let seen = t0 + AWAY_GRACE;
        assert!(!z.step(s.ops.as_mut(), IDLE, seen, &|| 0, &|| {}));
        assert!(z.step(s.ops.as_mut(), IDLE, seen + DRIVER_MARGIN, &|| 0, &|| {}));
        let press = Instant::now();
        assert!(!is_stale(s.power_quiet, press), "the wake press is fresh");
        s.on_power(0);
        assert!(!s.light.away(), "one press exits away");
        z.track(s.light.away(), press, 0, s.battery);
        assert!(!z.step(s.ops.as_mut(), IDLE, press + AWAY_GRACE, &|| 0, &|| {}));
    }

    #[test]
    fn press_during_a_refresh_result_redraw_is_honored_once() {
        let mut t = session("honor");
        let s = &mut t.s;
        let press = Instant::now();
        let r = s.on_net(NetDone::Refreshed(Ok(())));
        assert!(matches!(r.draws.as_slice(), [Draw::Whole { .. }]));
        s.drawn(Drawn::Whole, Instant::now());
        s.drawn(Drawn::Tick, Instant::now());
        assert!(!is_stale(s.power_quiet, press), "not a power-caused redraw");
        s.on_power(0);
        assert!(s.light.away(), "one toggle");
    }

    #[test]
    fn presses_queued_during_power_caused_redraws_are_dropped() {
        let mut t = session("drop");
        let s = &mut t.s;
        // Away entry: the away draw stamps.
        let before = Instant::now();
        s.on_power(0);
        assert!(s.light.away());
        s.drawn(Drawn::Away { by_press: true }, Instant::now());
        assert!(is_stale(s.power_quiet, before));
        // Away exit: the redraw is a later tick; a refresh result may be drawn first.
        s.power_quiet = None;
        s.on_power(0);
        assert!(!s.light.away());
        let queued = Instant::now();
        s.drawn(Drawn::Whole, Instant::now()); // refresh result applied before the tick
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the result redraw"
        );
        let queued = Instant::now();
        s.drawn(Drawn::Tick, Instant::now()); // the exit redraw itself
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the exit redraw"
        );
        // The run is over: later redraws no longer stamp.
        let stamp = s.power_quiet;
        s.drawn(Drawn::Tick, Instant::now());
        assert_eq!(s.power_quiet, stamp);
    }

    #[test]
    fn tap_touched_before_the_wake_tick_is_dropped_and_power_debounce_is_unchanged() {
        let mut t = session("stale-wake");
        let s = &mut t.s;
        s.on_power(0);
        assert!(s.light.away());
        let touched = Instant::now();
        s.on_power(0);
        assert!(!s.light.away());
        // The wake's whole tick, as `apply` stamps it.
        s.nav_quiet = Some(touched + std::time::Duration::from_millis(5));
        let quiet = s.power_quiet;
        let r = s.on_tap(Some(&Target::Settings), touched, 0, no_drain);
        assert_eq!(r, crate::session::Req::default(), "dropped");
        assert_eq!(s.power_quiet, quiet, "power debounce untouched");
        assert!(!matches!(s.view, crate::view::View::Settings { .. }));
        let r = s.on_tap(
            Some(&Target::Settings),
            touched + std::time::Duration::from_millis(10),
            0,
            no_drain,
        );
        assert!(!r.draws.is_empty(), "a fresh tap works");
    }

    // ---- power source, powered cadence, Home refresh, auto-away ----

    use crate::config::AwayMode;
    use crate::view::View;
    use ui::{QueueId, Setting};

    fn refreshes(r: &crate::session::Req) -> usize {
        r.net
            .iter()
            .filter(|c| **c == NetCmd::Job(Job::Refresh))
            .count()
    }

    /// A session past its first tick (refresh started at wall 1000, then completed), on battery.
    fn started(tag: &str) -> super::super::testkit::T {
        let mut t = session(tag);
        t.s.power_key_live = true;
        t.s.seed_power(false, 0.0);
        let r = t.s.on_tick(1000, 0.0);
        assert_eq!(refreshes(&r), 1, "first tick refreshes");
        t.s.busy = false;
        t
    }

    fn on_list(s: &mut crate::session::Session) {
        s.view = View::Index {
            queue: QueueId::Backlog,
            page: 0,
        };
    }

    #[test]
    fn powered_cadence_switches_both_ways_and_refresh_secs_is_unchanged() {
        let mut t = started("cadence");
        let s = &mut t.s;
        s.prefs.auto_away_min = Some(0); // the long battery wait below must not idle into away
        let base = s.refresh_secs();
        assert_eq!(
            s.sched_refresh_secs(),
            base,
            "battery: the Settings interval"
        );
        s.on_power_source(true, 1200, 200.0);
        s.busy = false;
        assert_eq!(s.sched_refresh_secs(), 300);
        assert_eq!(
            s.refresh_secs(),
            base,
            "staleness and Settings keep the real one"
        );
        assert_eq!(refreshes(&s.on_tick(1499, 499.0)), 0);
        assert_eq!(
            refreshes(&s.on_tick(1500, 500.0)),
            1,
            "5 min after the plug refresh"
        );
        s.busy = false;
        s.on_power_source(false, 1510, 510.0);
        assert_eq!(s.sched_refresh_secs(), base);
        assert_eq!(
            refreshes(&s.on_tick(1520, 520.0)),
            0,
            "back on the long interval"
        );
        assert_eq!(refreshes(&s.on_tick(1500 + base, 500.0 + base as f64)), 1);
    }

    #[test]
    fn settings_refresh_change_keeps_the_powered_interval() {
        let mut t = started("setref");
        let s = &mut t.s;
        s.on_power_source(true, 1000, 0.0);
        s.busy = false;
        s.on_tap(
            Some(&Target::Set(Setting::Refresh(60))),
            Instant::now(),
            1000,
            no_drain,
        );
        assert_eq!(s.refresh_secs(), 3600);
        assert_eq!(s.sched_refresh_secs(), 300);
        assert_eq!(
            refreshes(&s.on_tick(1300, 300.0)),
            1,
            "still 5 min on power"
        );
        s.busy = false;
        s.on_power_source(false, 1301, 301.0);
        assert_eq!(
            s.sched_refresh_secs(),
            3600,
            "the chosen interval on battery"
        );
    }

    #[test]
    fn seeded_power_applies_the_powered_cadence_at_start() {
        let mut t = session("seed");
        t.s.seed_power(true, 0.0);
        assert!(t.s.powered);
        assert_eq!(refreshes(&t.s.on_tick(1000, 0.0)), 1);
        t.s.busy = false;
        assert_eq!(refreshes(&t.s.on_tick(1300, 300.0)), 1);
    }

    #[test]
    fn plug_starts_a_refresh_once_and_moves_the_refresh_age() {
        let mut t = started("plug");
        let s = &mut t.s;
        let r = s.on_power_source(true, 1500, 500.0);
        assert_eq!(
            (r.net.clone(), r.draws.clone()),
            (vec![NetCmd::Job(Job::Refresh)], vec![Draw::Busy])
        );
        assert!(s.busy);
        assert_eq!(s.sched.refresh_age(1500), Some(0));
        // The same edge again changes nothing.
        let r = s.on_power_source(true, 1501, 501.0);
        assert_eq!((r.net, r.draws), (vec![], vec![]));
    }

    #[test]
    fn plug_while_a_refresh_is_in_flight_starts_none() {
        let mut t = started("inflight");
        let s = &mut t.s;
        s.busy = true;
        let r = s.on_power_source(true, 1500, 500.0);
        assert_eq!(refreshes(&r), 0);
    }

    #[test]
    fn plug_refresh_suppresses_an_immediate_home_refresh() {
        let mut t = started("plughome");
        let s = &mut t.s;
        s.on_power_source(true, 1500, 500.0);
        s.busy = false;
        on_list(s);
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 1560, no_drain);
        assert!(matches!(s.view, View::Dashboard));
        assert_eq!(refreshes(&r), 0, "60 s after the plug refresh");
    }

    #[test]
    fn home_from_a_list_refreshes_only_when_powered_and_older_than_120_s() {
        let mut t = started("homelist");
        let s = &mut t.s;
        s.on_power_source(true, 1000, 0.0);
        s.busy = false;
        // age exactly 120 s: no; 121 s: yes.
        on_list(s);
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 1120, no_drain);
        assert_eq!(refreshes(&r), 0, "120 s is not older than 120 s");
        on_list(s);
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 1121, no_drain);
        assert_eq!(r.net, [NetCmd::Job(Job::Refresh)]);
        assert!(s.busy);
        assert_eq!(s.sched.refresh_age(1121), Some(0));
        assert_eq!(
            r.draws,
            [whole(Wave::Nav, false)],
            "the whole dashboard redraw replaces the Busy partial"
        );
    }

    #[test]
    fn home_from_a_reader_refreshes_when_powered_and_stale() {
        let mut t = started("homeitem");
        let s = &mut t.s;
        s.on_power_source(true, 1000, 0.0);
        s.busy = false;
        open(s, "n1");
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 1121, no_drain);
        assert!(matches!(s.view, View::Dashboard));
        assert_eq!(r.net, [NetCmd::Job(Job::Refresh)]);
        open(s, "n1");
        s.busy = false;
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 1200, no_drain);
        assert_eq!(refreshes(&r), 0, "79 s after the Home refresh");
    }

    #[test]
    fn home_on_battery_and_other_back_actions_never_refresh() {
        let mut t = started("homebatt");
        let s = &mut t.s;
        on_list(s);
        let r = s.on_tap(Some(&Target::Home), Instant::now(), 9000, no_drain);
        assert_eq!(refreshes(&r), 0, "battery");
        s.on_power_source(true, 9000, 9000.0);
        s.busy = false;
        s.sched.refreshed(1000); // stale again
        on_list(s);
        let r = s.on_tap(Some(&Target::Back), Instant::now(), 9000, no_drain);
        assert!(matches!(s.view, View::Dashboard));
        assert_eq!(refreshes(&r), 0, "Back is not Home");
        open(s, "n2");
        let r = s.on_tap(Some(&Target::Back), Instant::now(), 9000, no_drain);
        assert_eq!(refreshes(&r), 0, "item Back to the dashboard is not Home");
    }

    #[test]
    fn plug_while_away_refreshes_on_the_first_tick_after_wake() {
        let mut t = started("plugaway");
        let s = &mut t.s;
        s.on_power(1005);
        assert!(s.light.away());
        let r = s.on_power_source(true, 1010, 10.0);
        assert_eq!(
            (r.net, r.draws),
            (vec![], vec![]),
            "a charger edge never refreshes while away"
        );
        assert!(s.light.away(), "a plug never leaves or enters away");
        assert_eq!(refreshes(&s.on_tick(1011, 11.0)), 0, "still away");
        s.on_power(1200); // the power key wakes
        assert!(!s.light.away());
        let r = s.on_tick(1201, 201.0);
        assert_eq!(refreshes(&r), 1);
        s.busy = false;
        assert_eq!(refreshes(&s.on_tick(1202, 202.0)), 0, "consumed once");
    }

    #[test]
    fn plug_while_away_skips_the_wake_refresh_when_fresh() {
        let mut t = started("plugawayfresh");
        let s = &mut t.s;
        s.on_power(1005);
        s.on_power_source(true, 1010, 10.0);
        s.on_power(1020);
        assert_eq!(
            refreshes(&s.on_tick(1021, 21.0)),
            0,
            "21 s after the last refresh"
        );
    }

    #[test]
    fn replug_right_after_a_refresh_starts_none() {
        let mut t = started("replug");
        let s = &mut t.s;
        assert_eq!(refreshes(&s.on_power_source(true, 1500, 500.0)), 1);
        s.busy = false;
        s.on_power_source(false, 1530, 530.0);
        let r = s.on_power_source(true, 1540, 540.0);
        assert_eq!(refreshes(&r), 0, "40 s after the plug refresh");
        s.on_power_source(false, 1600, 600.0);
        let r = s.on_power_source(true, 1621, 621.0);
        assert_eq!(refreshes(&r), 1, "121 s after the plug refresh");
    }

    #[test]
    fn unplug_while_away_clears_the_pending_plug_refresh() {
        let mut t = started("unplugaway");
        let s = &mut t.s;
        s.on_power(1005);
        s.on_power_source(true, 1010, 10.0);
        s.on_power_source(false, 1015, 15.0);
        s.on_power(1020);
        assert_eq!(refreshes(&s.on_tick(1021, 21.0)), 0);
    }

    #[test]
    fn auto_away_fires_at_the_timeout_and_not_before() {
        let mut t = started("auto");
        let s = &mut t.s;
        assert_eq!(s.auto_away_min(), 10);
        let r = s.on_tick(1599, 599.0);
        assert!(!s.light.away() && !r.draws.iter().any(|d| matches!(d, Draw::Away { .. })));
        let r = s.on_tick(1600, 600.0);
        assert!(s.light.away());
        assert_eq!(r.net, [NetCmd::DropPrefetch]);
        assert!(matches!(
            r.draws.as_slice(),
            [Draw::Away {
                by_press: false,
                ..
            }]
        ));
    }

    #[test]
    fn auto_away_uses_the_same_entry_as_a_power_press() {
        let mut a = started("auto-same-a");
        let mut b = started("auto-same-b");
        let ra = a.s.on_tick(1600, 600.0);
        let rb = b.s.on_power(1600);
        assert_eq!(ra.net, rb.net);
        let (
            Draw::Away {
                hhmm: ha,
                by_press: pa,
                ..
            },
            Draw::Away {
                hhmm: hb,
                by_press: pb,
                ..
            },
        ) = (&ra.draws[0], &rb.draws[0])
        else {
            panic!("away draws");
        };
        assert_eq!((ha, *pa, *pb), (hb, false, true));
        assert_eq!(a.s.power_run, b.s.power_run);
        assert_eq!(a.s.light.away(), b.s.light.away());
    }

    #[test]
    fn auto_away_does_not_fire_while_powered() {
        let mut t = started("auto-powered");
        let s = &mut t.s;
        s.on_power_source(true, 1010, 10.0);
        let r = s.on_tick(5000, 4000.0);
        assert!(!s.light.away());
        assert!(!r.draws.iter().any(|d| matches!(d, Draw::Away { .. })));
    }

    #[test]
    fn auto_away_does_not_fire_while_away_or_a_second_time() {
        let mut t = started("auto-twice");
        let s = &mut t.s;
        s.on_tick(1600, 600.0);
        assert!(s.light.away());
        let r = s.on_tick(2600, 1600.0);
        assert!(s.light.away(), "not toggled back out");
        assert!(r.draws.is_empty() && r.net.is_empty());
    }

    #[test]
    fn auto_away_needs_a_live_power_key_reader_and_the_timer_on() {
        let mut t = started("auto-gated");
        let s = &mut t.s;
        s.power_key_live = false;
        s.on_tick(5000, 4000.0);
        assert!(!s.light.away(), "no reader: no way back from away");
        s.power_key_live = true;
        s.prefs.auto_away_min = Some(0);
        s.on_tick(5001, 4001.0);
        assert!(!s.light.away(), "timer off");
        s.prefs.auto_away_min = Some(5);
        assert_eq!(s.prefs.auto_away_min, Some(5));
        s.on_tick(5002, 4002.0);
        assert!(s.light.away(), "the override beats the config default");
    }

    #[test]
    fn touch_and_power_presses_reset_the_idle_clock() {
        let mut t = started("auto-reset");
        let s = &mut t.s;
        s.note_input(500.0); // a touch (contact down, a hold or a gesture)
        s.on_tick(1700, 700.0);
        assert!(!s.light.away(), "200 s idle");
        s.on_tick(2000, 1000.0);
        assert!(!s.light.away(), "500 s idle");
        s.note_input(1000.0); // a power press
        s.on_tick(2500, 1500.0);
        assert!(!s.light.away());
        s.on_tick(2600, 1600.0);
        assert!(s.light.away(), "600 s since the last input");
        // An older stamp never moves the clock back.
        s.note_input(10.0);
        assert_eq!(s.last_input, 1000.0);
    }

    #[test]
    fn unplug_restarts_the_idle_clock_from_the_unplug() {
        let mut t = started("auto-unplug");
        let s = &mut t.s;
        s.on_power_source(true, 1010, 10.0);
        s.on_tick(9000, 8000.0);
        s.on_power_source(false, 9001, 8001.0);
        s.on_tick(9500, 8500.0);
        assert!(!s.light.away(), "499 s after the unplug");
        s.on_tick(9601, 8601.0);
        assert!(s.light.away());
    }

    #[test]
    fn auto_away_draw_leaves_power_quiet_unstamped_so_the_first_wake_press_is_honored() {
        let mut t = started("auto-quiet");
        let s = &mut t.s;
        let before = Instant::now();
        let r = s.on_tick(1600, 600.0);
        let Draw::Away { by_press, .. } = r.draws[0] else {
            panic!("away draw");
        };
        s.drawn(Drawn::Away { by_press }, Instant::now());
        assert_eq!(s.power_quiet, None);
        let press = Instant::now();
        assert!(!is_stale(s.power_quiet, press));
        s.on_power(1601);
        assert!(!s.light.away(), "one press wakes");
        // A press-caused away draw still stamps.
        s.drawn(Drawn::Away { by_press: true }, Instant::now());
        assert!(is_stale(s.power_quiet, before));
    }

    #[test]
    fn auto_away_content_follows_the_away_mode() {
        let mut t = started("auto-mode");
        let s = &mut t.s;
        s.away_mode = Some(AwayMode::None);
        let before = s.away_next;
        s.on_tick(1600, 600.0);
        assert_eq!(
            s.away_next, before,
            "mode none does not advance the rotation"
        );
    }
}
