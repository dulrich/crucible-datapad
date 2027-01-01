//! The Settings frame: one segmented control per setting, an `Exit Datapad` button and the version
//! line. Pure drawing + hit targets; each segment's target carries its value, and the device
//! applies it.

use crate::canvas::Canvas;
use crate::controls::{outline_button, seg_control, step_control};
use crate::reader::back_rect;
use crate::text::{Fonts, Weight};
use crate::{
    frame_rect, AfterNav, BurnStyle, Density, Frame, Orientation, QuoteSize, ReaderSize, Setting,
    Target, UsbMode, AFTER_NAV, AUTO_AWAY_CHOICES_MIN, DENSITIES, QUOTE_SIZES, READER_SIZES,
    REFRESH_CHOICES_MIN,
};
use screen::Rect;

/// The orientation segments, in segment order.
const ORIENTATIONS: [Orientation; 2] = [Orientation::Portrait, Orientation::Landscape];

const M: i32 = 40;
const TOP: i32 = 250;
/// Tab strip: top and height (under the title, clear of Back).
const TAB_Y: i32 = 140;
const TAB_H: i32 = 80;
/// Vertical pitch of one setting (label line + 80 px control, 6 px apart).
const PITCH: i32 = 126;
/// Control height: a fingertip target (at least 80 px).
const CTL_H: i32 = 80;
/// Offset of a control's top from its label baseline row.
const CTL_DY: i32 = 40;
/// Controls per column on each tab (two columns in both orientations).
const fn per_col(tab: SettingsTab) -> usize {
    match tab {
        SettingsTab::Reading => 3,
        SettingsTab::Away | SettingsTab::System => 2,
    }
}
/// Exit button size and the gap below the footer note.
const EXIT_W: i32 = 360;
const EXIT_H: i32 = 80;
const EXIT_GAP: i32 = 24;
/// Gap from the last control row's pitch cell to the footer baseline.
const FOOT_GAP: i32 = 40;

/// Preset names, in `Light` segment order.
const LIGHT_NAMES: [&str; 3] = ["Moon", "Contrast", "Sun"];
/// The stepper's centre label size.
const LEVEL_PX: f32 = 24.0;

/// Baseline of the System tab's footer note.
fn foot_y() -> i32 {
    TOP + per_col(SettingsTab::System) as i32 * PITCH + FOOT_GAP
}

/// The `Exit Datapad` button's top.
fn exit_y() -> i32 {
    foot_y() + EXIT_GAP
}

/// The Away tab's reserved area for the dataset toggles (drawn on that tab when there are quote sets): a label line, then two rows of three 80 px toggles, below the Away tab's controls. Full width between the margins.
pub fn away_reserved(orientation: Orientation) -> Rect {
    let w = crate::size(orientation).0 as i32 - 2 * M;
    Rect::new(
        M,
        TOP + 2 * PITCH,
        w as u32,
        (CTL_DY + CTL_H + 16 + CTL_H) as u32,
    )
}

/// Quote-set toggles shown on the Away tab (two rows of [`SET_COLS`]).
pub const QUOTE_SET_SLOTS: usize = 6;
const SET_COLS: usize = 3;
/// Gap between toggles.
const SET_GAP: i32 = 16;
const SET_PX: f32 = 26.0;

/// A Settings tab: which group of controls the frame shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Reading,
    Away,
    System,
}

impl SettingsTab {
    /// The tabs, in strip order.
    pub const ALL: [SettingsTab; 3] =
        [SettingsTab::Reading, SettingsTab::Away, SettingsTab::System];

    /// The tab's strip label.
    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Reading => "Reading",
            SettingsTab::Away => "Away",
            SettingsTab::System => "System",
        }
    }
}

