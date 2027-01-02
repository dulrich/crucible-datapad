//! The Settings frame: one row per setting, an `Exit Datapad` button and the version line. Pure drawing + hit targets; each segment's target carries its value, and the device
//! applies it.

use crate::canvas::Canvas;
use crate::controls::{seg_control, step_control, toggle_button, Segment};
use crate::reader::back_rect;
use crate::text::{Fonts, Weight};
use crate::{
    AfterNav, BurnStyle, Density, Frame, Orientation, QuoteSize, ReaderSize, Setting, Target,
    UsbMode, AUTO_AWAY_CHOICES_MIN, REFRESH_CHOICES_MIN,
};
use screen::Rect;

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
/// Columns of rows on every tab, in both orientations.
const COLS: usize = 2;
/// Exit button size and the gap below the footer note.
const EXIT_W: i32 = 360;
const EXIT_H: i32 = 80;
const EXIT_GAP: i32 = 24;
/// Gap from the last control row's pitch cell to the footer baseline.
const FOOT_GAP: i32 = 40;

/// Label size of a segment.
const SEG_PX: f32 = 28.0;
/// The stepper's centre label size.
const LEVEL_PX: f32 = 24.0;

/// Bottom of a tab's `rows` rows.
fn rows_bottom(rows: usize) -> i32 {
    TOP + rows.div_ceil(COLS) as i32 * PITCH
}

/// Baseline of the System tab's footer note, under rows ending at `bottom`.
fn foot_y(bottom: i32) -> i32 {
    bottom + FOOT_GAP
}

/// The `Exit Datapad` button's top.
fn exit_y(bottom: i32) -> i32 {
    foot_y(bottom) + EXIT_GAP
}

/// Quote-set toggles shown on the Away tab (two rows of three).
pub const QUOTE_SET_SLOTS: usize = 6;
const SET_COLS: usize = 3;
/// Gap between toggles, both ways.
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

/// A front-light preset, in segment order (`Target::Light` carries the position).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightPreset {
    Moon,
    Contrast,
    Sun,
}

impl LightPreset {
    pub const ALL: [LightPreset; 3] = [LightPreset::Moon, LightPreset::Contrast, LightPreset::Sun];

    pub fn label(self) -> &'static str {
        match self {
            LightPreset::Moon => "Moon",
            LightPreset::Contrast => "Contrast",
            LightPreset::Sun => "Sun",
        }
    }
}

/// What the away screen shows, in segment order (`Target::AwayMode` carries the position).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwayChoice {
    None,
    Gallery,
    Quote,
    Both,
    Mixed,
}

impl AwayChoice {
    pub const ALL: [AwayChoice; 5] = [
        AwayChoice::None,
        AwayChoice::Gallery,
        AwayChoice::Quote,
        AwayChoice::Both,
        AwayChoice::Mixed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AwayChoice::None => "None",
            AwayChoice::Gallery => "Gallery",
            AwayChoice::Quote => "Quote",
            AwayChoice::Both => "Both",
            AwayChoice::Mixed => "Mixed",
        }
    }
}

/// The values Settings shows as selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsInput {
    pub away_mode: AwayChoice,
    pub light: LightPreset,
    /// The selected preset's level (the Light level stepper shows it).
    pub light_level: u8,
    /// Whether a `−` / `+` step of the selected preset is accepted (a refused side is not a target).
    pub light_down: bool,
    pub light_up: bool,
    pub orientation: Orientation,
    pub reader_size: ReaderSize,
    pub density: Density,
    /// Minutes; a value not in [`REFRESH_CHOICES_MIN`] shows no selected segment.
    pub refresh_min: u32,
    /// Minutes (`0` = off); a value not in [`AUTO_AWAY_CHOICES_MIN`] (a custom config value) shows no selected segment.
    pub auto_away_min: u8,
    pub suspend: bool,
    pub usb_mode: UsbMode,
    pub burn_style: BurnStyle,
    pub after_nav: AfterNav,
    pub quote_size: QuoteSize,
    /// The Away tab's quote-set toggles: label and on/off, in display order; at most
    /// [`QUOTE_SET_SLOTS`] are drawn. Empty draws nothing.
    pub quote_sets: Vec<(String, bool)>,
    /// The tab shown.
    pub tab: SettingsTab,
    /// The version line, e.g. `datapad 0.9.0 (abc1234)`.
    pub version: String,
}

