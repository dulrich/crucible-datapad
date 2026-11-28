//! The front-light controller: owns the takeover snapshot result (control on/off), the three
//! clamped levels, the selected segment and the power-key away state.

use crate::config::clamp_levels;
use crate::effects::Effects;
use crate::logf;
use crate::sched::{power_press, AwayStep};
use crate::sysops::{self, SystemOps, POWERD};

#[derive(Debug)]
pub struct Light {
    /// The takeover took a valid light snapshot: light control is on.
    ok: bool,
    levels: [u8; 3],
    /// The highest level a step may reach: `min(flMaxIntensity, FL_MAX)`.
    cap: u8,
    /// Selected segment 0..=2.
    selected: u8,
    away: bool,
}

impl Light {
    /// Read `flMaxIntensity`, clamp the configured levels to it and log the result. Applies nothing.
    pub fn new(ops: &mut dyn SystemOps, ok: bool, cfg_levels: [u8; 3], selected: u8) -> Light {
        let fl_max = ops
            .lipc_get(POWERD, "flMaxIntensity")
            .ok()
            .and_then(|v| v.trim().parse::<u8>().ok())
            .unwrap_or_else(|| {
                logf!("light: flMaxIntensity unreadable, using {}", sysops::FL_MAX);
                sysops::FL_MAX
            });
        let levels = clamp_levels(cfg_levels, fl_max);
        logf!(
            "light: levels {levels:?} (max {fl_max}), control {}",
            if ok { "on" } else { "off" }
        );
        if !ordered(levels) {
            logf!("light: levels {levels:?} not ordered");
        }
        Light {
            ok,
            levels,
            cap: fl_max.min(sysops::FL_MAX),
            selected: selected.min(2),
            away: false,
        }
    }

    pub fn selected(&self) -> u8 {
        self.selected
    }

    pub fn away(&self) -> bool {
        self.away
    }

    /// The three effective levels `[moon, contrast, sun]`.
    pub fn levels(&self) -> [u8; 3] {
        self.levels
    }

    /// Whether a `delta` (`-1` / `+1`) step of the selected preset is accepted: the one predicate
    /// behind both the Settings availability and [`Light::step`].
    pub fn can_step(&self, delta: i8) -> bool {
        self.ok && stepped(self.levels, self.cap, self.selected, delta).is_some()
    }

    /// Step the selected preset by `delta` when [`Light::can_step`] allows it: the new level is
    /// applied at once (unless away, when the wake applies it); `false` = refused, nothing changed.
    pub fn step(&mut self, fx: &mut dyn Effects, delta: i8) -> bool {
        let Some(next) = self
            .ok
            .then(|| stepped(self.levels, self.cap, self.selected, delta))
            .flatten()
        else {
            return false;
        };
        self.levels = next;
        logf!("light: preset {} level {}", self.selected, self.level());
        if !self.away {
            self.apply(fx);
        }
        true
    }

    fn level(&self) -> u8 {
        self.levels[self.selected as usize]
    }

    /// Apply the selected level (level 0, the dark preset, is fully off, like away): submitted to
    /// `fx`, which returns at once on the worker.
    pub fn apply(&self, fx: &mut dyn Effects) {
        self.submit(fx, false, self.level());
    }

    /// Select segment `i` (0..=2) and apply it.
    pub fn select(&mut self, fx: &mut dyn Effects, i: u8) {
        self.selected = i.min(2);
        self.apply(fx);
    }

    /// A power-key press: toggle away, apply the step's light; the caller draws/logs.
    pub fn power(&mut self, fx: &mut dyn Effects) -> AwayStep {
        let step = power_press(self.away, self.level());
        self.away = step.away;
        logf!("power key: {}", if self.away { "away" } else { "back" });
        self.submit(fx, self.away, step.light);
        step
    }

    /// Without a valid snapshot light control is off: nothing is written.
    fn submit(&self, fx: &mut dyn Effects, away: bool, level: u8) {
        if !self.ok {
            logf!("light {level}: skipped (no valid snapshot, control off)");
            return;
        }
        fx.light(away, level);
    }
}

/// Strictly increasing (Moon < Contrast < Sun).
pub fn ordered(l: [u8; 3]) -> bool {
    l[0] < l[1] && l[1] < l[2]
}