/// The values Settings shows as selected (indices as in the matching `Target`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsInput {
    /// Away mode 0..=4.
    pub away_mode: u8,
    /// Light 0..=2 (Moon, Contrast, Sun).
    pub light: u8,
    /// The selected preset's level (the Light level stepper shows it).
    pub light_level: u8,
    /// Whether a `−` / `+` step of the selected preset is accepted (a refused side is not a target).
    pub light_down: bool,
    pub light_up: bool,
    /// 0 portrait, 1 landscape.
    pub orientation: u8,
    /// Index into [`READER_SIZES`].
    pub reader_size: u8,
    /// Index into [`DENSITIES`].
    pub density: u8,
    /// Index into [`REFRESH_CHOICES_MIN`].
    pub refresh: u8,
    /// Index into [`AUTO_AWAY_CHOICES_MIN`]; a value past its end shows no selected segment (a custom config value).
    pub auto_away: u8,
    pub suspend: bool,
    /// 0 button, 1 handback.
    pub usb_mode: u8,
    /// Index into [`BurnStyle::ALL`] (0 Arc, 1 Ring, 2 Bars).
    pub burn_style: u8,
    /// Index into [`AFTER_NAV`] (0 stay shown, 1 hide).
    pub after_nav: u8,
    /// Index into [`QUOTE_SIZES`] (0 A, 1 B, 2 C).
    pub quote_size: u8,
    /// The Away tab's quote-set toggles: label and on/off, in display order; at most
    /// [`QUOTE_SET_SLOTS`] are drawn. Empty draws nothing.
    pub quote_sets: Vec<(String, bool)>,
    /// The tab shown.
    pub tab: SettingsTab,
    /// The version line, e.g. `datapad 0.9.0 (abc1234)`.
    pub version: String,
}