/// One setting: its label line (with an optional grey note on the right) and its control.
struct Row {
    label: &'static str,
    note: &'static str,
    control: Control,
}

enum Control {
    /// One segment per choice; `selected` is `None` when the value in force is not a choice.
    Choice {
        segments: Vec<Segment>,
        selected: Option<usize>,
    },
    /// The light level: `−` and `+` are live where `allowed`.
    LightStep { level: String, allowed: [bool; 2] },
}

impl Row {
    /// A row with one segment per value of `all`, the one equal to `value` selected.
    fn choice<T: Copy + PartialEq>(
        label: &'static str,
        all: &[T],
        value: T,
        segment: impl Fn(T) -> Segment,
    ) -> Row {
        Row {
            label,
            note: "",
            control: Control::Choice {
                segments: all.iter().map(|&v| segment(v)).collect(),
                selected: all.iter().position(|&v| v == value),
            },
        }
    }

    fn note(self, note: &'static str) -> Row {
        Row { note, ..self }
    }
}

/// A segment that picks the setting value `s`.
fn set(label: impl Into<String>, s: Setting) -> Segment {
    Segment::new(label, SEG_PX, Target::Set(s))
}

/// The rows of the tab shown, in display order.
fn rows(input: &SettingsInput) -> Vec<Row> {
    match input.tab {
        SettingsTab::Reading => reading_rows(input),
        SettingsTab::Away => away_rows(input),
        SettingsTab::System => system_rows(input),
    }
}

fn reading_rows(input: &SettingsInput) -> Vec<Row> {
    vec![
        Row::choice(
            "Reader text size",
            &ReaderSize::ALL,
            input.reader_size,
            |v| {
                // Each label previews its size.
                let px = match v {
                    ReaderSize::Small => 24.0,
                    ReaderSize::Medium => 30.0,
                    ReaderSize::Large => 38.0,
                };
                Segment::new(v.label(), px, Target::Set(Setting::ReaderSize(v)))
            },
        ),
        Row::choice("Light", &LightPreset::ALL, input.light, |v| {
            Segment::new(v.label(), SEG_PX, Target::Light(v as u8))
        }),
        Row {
            label: "Light level",
            note: "",
            control: Control::LightStep {
                level: format!("{} {}", input.light.label(), input.light_level),
                allowed: [input.light_down, input.light_up],
            },
        },
        Row::choice("Orientation", &Orientation::ALL, input.orientation, |v| {
            let label = match v {
                Orientation::Portrait => "Portrait",
                Orientation::Landscape => "Landscape",
            };
            set(label, Setting::Orientation(v))
        }),
        Row::choice("After prev / next", &AfterNav::ALL, input.after_nav, |v| {
            set(v.label(), Setting::AfterNav(v))
        })
        .note("reader controls"),
        Row::choice(
            "Dashboard list density",
            &Density::ALL,
            input.density,
            |v| set(v.label(), Setting::Density(v)),
        ),
    ]
}

