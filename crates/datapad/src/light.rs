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
        Light {
            ok,
            levels,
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

    fn level(&self) -> u8 {
        self.levels[self.selected as usize]
    }

    /// Apply the selected level (level 0, the dark preset, is fully off, like away): submitted to
    /// `fx`, which returns at once on the worker.
    pub fn apply(&self, fx: &mut dyn Effects, ops: &mut dyn SystemOps) {
        self.submit(fx, ops, false, self.level());
    }

    /// Select segment `i` (0..=2) and apply it.
    pub fn select(&mut self, fx: &mut dyn Effects, ops: &mut dyn SystemOps, i: u8) {
        self.selected = i.min(2);
        self.apply(fx, ops);
    }

    /// A power-key press: toggle away, apply the step's light; the caller draws/logs.
    pub fn power(&mut self, fx: &mut dyn Effects, ops: &mut dyn SystemOps) -> AwayStep {
        let step = power_press(self.away, self.level());
        self.away = step.away;
        logf!("power key: {}", if self.away { "away" } else { "back" });
        self.submit(fx, ops, self.away, step.light);
        step
    }

    /// Without a valid snapshot light control is off: nothing is written.
    fn submit(&self, fx: &mut dyn Effects, ops: &mut dyn SystemOps, away: bool, level: u8) {
        if !self.ok {
            logf!("light {level}: skipped (no valid snapshot, control off)");
            return;
        }
        fx.light(ops, away, level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::Inline;
    use crate::sysops::tests::Fake;

    #[test]
    fn power_toggles_away_and_restores_selected_level() {
        let mut ops = Fake {
            values: vec![("flMaxIntensity", "20")],
            ..Fake::default()
        };
        let mut l = Light::new(&mut ops, true, [0, 12, 30], 1);
        assert_eq!(l.levels, [0, 12, 20]);
        ops.calls.clear();
        assert!(l.power(&mut Inline, &mut ops).draw_away);
        assert!(l.away());
        assert!(!l.power(&mut Inline, &mut ops).draw_away);
        assert!(!l.away());
        assert_eq!(
            ops.calls,
            [
                "set com.lab126.powerd flIntensity 0",
                "backlight off",
                "set com.lab126.powerd flIntensity 12",
            ]
        );
        let mut off = Light::new(&mut ops, false, [0, 12, 30], 0);
        ops.calls.clear();
        off.select(&mut Inline, &mut ops, 2);
        assert_eq!(off.selected(), 2);
        assert!(ops.calls.is_empty(), "control off writes nothing");
    }
}