/// Draw Settings for `orientation`: the title, a tab strip ([`SettingsTab`]) and the selected tab's controls in two columns ([`per_col`] each); the System tab also carries the footer note, `Exit Datapad` and the version line. A value outside a control's range leaves every segment of it unselected.
pub fn settings(fonts: &Fonts, input: &SettingsInput, orientation: Orientation) -> Frame {
    let mut c = Canvas::new(fonts, orientation);
    let wi = c.s.width() as i32;
    c.button(back_rect(), "‹ Back", 32.0, Target::Back);
    c.text(Weight::Bold, "Settings", 46.0, M + 240, 98, 0);
    let labels = SettingsTab::ALL.map(SettingsTab::label);
    c.targets.extend(seg_control(
        &mut c.s,
        fonts,
        Rect::new(M, TAB_Y, (wi - 2 * M) as u32, TAB_H as u32),
        &labels,
        &[30.0; 3],
        SettingsTab::ALL
            .iter()
            .position(|&t| t == input.tab)
            .unwrap_or(0),
        |i| Target::SettingsTab(SettingsTab::ALL[usize::from(i)]),
    ));

    let refresh: Vec<String> = REFRESH_CHOICES_MIN
        .iter()
        .map(|m| format!("{m} min"))
        .collect();
    let refresh: Vec<&str> = refresh.iter().map(String::as_str).collect();
    let auto_away: Vec<String> = AUTO_AWAY_CHOICES_MIN
        .iter()
        .map(|&m| {
            if m == 0 {
                "Off".to_string()
            } else {
                format!("{m} min")
            }
        })
        .collect();
    let auto_away: Vec<&str> = auto_away.iter().map(String::as_str).collect();
    let sel = |v: u8| usize::from(v);
    let suspend = usize::from(input.suspend);

    // (tab, label, note, labels, label px, selected, target), in display order within each tab.
    type Mk = Box<dyn Fn(u8) -> Target>;
    use SettingsTab::{Away, Reading, System};
    #[allow(clippy::type_complexity)]
    let rows: Vec<(SettingsTab, &str, &str, Vec<&str>, Vec<f32>, usize, Mk)> = vec![
        (
            Reading,
            "Reader text size",
            "",
            READER_SIZES.to_vec(),
            vec![24.0, 30.0, 38.0],
            sel(input.reader_size),
            Box::new(|i| Target::Set(Setting::ReaderSize(ReaderSize::ALL[usize::from(i)]))),
        ),
        (
            Reading,
            "Light",
            "",
            vec!["Moon", "Contrast", "Sun"],
            vec![28.0; 3],
            sel(input.light),
            Box::new(Target::Light),
        ),
        (
            Reading,
            "Orientation",
            "",
            vec!["Portrait", "Landscape"],
            vec![28.0; 2],
            sel(input.orientation),
            Box::new(|i| Target::Set(Setting::Orientation(ORIENTATIONS[usize::from(i)]))),
        ),
        (
            Reading,
            "After prev / next",
            "reader controls",
            AFTER_NAV.to_vec(),
            vec![28.0; 2],
            sel(input.after_nav),
            Box::new(|i| Target::Set(Setting::AfterNav(AfterNav::ALL[usize::from(i)]))),
        ),
        (
            Reading,
            "Dashboard list density",
            "",
            DENSITIES.to_vec(),
            vec![28.0; 2],
            sel(input.density),
            Box::new(|i| Target::Set(Setting::Density(Density::ALL[usize::from(i)]))),
        ),
        (
            Away,
            "Away mode",
            "",
            vec!["None", "Gallery", "Quote", "Both", "Mixed"],
            vec![22.0; 5],
            sel(input.away_mode),
            Box::new(Target::AwayMode),
        ),
        (
            Away,
            "Quote size",
            "next away frame",
            QUOTE_SIZES.to_vec(),
            vec![28.0; 3],
            sel(input.quote_size),
            Box::new(|i| Target::Set(Setting::QuoteSize(QuoteSize::ALL[usize::from(i)]))),
        ),
        (
            Away,
            "Auto away (on battery)",
            "",
            auto_away,
            vec![28.0; 4],
            sel(input.auto_away),
            Box::new(|i| Target::Set(Setting::AutoAway(AUTO_AWAY_CHOICES_MIN[usize::from(i)]))),
        ),
        (
            Away,
            "Suspend while away",
            "",
            vec!["Off", "On"],
            vec![28.0; 2],
            suspend,
            Box::new(|i| Target::Set(Setting::Suspend(i == 1))),
        ),
        (
            System,
            "Refresh interval",
            "",
            refresh,
            vec![28.0; 3],
            sel(input.refresh),
            Box::new(|i| Target::Set(Setting::Refresh(REFRESH_CHOICES_MIN[usize::from(i)]))),
        ),
        (
            System,
            "Token burn style",
            "",
            BurnStyle::LABELS.to_vec(),
            vec![28.0; 3],
            sel(input.burn_style),
            Box::new(|i| Target::Set(Setting::BurnStyle(BurnStyle::ALL[usize::from(i)]))),
        ),
        (
            System,
            "USB mode",
            "applies at next launch",
            vec!["Button", "Handback"],
            vec![28.0; 2],
            sel(input.usb_mode),
            Box::new(|i| Target::Set(Setting::UsbMode(UsbMode::ALL[usize::from(i)]))),
        ),
    ];

    let level_label = format!(
        "{} {}",
        LIGHT_NAMES[usize::from(input.light.min(2))],
        input.light_level
    );
    let per_col = per_col(input.tab);
    let col_w = (wi - 3 * M) / 2;
    let mut n = 0;
    for (_, label, note, labels, px, selected, mk) in rows.iter().filter(|r| r.0 == input.tab) {
        let (x, y) = slot(n, per_col, col_w);
        c.text(Weight::Bold, label, 28.0, x, y + 28, 0);
        if !note.is_empty() {
            c.right(Weight::Regular, note, 24.0, x + col_w, y + 28, 0x70);
        }
        c.targets.extend(seg_control(
            &mut c.s,
            fonts,
            Rect::new(x, y + CTL_DY, col_w as u32, CTL_H as u32),
            labels,
            px,
            *selected,
            mk,
        ));
        n += 1;
        // The Light level stepper sits directly after `Light`.
        if *label == "Light" {
            let (x, y) = slot(n, per_col, col_w);
            c.text(Weight::Bold, "Light level", 28.0, x, y + 28, 0);
            c.targets.extend(step_control(
                &mut c.s,
                fonts,
                Rect::new(x, y + CTL_DY, col_w as u32, CTL_H as u32),
                &level_label,
                LEVEL_PX,
                [input.light_down, input.light_up],
                |d| Target::Set(Setting::LightStep(d)),
            ));
            n += 1;
        }
    }
    if input.tab == SettingsTab::Away && !input.quote_sets.is_empty() {
        let area = away_reserved(orientation);
        c.text(Weight::Bold, "Quote sets", 28.0, area.x, area.y + 28, 0);
        let tw = (area.w as i32 - (SET_COLS as i32 - 1) * SET_GAP) / SET_COLS as i32;
        for (i, (label, on)) in input.quote_sets.iter().take(QUOTE_SET_SLOTS).enumerate() {
            let (col, row) = ((i % SET_COLS) as i32, (i / SET_COLS) as i32);
            let r = Rect::new(
                area.x + col * (tw + SET_GAP),
                area.y + CTL_DY + row * (CTL_H + 16),
                tw as u32,
                CTL_H as u32,
            );
            let (g, w) = if *on {
                c.s.fill_rect(r, 0);
                (255, Weight::Bold)
            } else {
                (0, Weight::Medium)
            };
            frame_rect(&mut c.s, r, 3, 0);
            c.fit_mid(
                w,
                label,
                SET_PX,
                2 * r.x + r.w as i32,
                r.y + CTL_H / 2 + (SET_PX * 0.36) as i32,
                tw - 24,
                g,
            );
            c.targets.push((r, Target::Set(Setting::QuoteSet(i as u8))));
        }
    }
    if input.tab == SettingsTab::System {
        c.text(
            Weight::Regular,
            "Changes save at once; USB mode applies at the next launch.",
            22.0,
            M,
            foot_y(),
            0x70,
        );
        let exit = Rect::new(M, exit_y(), EXIT_W as u32, EXIT_H as u32);
        c.targets.extend(outline_button(
            &mut c.s,
            fonts,
            exit,
            "Exit Datapad",
            30.0,
            Some(Target::Exit),
        ));
        c.fit(
            Weight::Regular,
            &input.version,
            24.0,
            M + EXIT_W + 32,
            exit_y() + EXIT_H / 2 + 8,
            wi - 2 * M - EXIT_W - 32,
            0x50,
        );
    }
    c.finish(Vec::new(), 1)
}