fn away_rows(input: &SettingsInput) -> Vec<Row> {
    vec![
        Row::choice("Away mode", &AwayChoice::ALL, input.away_mode, |v| {
            Segment::new(v.label(), 22.0, Target::AwayMode(v as u8))
        }),
        Row::choice("Quote size", &QuoteSize::ALL, input.quote_size, |v| {
            set(v.name(), Setting::QuoteSize(v))
        })
        .note("next away frame"),
        Row::choice(
            "Auto away (on battery)",
            &AUTO_AWAY_CHOICES_MIN,
            input.auto_away_min,
            |m| {
                let label = match m {
                    0 => "Off".to_string(),
                    _ => format!("{m} min"),
                };
                set(label, Setting::AutoAway(m))
            },
        ),
        Row::choice("Suspend while away", &[false, true], input.suspend, |on| {
            set(if on { "On" } else { "Off" }, Setting::Suspend(on))
        }),
    ]
}

fn system_rows(input: &SettingsInput) -> Vec<Row> {
    vec![
        Row::choice(
            "Refresh interval",
            &REFRESH_CHOICES_MIN,
            input.refresh_min,
            |m| set(format!("{m} min"), Setting::Refresh(m)),
        ),
        Row::choice("Token burn style", &BurnStyle::ALL, input.burn_style, |v| {
            set(v.label(), Setting::BurnStyle(v))
        }),
        Row::choice("USB mode", &UsbMode::ALL, input.usb_mode, |v| {
            set(v.label(), Setting::UsbMode(v))
        })
        .note("applies at next launch"),
    ]
}

/// Draw Settings for `orientation`: the title, a tab strip ([`SettingsTab`]) and the selected tab's rows in two columns, then what the tab carries below them: the quote-set toggles (Away), or the footer note, `Exit Datapad` and the version line (System).
pub fn settings(fonts: &Fonts, input: &SettingsInput, orientation: Orientation) -> Frame {
    let mut c = Canvas::new(fonts, orientation);
    let wi = c.s.width() as i32;
    c.button(back_rect(), "‹ Back", 32.0, Target::Back);
    c.text(Weight::Bold, "Settings", 46.0, M + 240, 98, 0);
    c.targets.extend(seg_control(
        &mut c.s,
        fonts,
        Rect::new(M, TAB_Y, (wi - 2 * M) as u32, TAB_H as u32),
        &SettingsTab::ALL.map(|t| Segment::new(t.label(), 30.0, Target::SettingsTab(t))),
        SettingsTab::ALL.iter().position(|&t| t == input.tab),
    ));

    let rows = rows(input);
    draw_rows(&mut c, &rows);
    let bottom = rows_bottom(rows.len());
    match input.tab {
        SettingsTab::Reading => {}
        SettingsTab::Away => draw_quote_sets(&mut c, bottom, &input.quote_sets),
        SettingsTab::System => draw_footer(&mut c, bottom, &input.version),
    }
    c.finish(Vec::new(), 1)
}

/// The rows, filled down the first column, then the second.
fn draw_rows(c: &mut Canvas, rows: &[Row]) {
    let col_w = (c.s.width() as i32 - (COLS as i32 + 1) * M) / COLS as i32;
    let per_col = rows.len().div_ceil(COLS);
    for (n, row) in rows.iter().enumerate() {
        let x = M + (n / per_col) as i32 * (col_w + M);
        let y = TOP + (n % per_col) as i32 * PITCH;
        c.text(Weight::Bold, row.label, 28.0, x, y + 28, 0);
        if !row.note.is_empty() {
            c.right(Weight::Regular, row.note, 24.0, x + col_w, y + 28, 0x70);
        }
        let r = Rect::new(x, y + CTL_DY, col_w as u32, CTL_H as u32);
        c.targets.extend(match &row.control {
            Control::Choice { segments, selected } => {
                seg_control(&mut c.s, c.f, r, segments, *selected)
            }
            Control::LightStep { level, allowed } => {
                step_control(&mut c.s, c.f, r, level, LEVEL_PX, *allowed, |d| {
                    Target::Set(Setting::LightStep(d))
                })
            }
        });
    }
}

