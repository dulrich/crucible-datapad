//! The Settings frame: one segmented control per setting. Pure drawing + hit targets; each
//! segment's target carries its index, and the device applies it.

use crate::controls::{outline_button, seg_control};
use crate::text::{Fonts, Weight};
use crate::{
    size, BurnStyle, Frame, Orientation, Target, DENSITIES, READER_SIZES, REFRESH_CHOICES_MIN,
};
use screen::{Rect, Surface};

const M: i32 = 40;
const TOP: i32 = 176;
/// Vertical pitch of one setting (label line + 72 px control, 14 px apart).
const PITCH: i32 = 128;
const CTL_H: i32 = 72;
/// Offset of a control's top from its label baseline row.
const CTL_DY: i32 = 42;
/// Controls in the first landscape column (the rest go in the second).
const LANDSCAPE_PER_COL: usize = 5;
/// Gap from the last control row's pitch cell to the footer baseline.
const FOOT_GAP: i32 = 24;

/// Number of controls Settings lays out.
const CONTROLS: usize = 9;

/// Controls per column: one column in portrait, two in landscape.
fn per_col(orientation: Orientation) -> usize {
    match orientation {
        Orientation::Portrait => CONTROLS,
        Orientation::Landscape => LANDSCAPE_PER_COL,
    }
}

/// Baseline of the footer note.
fn foot_y(orientation: Orientation) -> i32 {
    TOP + per_col(orientation) as i32 * PITCH + FOOT_GAP
}

/// The values Settings shows as selected (indices as in the matching `Target`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsInput {
    /// Away mode 0..=4.
    pub away_mode: u8,
    /// Light 0..=2 (Moon, Contrast, Sun).
    pub light: u8,
    /// 0 portrait, 1 landscape.
    pub orientation: u8,
    /// Index into [`READER_SIZES`].
    pub reader_size: u8,
    /// Index into [`DENSITIES`].
    pub density: u8,
    /// Index into [`REFRESH_CHOICES_MIN`].
    pub refresh: u8,
    pub suspend: bool,
    /// 0 button, 1 handback.
    pub usb_mode: u8,
    /// Index into [`BurnStyle::ALL`] (0 Arc, 1 Ring, 2 Bars).
    pub burn_style: u8,
}