/// The top-left of control slot `n` on a tab: filled down the first column, then the second.
fn slot(n: usize, per_col: usize, col_w: i32) -> (i32, i32) {
    let (col, row) = (n / per_col, n % per_col);
    (M + col as i32 * (col_w + M), TOP + row as i32 * PITCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn input() -> SettingsInput {
        SettingsInput {
            away_mode: 0,
            light: 0,
            light_level: 4,
            light_down: true,
            light_up: true,
            orientation: 0,
            reader_size: 1,
            density: 1,
            refresh: 0,
            auto_away: 2,
            suspend: true,
            usb_mode: 0,
            burn_style: 0,
            after_nav: 0,
            quote_size: 0,
            quote_sets: Vec::new(),
            tab: SettingsTab::System,
            version: "datapad 0.9.0 (abc1234)".to_string(),
        }
    }

    fn with_tab(tab: SettingsTab) -> SettingsInput {
        SettingsInput { tab, ..input() }
    }

    /// Per tab and orientation: every control, the tab strip, Back and (System) the Exit button sit
    /// inside the frame with a 32 px margin; every target is at least 80 px both ways, none overlap,
    /// and every segment hit-tests to its own target. Each control sits on exactly its tab.
    #[test]
    fn every_tab_fits_both_orientations() {
        let f = Fonts::embedded();
        // (segments, Exit) per tab, with Back and the three tab buttons added below.
        let segs = |t| match t {
            SettingsTab::Reading => 3 + 3 + 2 + 2 + 2 + 2,
            SettingsTab::Away => 5 + 3 + 4 + 2,
            SettingsTab::System => 3 + 3 + 2,
        };
        for tab in SettingsTab::ALL {
            for o in [Orientation::Portrait, Orientation::Landscape] {
                let fr = settings(&f, &with_tab(tab), o);
                let (w, h) = fr.size();
                let (w, h) = (w as i32, h as i32);
                let mut exit = 0;
                for (i, (r, t)) in fr.targets.iter().enumerate() {
                    assert!(r.x >= 32 && r.y >= 32, "{tab:?} {o:?} {t:?} {r:?}");
                    assert!(r.x + r.w as i32 <= w - 32, "{tab:?} {o:?} {t:?} {r:?}");
                    assert!(r.y + r.h as i32 <= h - 32, "{tab:?} {o:?} {t:?} {r:?}");
                    assert!(r.w >= 80 && r.h >= 80, "{tab:?} {o:?} {t:?} {r:?}");
                    for (r2, t2) in &fr.targets[i + 1..] {
                        assert!(!r.intersects(r2), "{tab:?} {o:?} {t:?} overlaps {t2:?}");
                    }
                    if *t == Target::Exit {
                        exit += 1;
                    }
                    let (cx, cy) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
                    assert_eq!(
                        crate::hit_test(&fr, cx, cy).as_ref(),
                        Some(t),
                        "{tab:?} {o:?} {t:?}"
                    );
                }
                let exits = usize::from(tab == SettingsTab::System);
                assert_eq!(exit, exits, "{tab:?} {o:?}");
                assert_eq!(fr.targets.len(), segs(tab) + exits + 1 + 3, "{tab:?} {o:?}");
            }
        }
    }

    /// The System tab's footer note and version line (text ink) clear every control in both
    /// orientations: no text sits within 16 px of a target, and the version line stays in frame.
    #[test]
    fn system_footer_clears_controls() {
        let f = Fonts::embedded();
        let i = input();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let note = "Changes save at once; USB mode applies at the next launch.";
            let nw = f.measure(Weight::Regular, note, 22.0);
            let note_box = (M, foot_y() - 22, M + nw, foot_y() + 8);
            let vw = f
                .measure(Weight::Regular, &i.version, 24.0)
                .min(crate::size(o).0 as i32 - 2 * M - EXIT_W - 32);
            let vb = exit_y() + EXIT_H / 2 + 8;
            let ver_box = (M + EXIT_W + 32, vb - 24, M + EXIT_W + 32 + vw, vb + 8);
            let fr = settings(&f, &i, o);
            for (name, (x0, y0, x1, y1)) in [("note", note_box), ("version", ver_box)] {
                for (r, t) in &fr.targets {
                    let (rx0, ry0, rx1, ry1) = (r.x, r.y, r.x + r.w as i32, r.y + r.h as i32);
                    let apart =
                        x1 + 16 <= rx0 || rx1 + 16 <= x0 || y1 + 16 <= ry0 || ry1 + 16 <= y0;
                    assert!(apart || *t == Target::Exit, "{o:?}: {name} vs {t:?}");
                }
            }
            assert!(ver_box.2 <= crate::size(o).0 as i32 - M, "{o:?}");
        }
    }

    /// The Light level stepper (Reading tab): both sides are targets mid-range, a refused side has
    /// none, the middle label never does, and the label fits its cell, in both orientations.
    #[test]
    fn light_level_stepper_targets_follow_availability() {
        let f = Fonts::embedded();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            for (down, up) in [(true, true), (false, true), (true, false), (false, false)] {
                let mut i = with_tab(SettingsTab::Reading);
                (i.light_down, i.light_up) = (down, up);
                let fr = settings(&f, &i, o);
                let steps: Vec<_> = fr
                    .targets
                    .iter()
                    .filter(|(_, t)| matches!(t, Target::Set(Setting::LightStep(_))))
                    .collect();
                let has = |d: i8| {
                    steps
                        .iter()
                        .any(|(_, t)| *t == Target::Set(Setting::LightStep(d)))
                };
                assert_eq!(
                    (has(-1), has(1), steps.len()),
                    (down, up, usize::from(down) + usize::from(up)),
                    "{o:?}"
                );
                assert!(steps.iter().all(|(r, _)| r.w >= 80 && r.h >= 80), "{o:?}");
                // The middle cell (between the sides) hit-tests to nothing.
                let (a, b) = (
                    steps.first().map(|(r, _)| *r),
                    steps.last().map(|(r, _)| *r),
                );
                if let (Some(a), Some(b)) = (a, b) {
                    if down && up {
                        let mx = (a.x + a.w as i32 + b.x) / 2;
                        assert_eq!(crate::hit_test(&fr, mx, a.y + 40), None, "{o:?}");
                    }
                }
            }
        }
        let col_w = (crate::WIDTH as i32 - 3 * M) / 2;
        let mid = col_w - 2 * (col_w * 3 / 10).max(80);
        assert!(f.measure(Weight::Bold, "Contrast 25", LEVEL_PX) <= mid - 12);
    }

    /// The narrowest column's segment labels fit their segments.
    #[test]
    fn segment_labels_fit_the_column() {
        let f = Fonts::embedded();
        let col_w = (crate::WIDTH as i32 - 3 * M) / 2;
        let seg = col_w / 5;
        for l in ["None", "Gallery", "Quote", "Both", "Mixed"] {
            assert!(f.measure(Weight::Bold, l, 22.0) <= seg - 12, "{l}");
        }
        let seg3 = col_w / 3;
        for l in ["Contrast", "Handback", "Medium", "Large", "Compact"] {
            assert!(f.measure(Weight::Bold, l, 28.0) <= seg3 + seg3 - 12, "{l}");
        }
        for l in ["Off", "5 min", "10 min", "15 min"] {
            assert!(f.measure(Weight::Bold, l, 28.0) <= col_w / 4 - 12, "{l}");
        }
        for l in AFTER_NAV {
            assert!(f.measure(Weight::Bold, l, 28.0) <= col_w / 2 - 12, "{l}");
        }
        // The tab labels fit a third of the strip.
        let tab_w = (crate::WIDTH as i32 - 2 * M) / 3;
        for t in SettingsTab::ALL {
            assert!(
                f.measure(Weight::Bold, t.label(), 30.0) <= tab_w - 12,
                "{t:?}"
            );
        }
    }
}