/// The quote-set toggles below the Away rows: a label line, then up to two rows of three, full width between the margins. No sets draw nothing.
fn draw_quote_sets(c: &mut Canvas, top: i32, sets: &[(String, bool)]) {
    if sets.is_empty() {
        return;
    }
    c.text(Weight::Bold, "Quote sets", 28.0, M, top + 28, 0);
    let cols = SET_COLS as i32;
    let w = (c.s.width() as i32 - 2 * M - (cols - 1) * SET_GAP) / cols;
    for (i, (label, on)) in sets.iter().take(QUOTE_SET_SLOTS).enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let r = Rect::new(
            M + col * (w + SET_GAP),
            top + CTL_DY + row * (CTL_H + SET_GAP),
            w as u32,
            CTL_H as u32,
        );
        let seg = Segment::new(label, SET_PX, Target::Set(Setting::QuoteSet(i as u8)));
        c.targets.extend(toggle_button(&mut c.s, c.f, r, &seg, *on));
    }
}

/// The System tab's footer: the note, `Exit Datapad` and the version line.
fn draw_footer(c: &mut Canvas, bottom: i32, version: &str) {
    c.text(
        Weight::Regular,
        "Changes save at once; USB mode applies at the next launch.",
        22.0,
        M,
        foot_y(bottom),
        0x70,
    );
    let exit = Rect::new(M, exit_y(bottom), EXIT_W as u32, EXIT_H as u32);
    c.button(exit, "Exit Datapad", 30.0, Target::Exit);
    let w = c.s.width() as i32;
    c.fit(
        Weight::Regular,
        version,
        24.0,
        M + EXIT_W + 32,
        exit_y(bottom) + EXIT_H / 2 + 8,
        w - 2 * M - EXIT_W - 32,
        0x50,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AFTER_NAV;

    fn input() -> SettingsInput {
        SettingsInput {
            away_mode: AwayChoice::None,
            light: LightPreset::Moon,
            light_level: 4,
            light_down: true,
            light_up: true,
            orientation: Orientation::Portrait,
            reader_size: ReaderSize::Medium,
            density: Density::Comfortable,
            refresh_min: 15,
            auto_away_min: 10,
            suspend: true,
            usb_mode: UsbMode::Button,
            burn_style: BurnStyle::Arc,
            after_nav: AfterNav::Show,
            quote_size: QuoteSize::A,
            quote_sets: Vec::new(),
            tab: SettingsTab::System,
            version: "datapad 0.9.0 (abc1234)".to_string(),
        }
    }

    fn with_tab(tab: SettingsTab) -> SettingsInput {
        SettingsInput { tab, ..input() }
    }

    /// The System tab's footer note and version line (text ink) clear every control in both
    /// orientations: no text sits within 16 px of a target, and the version line stays in frame.
    #[test]
    fn system_footer_clears_controls() {
        let f = Fonts::embedded();
        let i = input();
        let bottom = rows_bottom(rows(&i).len());
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let note = "Changes save at once; USB mode applies at the next launch.";
            let nw = f.measure(Weight::Regular, note, 22.0);
            let note_box = (M, foot_y(bottom) - 22, M + nw, foot_y(bottom) + 8);
            let vw = f
                .measure(Weight::Regular, &i.version, 24.0)
                .min(crate::size(o).0 as i32 - 2 * M - EXIT_W - 32);
            let vb = exit_y(bottom) + EXIT_H / 2 + 8;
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

    /// A custom config value is no choice of its row: the row has no selected segment.
    #[test]
    fn a_custom_auto_away_selects_no_segment() {
        let selected = |auto_away_min| {
            let i = SettingsInput {
                auto_away_min,
                ..with_tab(SettingsTab::Away)
            };
            rows(&i)
                .into_iter()
                .find(|r| r.label == "Auto away (on battery)")
                .map(|r| match r.control {
                    Control::Choice { selected, .. } => selected,
                    Control::LightStep { .. } => panic!("a choice row"),
                })
        };
        assert_eq!(selected(10), Some(Some(2)));
        assert_eq!(selected(7), Some(None));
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
