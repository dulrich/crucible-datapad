//! The Settings frame: one segmented control per setting. Pure drawing + hit targets; each
//! segment's target carries its index, and the device applies it.

use crate::controls::{outline_button, seg_control};
use crate::text::{Fonts, Weight};
use crate::{size, Frame, Orientation, Target, DENSITIES, READER_SIZES, REFRESH_CHOICES_MIN};
use screen::{Rect, Surface};

const M: i32 = 40;
const TOP: i32 = 176;
/// Vertical pitch of one setting (label line + 72 px control).
const PITCH: i32 = 140;
const CTL_H: i32 = 72;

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
}

/// Draw Settings for `orientation`: portrait stacks the eight controls in one column, landscape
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
    let (col_w, per_col) = if landscape {
        ((wi - 3 * M) / 2, 4)
    } else {
        (wi - 2 * M, rows.len())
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
            Rect::new(x, y + 42, col_w as u32, CTL_H as u32),
            labels,
            px,
            *selected,
            mk,
        ));
    }
    let foot_y = TOP + per_col as i32 * PITCH + 24;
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