/// `levels` with preset `i` moved by `delta`, only when the whole result is strictly increasing,
/// every value is at most `cap` and nothing underflows; else `None` (refused).
pub fn stepped(levels: [u8; 3], cap: u8, i: u8, delta: i8) -> Option<[u8; 3]> {
    let i = usize::from(i.min(2));
    let v = u8::try_from(i16::from(levels[i]) + i16::from(delta)).ok()?;
    let mut out = levels;
    out[i] = v;
    (ordered(out) && out.iter().all(|&x| x <= cap)).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::tests::Inline;
    use crate::sysops::tests::Fake;

    #[test]
    fn power_toggles_away_and_restores_selected_level() {
        let mut ops = Fake {
            values: vec![("flMaxIntensity", "20")],
            ..Fake::default()
        };
        let mut l = Light::new(&mut ops, true, [0, 12, 30], 1);
        assert_eq!(l.levels, [0, 12, 20]);
        let mut fx = Inline::new(Fake::default());
        assert!(l.power(&mut fx).draw_away);
        assert!(l.away());
        assert!(!l.power(&mut fx).draw_away);
        assert!(!l.away());
        assert_eq!(
            fx.ops.calls,
            [
                "set com.lab126.powerd flIntensity 0",
                "backlight off",
                "set com.lab126.powerd flIntensity 12",
            ]
        );
        let mut off = Light::new(&mut ops, false, [0, 12, 30], 0);
        let mut fx = Inline::new(Fake::default());
        off.select(&mut fx, 2);
        assert_eq!(off.selected(), 2);
        assert!(fx.ops.calls.is_empty(), "control off writes nothing");
    }

    fn light(ok: bool, fl_max: &'static str, cfg: [u8; 3], sel: u8) -> Light {
        let mut ops = Fake {
            values: vec![("flMaxIntensity", fl_max)],
            ..Fake::default()
        };
        Light::new(&mut ops, ok, cfg, sel)
    }

    fn calls(fx: &Inline<Fake>) -> Vec<String> {
        fx.ops.calls.clone()
    }

    #[test]
    fn step_bounds_and_neighbours() {
        let mut fx = Inline::new(Fake::default());
        // Moon floor 0 and the contrast neighbour.
        let mut l = light(true, "25", [0, 4, 8], 0);
        assert!(!l.can_step(-1) && !l.step(&mut fx, -1));
        assert!(l.step(&mut fx, 1) && l.levels() == [1, 4, 8]);
        assert!(l.step(&mut fx, 1) && l.step(&mut fx, 1));
        assert_eq!(l.levels(), [3, 4, 8]);
        assert!(!l.can_step(1) && !l.step(&mut fx, 1), "one below Contrast");
        // Moon 0 -> 1 -> 0.
        let mut l = light(true, "25", [0, 4, 8], 0);
        assert!(l.step(&mut fx, 1) && l.step(&mut fx, -1));
        assert_eq!(l.levels(), [0, 4, 8]);
        // Contrast keeps one step from each neighbour.
        let l = light(true, "25", [3, 4, 5], 1);
        assert!(!l.can_step(-1) && !l.can_step(1));
        let l = light(true, "25", [0, 1, 8], 1);
        assert!(!l.can_step(-1) && l.can_step(1));
        // Sun at the cap; reported max 26 caps at FL_MAX.
        let l = light(true, "25", [0, 4, 25], 2);
        assert!(!l.can_step(1) && l.can_step(-1));
        let mut l = light(true, "26", [0, 4, 25], 2);
        assert!(!l.step(&mut fx, 1), "cap is min(26, FL_MAX)");
        // Sun above Contrast + 1.
        let l = light(true, "25", [0, 4, 5], 2);
        assert!(!l.can_step(-1) && l.can_step(1));
        // A lower reported max binds.
        let l = light(true, "10", [0, 4, 10], 2);
        assert!(!l.can_step(1));
    }

    #[test]
    fn unordered_config_triple_only_ordered_steps_pass() {
        let mut fx = Inline::new(Fake::default());
        let mut l = light(true, "25", [4, 4, 8], 2);
        assert!(!l.can_step(1) && !l.step(&mut fx, 1), "would be [4,4,9]");
        assert_eq!(l.levels(), [4, 4, 8]);
        assert!(fx.ops.calls.is_empty());
        l.select(&mut fx, 0);
        assert!(l.step(&mut fx, -1), "repairing step");
        assert_eq!(l.levels(), [3, 4, 8]);
        assert!(ordered(l.levels()));
    }

    #[test]
    fn control_off_refuses_every_step() {
        let mut fx = Inline::new(Fake::default());
        for sel in 0..3 {
            let mut l = light(false, "25", [0, 4, 8], sel);
            for d in [-1, 1] {
                assert!(!l.can_step(d) && !l.step(&mut fx, d));
            }
            assert_eq!(l.levels(), [0, 4, 8]);
        }
        assert!(calls(&fx).is_empty());
    }

    #[test]
    fn step_applies_and_wake_restores_the_edited_level() {
        let mut fx = Inline::new(Fake::default());
        let mut l = light(true, "25", [0, 4, 8], 1);
        assert!(l.step(&mut fx, 1));
        assert!(l.power(&mut fx).draw_away);
        assert!(!l.power(&mut fx).draw_away);
        assert_eq!(
            calls(&fx),
            [
                "set com.lab126.powerd flIntensity 5",
                "set com.lab126.powerd flIntensity 0",
                "backlight off",
                "set com.lab126.powerd flIntensity 5",
            ]
        );
    }

    #[test]
    fn stepped_rejects_underflow() {
        assert_eq!(stepped([0, 4, 8], 25, 0, -1), None);
        assert_eq!(stepped([0, 4, 8], 25, 0, 1), Some([1, 4, 8]));
    }
}
