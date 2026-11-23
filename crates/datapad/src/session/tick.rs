//! The periodic tick, power events and the refresh start.

use crate::away;
use crate::clock;
use crate::config::AwayMode;
use crate::logf;
use crate::sched::{Tick, Wave};
use crate::session::{Draw, NetCmd, Req, Session};
use crate::sysops::POWERD;
use crate::view::View;
use std::time::Instant;

/// How often the open section's images are re-read while some are missing (wall seconds).
const IMAGE_RECHECK_SECS: u64 = 5;

impl Session {
    /// Queue a Refresh on the worker and show busy at once (partials of the busy rects only).
    pub(super) fn start_refresh(&mut self, req: &mut Req) {
        req.net.push(NetCmd::Refresh);
        if self.busy {
            return;
        }
        self.busy = true;
        if matches!(self.view, View::Dashboard) {
            req.draws.push(Draw::Busy);
        }
    }

    /// The away screen was drawn (only a power press entering away draws it).
    pub fn drawn_away(&mut self, at: Instant) {
        self.power_quiet = Some(at);
    }

    /// A whole-frame redraw finished at `at` (`tick`: the scheduler's tick, which is where the away-exit
    /// redraw lands). Only draws a power press caused stamp `power_quiet`; the tick ends that run.
    pub fn drawn_whole(&mut self, at: Instant, tick: bool) {
        if self.power_redraw {
            self.power_quiet = Some(at);
            self.power_redraw &= !tick;
        }
    }

    /// A power-key press: toggle away (light, prefetch) and draw the away screen on entry.
    pub fn on_power(&mut self, now: u64) -> Req {
        let mut req = Req::default();
        let step = self.light.power(self.ops.as_mut());
        if self.light.away() {
            req.net.push(NetCmd::DropPrefetch);
        }
        if step.draw_away {
            self.power_redraw = false;
            let mode = self.effective_mode();
            let content = away::load_content(
                mode,
                &self.cache,
                self.orientation,
                self.away_next,
                &self.fonts,
            );
            if mode != AwayMode::None {
                self.away_next = self.away_next.wrapping_add(1);
                self.persist();
            }
            req.draws.push(Draw::Away {
                hhmm: clock::hhmm(&clock::local(now)),
                content,
            });
        } else {
            // A wake always returns to the reader with the controls hidden.
            self.controls = false;
            // The scheduler's first tick out of the pause is the single full redraw.
            self.sched.screen_changed();
            self.power_redraw = true;
        }
        req
    }

    /// A scheduler tick: battery and refresh start when due, then the tick's redraw.
    pub fn on_tick(&mut self, now: u64, mono: f64) -> Req {
        let mut req = Req::default();
        let plan = self.sched.tick(Tick {
            mono,
            wall: now,
            screensaver: self.light.away(),
        });
        if plan.resumed {
            logf!("suspend gap detected; full redraw");
        }
        if plan.refresh_feeds {
            self.battery = self
                .ops
                .lipc_get(POWERD, "battLevel")
                .ok()
                .and_then(|v| v.trim().parse().ok());
            self.start_refresh(&mut req);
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
    use crate::net::NetDone;
    use crate::sched::Wave;
    use crate::session::testkit::*;
    use crate::session::{Draw, NetCmd};
    use crate::sysops::tests::Fake;
    use crate::view::is_stale;
    use std::time::Instant;
    use ui::{CardId, Target};

    #[test]
    fn refresh_start_and_completion() {
        let mut t = session("refresh");
        let s = &mut t.s;
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!(r.net, [NetCmd::Refresh]);
        assert_eq!(r.draws, [Draw::Busy]);
        assert!(s.busy);
        let r = s.on_tap(Some(&Target::Refresh), Instant::now(), 0, no_drain);
        assert_eq!((r.net, r.draws), (vec![NetCmd::Refresh], vec![]));
        let r = s.on_net(NetDone::Refreshed(Err("ota".into())));
        assert!(!s.busy);
        assert_eq!(s.wifi_note, "refused");
        assert_eq!(r.net, [NetCmd::Prefetch(vec![])]);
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
        use crate::suspend::{Suspender, AWAY_GRACE, DRIVER_MARGIN};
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
        z.track(s.ops.as_mut(), s.light.away(), t0, 0);
        // The driver reads unloaded: seen once, then asleep after the teardown margin.
        let seen = t0 + AWAY_GRACE;
        assert!(!z.step(s.ops.as_mut(), true, true, seen, &|| 0, &|| {}));
        assert!(z.step(
            s.ops.as_mut(),
            true,
            true,
            seen + DRIVER_MARGIN,
            &|| 0,
            &|| {}
        ));
        let press = Instant::now();
        assert!(!is_stale(s.power_quiet, press), "the wake press is fresh");
        s.on_power(0);
        assert!(!s.light.away(), "one press exits away");
        z.track(s.ops.as_mut(), s.light.away(), press, 0);
        assert!(!z.step(
            s.ops.as_mut(),
            true,
            true,
            press + AWAY_GRACE,
            &|| 0,
            &|| {}
        ));
    }

    #[test]
    fn press_during_a_refresh_result_redraw_is_honored_once() {
        let mut t = session("honor");
        let s = &mut t.s;
        let press = Instant::now();
        let r = s.on_net(NetDone::Refreshed(Ok(())));
        assert!(matches!(r.draws.as_slice(), [Draw::Whole { .. }]));
        s.drawn_whole(Instant::now(), false);
        s.drawn_whole(Instant::now(), true);
        assert!(!is_stale(s.power_quiet, press), "not a power-caused redraw");
        s.on_power(0);
        assert!(s.light.away(), "one toggle");
    }

    #[test]
    fn presses_queued_during_power_redraws_are_dropped() {
        let mut t = session("drop");
        let s = &mut t.s;
        // Away entry: the away draw stamps.
        let before = Instant::now();
        s.on_power(0);
        assert!(s.light.away());
        s.drawn_away(Instant::now());
        assert!(is_stale(s.power_quiet, before));
        // Away exit: the redraw is a later tick; a refresh result may be drawn first.
        s.power_quiet = None;
        s.on_power(0);
        assert!(!s.light.away());
        let queued = Instant::now();
        s.drawn_whole(Instant::now(), false); // refresh result applied before the tick
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the result redraw"
        );
        let queued = Instant::now();
        s.drawn_whole(Instant::now(), true); // the exit redraw itself
        assert!(
            is_stale(s.power_quiet, queued),
            "queued behind the exit redraw"
        );
        // The run is over: later redraws no longer stamp.
        let stamp = s.power_quiet;
        s.drawn_whole(Instant::now(), true);
        assert_eq!(s.power_quiet, stamp);
    }
}
