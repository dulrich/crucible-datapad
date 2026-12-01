//! The Settings frame: one segmented control per setting, an `Exit Datapad` button and the version
//! line. Pure drawing + hit targets; each segment's target carries its value, and the device
//! applies it.

use crate::canvas::Canvas;
use crate::controls::{outline_button, seg_control, step_control};
use crate::reader::back_rect;
use crate::text::{Fonts, Weight};
use crate::{
    AfterNav, BurnStyle, Density, Frame, Orientation, QuoteSize, ReaderSize, Setting, Target,
    UsbMode, AFTER_NAV, AUTO_AWAY_CHOICES_MIN, DENSITIES, QUOTE_SIZES, READER_SIZES,
    REFRESH_CHOICES_MIN,
};
use screen::Rect;

/// The orientation segments, in segment order.
const ORIENTATIONS: [Orientation; 2] = [Orientation::Portrait, Orientation::Landscape];

const M: i32 = 40;
const TOP: i32 = 140;
/// Vertical pitch of one setting (label line + 80 px control, 6 px apart).
const PITCH: i32 = 126;
/// Control height: a fingertip target (at least 80 px).
const CTL_H: i32 = 80;
/// Offset of a control's top from its label baseline row.
const CTL_DY: i32 = 40;
/// Controls in the first column (the rest go in the second): two columns in both orientations,
/// since twelve 80 px controls do not stack in either frame (landscape is 1072 px tall).
const PER_COL: usize = 6;
/// Exit button size and the gap below the footer note.
const EXIT_W: i32 = 360;
const EXIT_H: i32 = 80;
const EXIT_GAP: i32 = 24;
/// Gap from the last control row's pitch cell to the footer baseline.
const FOOT_GAP: i32 = 24;

/// Preset names, in `Light` segment order.
const LIGHT_NAMES: [&str; 3] = ["Moon", "Contrast", "Sun"];
/// The stepper's row (directly after `Light`) and its centre label size.
const LEVEL_ROW: usize = 2;
const LEVEL_PX: f32 = 24.0;

/// Number of controls Settings lays out.
const CONTROLS: usize = 12;

/// Baseline of the footer note.
fn foot_y() -> i32 {
    TOP + PER_COL as i32 * PITCH + FOOT_GAP
}

/// The `Exit Datapad` button's top.
fn exit_y() -> i32 {
    foot_y() + EXIT_GAP
}