/// Draw Settings for `orientation`: portrait stacks the nine controls in one column, landscape
/// in two. A value outside a control's range leaves every segment of it unselected.
pub fn settings(fonts: &Fonts, input: &SettingsInput, orientation: Orientation) -> Frame {
    let (w, h) = size(orientation);
    let (wi, _hi) = (w as i32, h as i32);
    let mut s = Surface::new(w, h, 255);
    let mut targets = outline_button(
        &mut s,
        fonts,
        Rect::new(M, 40, 200, 80),
        "‹ Back",
        32.0,
        Some(Target::Back),
    );
    fonts.draw(&mut s, Weight::Bold, "Settings", 46.0, M + 240, 98, 0);

    let refresh: Vec<String> = REFRESH_CHOICES_MIN
        .iter()
        .map(|m| format!("{m} min"))
        .collect();
    let refresh: Vec<&str> = refresh.iter().map(String::as_str).collect();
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
            vec![26.0; 5],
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
            Box::new(Target::SetOrientation),
        ),
        (
            "Reader text size",
            "",
            READER_SIZES.to_vec(),
            vec![24.0, 30.0, 38.0],
            sel(input.reader_size),
            Box::new(Target::SetReaderSize),
        ),
        (
            "Dashboard list density",
            "",
            DENSITIES.to_vec(),
            vec![28.0; 2],
            sel(input.density),
            Box::new(Target::SetDensity),
        ),
        (
            "Token burn style",
            "",
            BurnStyle::LABELS.to_vec(),
            vec![28.0; 3],
            sel(input.burn_style),
            Box::new(Target::SetBurnStyle),
        ),
        (
            "Refresh interval",
            "",
            refresh,
            vec![28.0; 3],
            sel(input.refresh),
            Box::new(Target::SetRefresh),
        ),
        (
            "Suspend while away",
            "",
            vec!["Off", "On"],
            vec![28.0; 2],
            suspend,
            Box::new(|i| Target::SetSuspend(i == 1)),
        ),
        (
            "USB mode",
            "applies at next launch",
            vec!["Button", "Handback"],
            vec![28.0; 2],
            sel(input.usb_mode),
            Box::new(Target::SetUsbMode),
        ),
    ];

    let landscape = orientation == Orientation::Landscape;
    debug_assert_eq!(rows.len(), CONTROLS);
    let per_col = per_col(orientation);
    let col_w = if landscape {
        (wi - 3 * M) / 2
    } else {
        wi - 2 * M
    };
    for (n, (label, note, labels, px, selected, mk)) in rows.iter().enumerate() {
        let (col, row) = (n / per_col, n % per_col);
        let x = M + col as i32 * (col_w + M);
        let y = TOP + row as i32 * PITCH;
        fonts.draw(&mut s, Weight::Bold, label, 28.0, x, y + 28, 0);
        if !note.is_empty() {
            fonts.draw_right(&mut s, Weight::Regular, note, 24.0, x + col_w, y + 28, 0x70);
        }
        targets.extend(seg_control(
            &mut s,
            fonts,
            Rect::new(x, y + CTL_DY, col_w as u32, CTL_H as u32),
            labels,
            px,
            *selected,
            mk,
        ));
    }
    let foot_y = foot_y(orientation);
    fonts.draw(
        &mut s,
        Weight::Regular,
        "Changes save at once; USB mode applies at the next launch.",
        22.0,
        M,
        foot_y,
        0x70,
    );
    Frame {
        orientation,
        surface: s,
        dynamic: Vec::new(),
        targets,
        pages: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All nine controls and the footer sit inside the frame with a 32 px margin, in both
    /// orientations, and every segment hit-tests to its own target.
    #[test]
    fn nine_controls_and_footer_fit_both_orientations() {
        let f = Fonts::embedded();
        let input = SettingsInput {
            away_mode: 0,
            light: 0,
            orientation: 0,
            reader_size: 1,
            density: 1,
            refresh: 0,
            suspend: true,
            usb_mode: 0,
            burn_style: 0,
        };
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let fr = settings(&f, &input, o);
            let (w, h) = fr.size();
            let (w, h) = (w as i32, h as i32);
            let mut burn = 0;
            for (r, t) in &fr.targets {
                assert!(r.x >= 32 && r.y >= 32, "{o:?} {t:?} {r:?}");
                assert!(r.x + r.w as i32 <= w - 32, "{o:?} {t:?} {r:?}");
                assert!(r.y + r.h as i32 <= h - 32, "{o:?} {t:?} {r:?}");
                if matches!(t, Target::SetBurnStyle(_)) {
                    burn += 1;
                }
                let (cx, cy) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
                assert_eq!(
                    crate::hit_test(&fr, cx, cy).as_ref(),
                    Some(t),
                    "{o:?} {t:?}"
                );
            }
            assert_eq!(burn, 3, "{o:?}");
            let last_bottom = fr
                .targets
                .iter()
                .map(|(r, _)| r.y + r.h as i32)
                .max()
                .unwrap();
            let foot = foot_y(o);
            assert!(
                foot > last_bottom,
                "{o:?} footer {foot} under controls {last_bottom}"
            );
            assert!(
                foot + 8 <= h - 32,
                "{o:?} footer baseline {foot} in frame {h}"
            );
            // 9 controls: 5+3+2+3+2+3+3+2+2 segments, plus Back
            assert_eq!(
                fr.targets.len(),
                5 + 3 + 2 + 3 + 2 + 3 + 3 + 2 + 2 + 1,
                "{o:?}"
            );
        }
    }
}
