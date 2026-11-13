//! Software orientation: a coordinate transform between logical and physical pixels plus an
//! [`Oriented`] screen wrapper that rotates the presented surface and the EPDC update rects.
//! The physical fb geometry (portrait on the PW3) still comes from the backend; the fb `rotate` is
//! never written.

use crate::abi::{UpdateMode, Waveform};
use crate::{Geometry, Rect, Result, Screen, Surface, WaitOutcome, WHITE};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    #[default]
    Portrait,
    Landscape,
}

/// Landscape direction. `true`: the logical image is turned 90° clockwise onto the portrait panel,
/// so the logical top edge lies along the physical right edge (logical (0,0) is physical top-right).
/// Unverified against the device's natural landscape; WP-6 flips this one constant if it is wrong.
pub const LANDSCAPE_CLOCKWISE: bool = true;

impl Orientation {
    /// Logical (width, height) for a physical (portrait) size.
    pub fn logical_size(self, phys_w: u32, phys_h: u32) -> (u32, u32) {
        match self {
            Orientation::Portrait => (phys_w, phys_h),
            Orientation::Landscape => (phys_h, phys_w),
        }
    }

    pub fn toggled(self) -> Orientation {
        match self {
            Orientation::Portrait => Orientation::Landscape,
            Orientation::Landscape => Orientation::Portrait,
        }
    }
}