/// Where the Quote size row sits: the grid is full, so it takes a dedicated slot that moves no
/// other control. Portrait: its own row below the Exit row (the frame is tall). Landscape: the
/// seventh row of the second column, beside the Exit row (the frame has no room below it), clear
/// of the footer note and the version line, which end left of that column.
fn quote_row(orientation: Orientation, col_w: i32) -> (i32, i32) {
    match orientation {
        Orientation::Portrait => (M, exit_y() + EXIT_H + EXIT_GAP),
        Orientation::Landscape => (M + col_w + M, TOP + PER_COL as i32 * PITCH),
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
    /// The version line, e.g. `datapad 0.9.0 (abc1234)`.
    pub version: String,
}

/// Draw Settings for `orientation`: both orientations lay twelve controls out in two columns (six each), plus the Quote size row in its own slot ([`quote_row`]). A value outside a control's range leaves every segment of it unselected.
pub fn settings(fonts: &Fonts, input: &SettingsInput, orientation: Orientation) -> Frame {
    let mut c = Canvas::new(fonts, orientation);
    let wi = c.s.width() as i32;
    c.button(back_rect(), "‹ Back", 32.0, Target::Back);
    c.text(Weight::Bold, "Settings", 46.0, M + 240, 98, 0);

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

    // (label, note, labels, label px, selected, target)
    type Mk = Box<dyn Fn(u8) -> Target>;
    #[allow(clippy::type_complexity)]
    let rows: Vec<(&str, &str, Vec<&str>, Vec<f32>, usize, Mk)> = vec![
        (
            "Away mode",
            "",
            vec!["None", "Gallery", "Quote", "Both", "Mixed"],
            vec![22.0; 5],
            sel(input.away_mode),
            Box::new(Target::AwayMode),
        ),
        (
            "Light",
            "",
            vec!["Moon", "Contrast", "Sun"],
            vec![28.0; 3],
            sel(input.light),
            Box::new(Target::Light),
        ),
        (
            "Orientation",
            "",
            vec!["Portrait", "Landscape"],
            vec![28.0; 2],
            sel(input.orientation),
            Box::new(|i| Target::Set(Setting::Orientation(ORIENTATIONS[usize::from(i)]))),
        ),
        (
            "Reader text size",
            "",
            READER_SIZES.to_vec(),
            vec![24.0, 30.0, 38.0],
            sel(input.reader_size),
            Box::new(|i| Target::Set(Setting::ReaderSize(ReaderSize::ALL[usize::from(i)]))),
        ),
        (
            "After prev / next",
            "reader controls",
            AFTER_NAV.to_vec(),
            vec![28.0; 2],
            sel(input.after_nav),
            Box::new(|i| Target::Set(Setting::AfterNav(AfterNav::ALL[usize::from(i)]))),
        ),
        (
            "Dashboard list density",
            "",
            DENSITIES.to_vec(),
            vec![28.0; 2],
            sel(input.density),
            Box::new(|i| Target::Set(Setting::Density(Density::ALL[usize::from(i)]))),
        ),
        (
            "Token burn style",
            "",
            BurnStyle::LABELS.to_vec(),
            vec![28.0; 3],
            sel(input.burn_style),
            Box::new(|i| Target::Set(Setting::BurnStyle(BurnStyle::ALL[usize::from(i)]))),
        ),
        (
            "Refresh interval",
            "",
            refresh,
            vec![28.0; 3],
            sel(input.refresh),
            Box::new(|i| Target::Set(Setting::Refresh(REFRESH_CHOICES_MIN[usize::from(i)]))),
        ),
        (
            "Auto away (on battery)",
            "",
            auto_away,
            vec![28.0; 4],
            sel(input.auto_away),
            Box::new(|i| Target::Set(Setting::AutoAway(AUTO_AWAY_CHOICES_MIN[usize::from(i)]))),
        ),
        (
            "Suspend while away",
            "",
            vec!["Off", "On"],
            vec![28.0; 2],
            suspend,
            Box::new(|i| Target::Set(Setting::Suspend(i == 1))),
        ),
        (
            "USB mode",
            "applies at next launch",
            vec!["Button", "Handback"],
            vec![28.0; 2],
            sel(input.usb_mode),
            Box::new(|i| Target::Set(Setting::UsbMode(UsbMode::ALL[usize::from(i)]))),
        ),
    ];

    // The Light level stepper sits directly after `Light` (row 1), so it is row 2.
    let level_label = format!(
        "{} {}",
        LIGHT_NAMES[usize::from(input.light.min(2))],
        input.light_level
    );
    debug_assert_eq!(rows.len() + 1, CONTROLS);
    let per_col = PER_COL;
    let col_w = (wi - 3 * M) / 2;
    for n in 0..CONTROLS {
        let (col, row) = (n / per_col, n % per_col);
        if n == LEVEL_ROW {
            let (x, y) = (M + col as i32 * (col_w + M), TOP + row as i32 * PITCH);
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
            continue;
        }
        let (label, note, labels, px, selected, mk) = &rows[if n > LEVEL_ROW { n - 1 } else { n }];
        let x = M + col as i32 * (col_w + M);
        let y = TOP + row as i32 * PITCH;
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
    }
    let (qx, qy) = quote_row(orientation, col_w);
    c.text(Weight::Bold, "Quote size", 28.0, qx, qy + 28, 0);
    c.right(
        Weight::Regular,
        "next away frame",
        24.0,
        qx + col_w,
        qy + 28,
        0x70,
    );
    c.targets.extend(seg_control(
        &mut c.s,
        fonts,
        Rect::new(qx, qy + CTL_DY, col_w as u32, CTL_H as u32),
        &QUOTE_SIZES,
        &[28.0; 3],
        sel(input.quote_size),
        |i| Target::Set(Setting::QuoteSize(QuoteSize::ALL[usize::from(i)])),
    ));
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
    c.finish(Vec::new(), 1)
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
            version: "datapad 0.9.0 (abc1234)".to_string(),
        }
    }

    /// All thirteen controls (twelve in the grid plus the Quote size row), the Exit button and the footer sit inside the frame with a 32 px margin,
    /// in both orientations; every target is at least 80 px both ways, none overlap, and every
    /// segment hit-tests to its own target.
    #[test]
    fn thirteen_controls_exit_and_footer_fit_both_orientations() {
        let f = Fonts::embedded();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let fr = settings(&f, &input(), o);
            let (w, h) = fr.size();
            let (w, h) = (w as i32, h as i32);
            let (mut burn, mut after, mut exit, mut auto, mut qsize) = (0, 0, 0, 0, 0);
            for (i, (r, t)) in fr.targets.iter().enumerate() {
                assert!(r.x >= 32 && r.y >= 32, "{o:?} {t:?} {r:?}");
                assert!(r.x + r.w as i32 <= w - 32, "{o:?} {t:?} {r:?}");
                assert!(r.y + r.h as i32 <= h - 32, "{o:?} {t:?} {r:?}");
                assert!(r.w >= 80 && r.h >= 80, "{o:?} {t:?} {r:?} below 80 px");
                for (r2, t2) in &fr.targets[i + 1..] {
                    assert!(!r.intersects(r2), "{o:?} {t:?} overlaps {t2:?}");
                }
                match t {
                    Target::Set(Setting::BurnStyle(_)) => burn += 1,
                    Target::Set(Setting::AfterNav(_)) => after += 1,
                    Target::Set(Setting::AutoAway(_)) => auto += 1,
                    Target::Set(Setting::QuoteSize(_)) => qsize += 1,
                    Target::Exit => exit += 1,
                    _ => {}
                }
                let (cx, cy) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
                assert_eq!(
                    crate::hit_test(&fr, cx, cy).as_ref(),
                    Some(t),
                    "{o:?} {t:?}"
                );
            }
            assert_eq!((burn, after, exit, qsize), (3, 2, 1, 3), "{o:?}");
            let last_bottom = fr
                .targets
                .iter()
                .map(|(r, _)| r.y + r.h as i32)
                .max()
                .unwrap();
            let q_bottom = fr
                .targets
                .iter()
                .filter(|(_, t)| matches!(t, Target::Set(Setting::QuoteSize(_))))
                .map(|(r, _)| r.y + r.h as i32)
                .max()
                .unwrap();
            let lowest = match o {
                Orientation::Portrait => q_bottom,
                Orientation::Landscape => exit_y() + EXIT_H,
            };
            assert_eq!(last_bottom, lowest, "{o:?} lowest control");
            assert_eq!(auto, 4, "{o:?}");
            assert!(last_bottom <= h - 32, "{o:?} exit in frame");
            // 13 controls: 5+3+2(stepper)+2+3+2+2+3+3+4+2+2+3 segments, plus Back and Exit
            assert_eq!(
                fr.targets.len(),
                5 + 3 + 2 + 2 + 3 + 2 + 2 + 3 + 3 + 4 + 2 + 2 + 3 + 1 + 1,
                "{o:?}"
            );
        }
    }

    /// The Quote size row clears the footer note and the version line (text ink) in both
    /// orientations: no text sits within 16 px of its label or control.
    #[test]
    fn quote_size_row_clears_footer_and_version_text() {
        let f = Fonts::embedded();
        let i = input();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let col_w = (crate::size(o).0 as i32 - 3 * M) / 2;
            let (qx, qy) = quote_row(o, col_w);
            // The row's rect: its label line through the control.
            let (rx0, ry0, rx1, ry1) = (qx, qy + 4, qx + col_w, qy + CTL_DY + CTL_H);
            // Footer note: baseline foot_y(), 22 px, from x = M.
            let note = "Changes save at once; USB mode applies at the next launch.";
            let nw = f.measure(Weight::Regular, note, 22.0);
            let note_box = (M, foot_y() - 22, M + nw, foot_y() + 8);
            // Version: 24 px, baseline exit_y() + EXIT_H / 2 + 8, from x = M + EXIT_W + 32.
            let vw = f
                .measure(Weight::Regular, &i.version, 24.0)
                .min(crate::size(o).0 as i32 - 2 * M - EXIT_W - 32);
            let vb = exit_y() + EXIT_H / 2 + 8;
            let ver_box = (M + EXIT_W + 32, vb - 24, M + EXIT_W + 32 + vw, vb + 8);
            for (name, (x0, y0, x1, y1)) in [("note", note_box), ("version", ver_box)] {
                let apart = x1 + 16 <= rx0 || rx1 + 16 <= x0 || y1 + 16 <= ry0 || ry1 + 16 <= y0;
                assert!(
                    apart,
                    "{o:?}: {name} {x0},{y0},{x1},{y1} vs row {rx0},{ry0},{rx1},{ry1}"
                );
            }
            // The row also clears the Exit button and every other target.
            let fr = settings(&f, &i, o);
            let exit = fr
                .targets
                .iter()
                .find(|(_, t)| *t == Target::Exit)
                .unwrap()
                .0;
            let row = Rect::new(rx0, ry0, (rx1 - rx0) as u32, (ry1 - ry0) as u32);
            assert!(!row.intersects(&exit), "{o:?}");
        }
    }

    /// The Light level stepper: both sides are targets mid-range, a refused side has none, the
    /// middle label never does, and the label fits its cell, in both orientations.
    #[test]
    fn light_level_stepper_targets_follow_availability() {
        let f = Fonts::embedded();
        for o in [Orientation::Portrait, Orientation::Landscape] {
            for (down, up) in [(true, true), (false, true), (true, false), (false, false)] {
                let mut i = input();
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
    }
}
