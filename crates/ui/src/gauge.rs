//! Token-burn gauge primitives: a semicircle arc and a ring, drawn per pixel with 4x4
//! supersampling over a light track, plus the [`BurnStyle`] choice.

use screen::{Rect, Surface};
use std::f64::consts::PI;

/// How the token-burn section draws a percentage (a Settings choice, default [`BurnStyle::Arc`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BurnStyle {
    /// A semicircle filling from the left, over the top.
    #[default]
    Arc,
    /// A ring filling clockwise from 12 o'clock.
    Ring,
    /// A horizontal bar.
    Bars,
}

impl BurnStyle {
    /// The Settings segment labels, in [`BurnStyle::index`] order.
    pub const LABELS: [&'static str; 3] = ["Arc", "Ring", "Bars"];
    pub const ALL: [BurnStyle; 3] = [BurnStyle::Arc, BurnStyle::Ring, BurnStyle::Bars];

    /// The segment index (`Target::SetBurnStyle`).
    pub fn index(self) -> u8 {
        match self {
            BurnStyle::Arc => 0,
            BurnStyle::Ring => 1,
            BurnStyle::Bars => 2,
        }
    }

    /// The style of segment `i`; `None` when out of range.
    pub fn from_index(i: u8) -> Option<BurnStyle> {
        Self::ALL.get(usize::from(i)).copied()
    }
}

/// Gauge grey levels: empty track, weekly fill (dark), 5h fill (light). All at least 4 steps apart.
pub(crate) const TRACK: u8 = 0xE0;
pub(crate) const FILL_WEEK: u8 = 0x30;
pub(crate) const FILL_5H: u8 = 0x90;

/// Geometry of an arc gauge: outer radius and band thickness; the box is `2r x r`.
pub(crate) const ARC_R: i32 = 26;
pub(crate) const ARC_BAND: i32 = 9;
/// Geometry of a ring gauge (38 px diameter).
pub(crate) const RING_R: i32 = 19;
pub(crate) const RING_BAND: i32 = 6;

const SS: i32 = 4;

/// Draw a supersampled gauge centred on `(cx, cy)`: a band `band` px thick inside radius `r`,
/// `frac` (clamped to 0..=1) of it in `fill` and the rest in [`TRACK`]; pixels outside the band are
/// blended with what is already there. `semi` draws the upper half only, filling from the left;
/// otherwise a full ring filling clockwise from 12 o'clock.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_gauge(
    s: &mut Surface,
    cx: i32,
    cy: i32,
    r: i32,
    band: i32,
    semi: bool,
    frac: f64,
    fill: u8,
) {
    let frac = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (y0, y1) = if semi {
        (cy - r - 1, cy)
    } else {
        (cy - r - 1, cy + r + 1)
    };
    let (rr, ri) = (r as f64, (r - band) as f64);
    for py in y0..=y1 {
        for px in (cx - r - 1)..=(cx + r + 1) {
            if px < 0 || py < 0 {
                continue;
            }
            let Some(under) = s.pixel(px as u32, py as u32) else {
                continue;
            };
            let mut sum = 0u32;
            let mut covered = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f64 + (sx as f64 + 0.5) / SS as f64 - cx as f64 - 0.5;
                    let y = cy as f64 - (py as f64 + (sy as f64 + 0.5) / SS as f64) + 0.5;
                    let d = (x * x + y * y).sqrt();
                    if d > rr || d < ri || (semi && y < 0.0) {
                        sum += u32::from(under);
                        continue;
                    }
                    covered += 1;
                    let a = if semi {
                        y.atan2(-x) / PI
                    } else {
                        let a = x.atan2(y);
                        (if a < 0.0 { a + 2.0 * PI } else { a }) / (2.0 * PI)
                    };
                    sum += u32::from(if a <= frac { fill } else { TRACK });
                }
            }
            if covered > 0 {
                s.fill_rect(Rect::new(px, py, 1, 1), (sum / (SS * SS) as u32) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_index_round_trips() {
        for (i, st) in BurnStyle::ALL.into_iter().enumerate() {
            assert_eq!(st.index() as usize, i);
            assert_eq!(BurnStyle::from_index(i as u8), Some(st));
        }
        assert_eq!(BurnStyle::from_index(3), None);
        assert_eq!(BurnStyle::default(), BurnStyle::Arc);
    }

    #[test]
    fn arc_fills_left_to_right_and_leaves_outside_alone() {
        let mut s = Surface::new(80, 40, 255);
        draw_gauge(&mut s, 40, 30, ARC_R, ARC_BAND, true, 0.5, FILL_WEEK);
        assert_eq!(s.pixel(40 - 22, 28), Some(FILL_WEEK));
        assert_eq!(s.pixel(40 + 21, 28), Some(TRACK));
        assert_eq!(s.pixel(40, 38), Some(255), "below the baseline");
        assert_eq!(s.pixel(40, 25), Some(255), "inside the hole");
    }

    #[test]
    fn ring_fills_clockwise_from_twelve() {
        let mut s = Surface::new(60, 60, 255);
        draw_gauge(&mut s, 30, 30, RING_R, RING_BAND, false, 0.3, FILL_5H);
        assert_eq!(s.pixel(30 + 16, 29), Some(FILL_5H), "3 o'clock");
        assert_eq!(s.pixel(30, 30 + 16), Some(TRACK), "6 o'clock");
        assert_eq!(s.pixel(30 - 16, 29), Some(TRACK), "9 o'clock");
        assert_eq!(s.pixel(30, 30), Some(255), "centre");
    }

    #[test]
    fn out_of_range_fractions_clamp() {
        let mut a = Surface::new(80, 40, 255);
        let mut b = Surface::new(80, 40, 255);
        draw_gauge(&mut a, 40, 30, ARC_R, ARC_BAND, true, 3.0, FILL_WEEK);
        draw_gauge(&mut b, 40, 30, ARC_R, ARC_BAND, true, 1.0, FILL_WEEK);
        assert_eq!(a.data(), b.data());
        draw_gauge(&mut a, 40, 30, ARC_R, ARC_BAND, true, f64::NAN, FILL_WEEK);
    }

    #[test]
    fn near_edge_draws_clip_without_panicking() {
        let mut s = Surface::new(20, 20, 255);
        draw_gauge(&mut s, 2, 2, RING_R, RING_BAND, false, 0.5, FILL_5H);
        draw_gauge(&mut s, 19, 19, ARC_R, ARC_BAND, true, 0.5, FILL_5H);
    }
}