fn sat(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Logical point to physical point (`phys_w` x `phys_h` is the portrait panel). Never panics.
pub fn to_physical_point(o: Orientation, phys_w: u32, phys_h: u32, x: i32, y: i32) -> (i32, i32) {
    let (x, y, pw, ph) = (x as i64, y as i64, phys_w as i64, phys_h as i64);
    match o {
        Orientation::Portrait => (sat(x), sat(y)),
        Orientation::Landscape if LANDSCAPE_CLOCKWISE => (sat(pw - 1 - y), sat(x)),
        Orientation::Landscape => (sat(y), sat(ph - 1 - x)),
    }
}

/// Physical point to logical point; the inverse of [`to_physical_point`]. Never panics.
pub fn to_logical_point(o: Orientation, phys_w: u32, phys_h: u32, x: i32, y: i32) -> (i32, i32) {
    let (x, y, pw, ph) = (x as i64, y as i64, phys_w as i64, phys_h as i64);
    match o {
        Orientation::Portrait => (sat(x), sat(y)),
        Orientation::Landscape if LANDSCAPE_CLOCKWISE => (sat(y), sat(pw - 1 - x)),
        Orientation::Landscape => (sat(ph - 1 - y), sat(x)),
    }
}

/// Logical rect to the physical rect covering the same pixels. Never panics.
pub fn to_physical_rect(o: Orientation, phys_w: u32, phys_h: u32, r: Rect) -> Rect {
    let (x, y, w, h) = (r.x as i64, r.y as i64, r.w as i64, r.h as i64);
    let (pw, ph) = (phys_w as i64, phys_h as i64);
    match o {
        Orientation::Portrait => r,
        Orientation::Landscape if LANDSCAPE_CLOCKWISE => {
            Rect::new(sat(pw - y - h), sat(x), r.h, r.w)
        }
        Orientation::Landscape => Rect::new(sat(y), sat(ph - x - w), r.h, r.w),
    }
}

/// Physical rect to logical rect; the inverse of [`to_physical_rect`]. Never panics.
pub fn to_logical_rect(o: Orientation, phys_w: u32, phys_h: u32, r: Rect) -> Rect {
    let (x, y, w, h) = (r.x as i64, r.y as i64, r.w as i64, r.h as i64);
    let (pw, ph) = (phys_w as i64, phys_h as i64);
    match o {
        Orientation::Portrait => r,
        Orientation::Landscape if LANDSCAPE_CLOCKWISE => {
            Rect::new(sat(y), sat(pw - x - w), r.h, r.w)
        }
        Orientation::Landscape => Rect::new(sat(ph - y - h), sat(x), r.h, r.w),
    }
}

/// A screen seen through an orientation: `geometry` is logical, `present` takes a logical surface and
/// rect, `send_update` a logical rect. Portrait passes everything through unchanged.
pub struct Oriented<S: Screen> {
    inner: S,
    orientation: Orientation,
    scratch: Option<Surface>,
}

impl<S: Screen> Oriented<S> {
    pub fn new(inner: S, orientation: Orientation) -> Oriented<S> {
        Oriented {
            inner,
            orientation,
            scratch: None,
        }
    }

    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    pub fn set_orientation(&mut self, o: Orientation) {
        self.orientation = o;
    }

    pub fn inner(&self) -> &S {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }

    fn phys(&self) -> (u32, u32) {
        let g = self.inner.geometry();
        (g.width, g.height)
    }
}

impl<S: Screen> Screen for Oriented<S> {
    fn geometry(&self) -> Geometry {
        let g = self.inner.geometry();
        match self.orientation {
            Orientation::Portrait => g,
            Orientation::Landscape => Geometry {
                width: g.height,
                height: g.width,
                stride: g.height,
            },
        }
    }

    fn present(&mut self, surface: &Surface, rect: Rect) -> Result<()> {
        if self.orientation == Orientation::Portrait {
            return self.inner.present(surface, rect);
        }
        let o = self.orientation;
        let (pw, ph) = self.phys();
        let (lw, lh) = o.logical_size(pw, ph);
        let Some((x, y, w, h)) = rect.clip(surface.width().min(lw), surface.height().min(lh))
        else {
            return Ok(());
        };
        let fits = self
            .scratch
            .as_ref()
            .is_some_and(|s| s.width() == pw && s.height() == ph);
        if !fits {
            self.scratch = Some(Surface::new(pw, ph, WHITE));
        }
        let scratch = self.scratch.as_mut().expect("scratch allocated");
        let ss = surface.stride() as usize;
        let src = surface.data();
        let ds = scratch.stride() as usize;
        let dst = scratch.data_mut();
        for ly in y..y + h {
            for lx in x..x + w {
                let (px, py) = to_physical_point(o, pw, ph, lx as i32, ly as i32);
                dst[py as usize * ds + px as usize] = src[ly * ss + lx];
            }
        }
        let prect = to_physical_rect(o, pw, ph, Rect::new(x as i32, y as i32, w as u32, h as u32));
        let scratch = self.scratch.as_ref().expect("scratch allocated");
        self.inner.present(scratch, prect)
    }

    fn send_update(
        &mut self,
        rect: Rect,
        waveform: Waveform,
        mode: UpdateMode,
        marker: u32,
    ) -> Result<i32> {
        let (pw, ph) = self.phys();
        let prect = to_physical_rect(self.orientation, pw, ph, rect);
        self.inner.send_update(prect, waveform, mode, marker)
    }

    fn wait(&mut self, marker: u32, timeout: Duration) -> Result<WaitOutcome> {
        self.inner.wait(marker, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Software;

    const PW: u32 = 1072;
    const PH: u32 = 1448;

    #[test]
    fn point_and_rect_round_trip_both_orientations() {
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let (lw, lh) = o.logical_size(PW, PH);
            let (lw, lh) = (lw as i32, lh as i32);
            for (x, y) in [
                (0, 0),
                (lw - 1, 0),
                (0, lh - 1),
                (lw - 1, lh - 1),
                (lw / 2, lh / 3),
            ] {
                let (px, py) = to_physical_point(o, PW, PH, x, y);
                assert!((0..PW as i32).contains(&px) && (0..PH as i32).contains(&py));
                assert_eq!(to_logical_point(o, PW, PH, px, py), (x, y), "{o:?}");
                let r = Rect::new(x.min(lw - 10), y.min(lh - 7), 10, 7);
                let pr = to_physical_rect(o, PW, PH, r);
                assert!(pr.x >= 0 && pr.y >= 0);
                assert!(pr.x + pr.w as i32 <= PW as i32 && pr.y + pr.h as i32 <= PH as i32);
                assert_eq!(to_logical_rect(o, PW, PH, pr), r, "{o:?}");
            }
        }
    }

    #[test]
    fn landscape_clockwise_maps_logical_top_left_to_physical_top_right() {
        assert_eq!(
            to_physical_point(Orientation::Landscape, PW, PH, 0, 0),
            if LANDSCAPE_CLOCKWISE {
                (PW as i32 - 1, 0)
            } else {
                (0, PH as i32 - 1)
            }
        );
        // Full logical frame covers the full physical panel.
        assert_eq!(
            to_physical_rect(Orientation::Landscape, PW, PH, Rect::new(0, 0, PH, PW)),
            Rect::new(0, 0, PW, PH)
        );
    }

    #[test]
    fn out_of_range_transforms_never_panic() {
        let r = Rect::new(i32::MAX, i32::MIN, u32::MAX, u32::MAX);
        for o in [Orientation::Portrait, Orientation::Landscape] {
            let _ = to_physical_rect(o, PW, PH, r);
            let _ = to_logical_rect(o, PW, PH, r);
            let _ = to_physical_point(o, PW, PH, i32::MIN, i32::MAX);
            let _ = to_logical_point(o, PW, PH, i32::MAX, i32::MIN);
        }
        let mut sc = Oriented::new(Software::new(8, 12), Orientation::Landscape);
        let s = Surface::new(12, 8, 0);
        sc.present(&s, r).unwrap();
        sc.present(&s, Rect::new(-5, -5, 100, 100)).unwrap();
    }

    #[test]
    fn software_landscape_present_and_update_land_on_physical_pixels() {
        let mut sc = Oriented::new(Software::new(8, 12), Orientation::Landscape);
        assert_eq!((sc.geometry().width, sc.geometry().height), (12, 8));
        let mut s = Surface::new(12, 8, WHITE);
        s.fill_rect(Rect::new(2, 1, 1, 1), 7);
        sc.present(&s, Rect::new(0, 0, 12, 8)).unwrap();
        let (px, py) = to_physical_point(Orientation::Landscape, 8, 12, 2, 1);
        assert_eq!((px, py), if LANDSCAPE_CLOCKWISE { (6, 2) } else { (1, 9) });
        assert_eq!(sc.inner().buffer().pixel(px as u32, py as u32), Some(7));
        let ink = sc
            .inner()
            .buffer()
            .data()
            .iter()
            .filter(|&&b| b != WHITE)
            .count();
        assert_eq!(ink, 1);
        sc.send_update(Rect::new(1, 2, 4, 3), Waveform::Du, UpdateMode::Partial, 9)
            .unwrap();
        let want = if LANDSCAPE_CLOCKWISE {
            Rect::new(3, 1, 3, 4)
        } else {
            Rect::new(2, 7, 3, 4)
        };
        assert_eq!(sc.inner().updates()[0].rect, want);
    }

    #[test]
    fn portrait_passes_through_unchanged() {
        let mut a = Software::new(8, 12);
        let mut b = Oriented::new(Software::new(8, 12), Orientation::Portrait);
        let mut s = Surface::new(8, 12, WHITE);
        s.fill_rect(Rect::new(1, 3, 2, 5), 0);
        let r = Rect::new(1, 2, 5, 6);
        a.present(&s, r).unwrap();
        b.present(&s, r).unwrap();
        a.send_update(r, Waveform::Gc16, UpdateMode::Full, 1)
            .unwrap();
        b.send_update(r, Waveform::Gc16, UpdateMode::Full, 1)
            .unwrap();
        assert_eq!(a.buffer(), b.inner().buffer());
        assert_eq!(a.updates(), b.inner().updates());
    }
}
