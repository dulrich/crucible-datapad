//! Token-burn gauge primitives: a semicircle arc and a ring, drawn per pixel, 4x4
//! supersampling only the pixels on a boundary, over a light track, plus the [`BurnStyle`] choice.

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

    /// The segment index (`Setting::BurnStyle`).
    pub fn index(self) -> u8 {
        match self {
            BurnStyle::Arc => 0,
            BurnStyle::Ring => 1,
            BurnStyle::Bars => 2,
        }
    }

    pub fn label(self) -> &'static str {
        Self::LABELS[usize::from(self.index())]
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
/// Pixel-centre margin (1/8 px) beyond the farthest subsample (about 4.2) for edge classification.
const EDGE8: i64 = 5;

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
    let ri = r - band;
    // Geometry in 1/8 px: a pixel centre is (8 dx, 8 dy) from the gauge centre and its 4x4
    // subsamples sit at odd offsets within +-3 (so +-0.53 px at most from the centre).
    let (r8, ri8) = (i64::from(r) * 8, i64::from(ri) * 8);
    let (out_hi, in_hi) = (sq(r8 + EDGE8), sq(r8 - EDGE8));
    let (out_lo, in_lo) = (
        if ri8 > EDGE8 { sq(ri8 - EDGE8) } else { -1 },
        sq(ri8 + EDGE8),
    );
    // Angular half-extent of a pixel at the smallest radius it can be at, in fractions of the sweep.
    let sweep = if semi { PI } else { 2.0 * PI };
    // A band reaching the centre has no small-angle bound: every in-band pixel is then supersampled.
    let mg = if ri < 3 {
        2.0
    } else {
        0.7 / (f64::from(ri) - 0.7) / sweep
    };
    for py in y0..=y1 {
        let dy = cy - py;
        if semi && dy < 0 {
            continue;
        }
        for px in (cx - r - 1)..=(cx + r + 1) {
            if px < 0 || py < 0 {
                continue;
            }
            let Some(under) = s.pixel(px as u32, py as u32) else {
                continue;
            };
            let dx = px - cx;
            let d8 = sq(i64::from(dx) * 8) + sq(i64::from(dy) * 8);
            if d8 > out_hi || d8 < out_lo {
                continue;
            }
            // The fill state of the pixel centre, `None` when a subsample could differ.
            let a = if semi {
                f64::from(dy).atan2(-f64::from(dx)) / PI
            } else {
                let a = f64::from(dx).atan2(f64::from(dy));
                (if a < 0.0 { a + 2.0 * PI } else { a }) / (2.0 * PI)
            };
            let wrap = !semi && (a < mg || a > 1.0 - mg);
            let state = if wrap {
                None
            } else if a + mg <= frac {
                Some(fill)
            } else if a - mg > frac {
                Some(TRACK)
            } else {
                None
            };
            let solid = d8 <= in_hi && d8 >= in_lo && !(semi && dy == 0);
            if let (true, Some(v)) = (solid, state) {
                s.fill_rect(Rect::new(px, py, 1, 1), v);
                continue;
            }
            let mut sum = 0u32;
            let mut covered = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x8 = i64::from(dx) * 8 + i64::from(2 * sx - 3);
                    let y8 = i64::from(dy) * 8 + i64::from(3 - 2 * sy);
                    let d = sq(x8) + sq(y8);
                    if d > sq(r8) || d < sq(ri8) || (semi && y8 < 0) {
                        sum += u32::from(under);
                        continue;
                    }
                    covered += 1;
                    sum += u32::from(match state {
                        Some(v) => v,
                        None => {
                            let (x, y) = (x8 as f64, y8 as f64);
                            let a = if semi {
                                y.atan2(-x) / PI
                            } else {
                                let a = x.atan2(y);
                                (if a < 0.0 { a + 2.0 * PI } else { a }) / (2.0 * PI)
                            };
                            if a <= frac {
                                fill
                            } else {
                                TRACK
                            }
                        }
                    });
                }
            }
            if covered > 0 {
                s.fill_rect(Rect::new(px, py, 1, 1), (sum / (SS * SS) as u32) as u8);
            }
        }
    }
}

fn sq(v: i64) -> i64 {
    v * v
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

    /// The previous raster (4x4 subsamples of every bbox pixel, `sqrt` and `atan2` each), kept as the
    /// reference the edge-only raster is compared against.
    #[allow(clippy::too_many_arguments)]
    fn draw_gauge_reference(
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

    /// Compare both rasters on a mid-grey surface: (max level diff, differing pixels, written-set
    /// differences, pixels the reference wrote).
    fn compare(
        (cx, cy): (i32, i32),
        (r, band): (i32, i32),
        semi: bool,
        frac: f64,
    ) -> (u8, usize, usize, usize) {
        let (mut old, mut new) = (Surface::new(120, 100, 0x80), Surface::new(120, 100, 0x80));
        draw_gauge_reference(&mut old, cx, cy, r, band, semi, frac, FILL_WEEK);
        draw_gauge(&mut new, cx, cy, r, band, semi, frac, FILL_WEEK);
        let (mut max, mut differ, mut written, mut covered) = (0u8, 0, 0, 0);
        for y in 0..100 {
            for x in 0..120 {
                let (o, n) = (old.pixel(x, y).unwrap(), new.pixel(x, y).unwrap());
                max = max.max(o.abs_diff(n));
                differ += usize::from(o != n);
                // Grey 0x80 is never a blend result away from the edges, so a changed pixel is a write.
                covered += usize::from(o != 0x80);
                written += usize::from((o != 0x80) != (n != 0x80));
            }
        }
        (max, differ, written, covered)
    }

    #[test]
    fn edge_raster_matches_the_reference_over_a_sweep() {
        let sizes = [
            (ARC_R, ARC_BAND),
            (RING_R, RING_BAND),
            (10, 3),
            (30, 12),
            (14, 14),
            (8, 1),
        ];
        let fracs = [
            0.0, 0.01, 0.24, 0.25, 0.26, 0.4, 0.49, 0.5, 0.51, 0.74, 0.75, 0.76, 0.99, 1.0,
        ];
        // Centred, half-pixel-ish offsets, and clipped at the top-left / right / bottom edges.
        let centres = [(60, 50), (61, 49), (3, 4), (-5, 10), (115, 95), (60, 2)];
        let mut cases = 0;
        for &(r, band) in &sizes {
            for semi in [true, false] {
                for &frac in &fracs {
                    for &c in &centres {
                        let (max, differ, written, covered) = compare(c, (r, band), semi, frac);
                        let tag = format!("r={r} band={band} semi={semi} frac={frac} c={c:?}");
                        assert!(max <= 16, "{tag}: max diff {max}");
                        assert!(
                            differ * 100 <= covered,
                            "{tag}: {differ} of {covered} differ"
                        );
                        assert!(
                            written * 100 <= covered,
                            "{tag}: {written} written-set diffs"
                        );
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 6 * 2 * 14 * 6);
    }

    #[test]
    fn edge_raster_is_exact_without_a_fill_edge() {
        // frac 1 on a ring and a semi has no interior angle edge except the ring's wrap pixels.
        let (max, differ, ..) = compare((60, 50), (ARC_R, ARC_BAND), true, 1.0);
        assert_eq!((max, differ), (0, 0));
    }
}
