//! The display: framebuffer updates (whole, partial, flash) and the touch-down highlight helpers.

use std::time::{Duration, Instant};

use screen::{Framebuffer, Oriented, Rect, Screen, UpdateMode, Waveform};
use ui::{Frame, Target};

use crate::config::NavPolicy;
use crate::logf;
use crate::sched::Redraw;

const WAIT: Duration = Duration::from_secs(5);

pub struct Display {
    pub fb: Oriented<Framebuffer>,
    pub marker: u32,
    /// Waveform of the minute partials (config `waveforms.clock`).
    pub clock: Waveform,
}

/// When an update was submitted and (if waited on) completed.
#[derive(Clone, Copy, Default)]
pub struct Timing {
    pub submitted: Option<Instant>,
    pub complete: Option<Instant>,
}

impl Display {
    pub fn update(
        &mut self,
        surface: &screen::Surface,
        rect: Rect,
        wf: Waveform,
        mode: UpdateMode,
    ) -> Timing {
        self.marker = self.marker.wrapping_add(1).max(1);
        let m = self.marker;
        let mut t = Timing::default();
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, mode, m))
            .and_then(|_| {
                t.submitted = Some(Instant::now());
                self.fb.wait(m, WAIT)
            });
        match r {
            Ok(_) => t.complete = Some(Instant::now()),
            Err(e) => logf!("display update {rect:?} {wf:?}: {e}"),
        }
        t
    }

    /// Present and submit without waiting on the marker (the touch-down highlight).
    pub fn flash(&mut self, surface: &screen::Surface, rect: Rect, wf: Waveform) {
        self.marker = self.marker.wrapping_add(1).max(1);
        let m = self.marker;
        let r = self
            .fb
            .present(surface, rect)
            .and_then(|_| self.fb.send_update(rect, wf, UpdateMode::Partial, m));
        if let Err(e) = r {
            logf!("display flash {rect:?} {wf:?}: {e}");
        }
    }

    /// The whole frame in one update.
    pub fn whole(&mut self, frame: &Frame, wf: Waveform, mode: UpdateMode) -> Timing {
        let (w, h) = frame.size();
        self.update(&frame.surface, Rect::new(0, 0, w, h), wf, mode)
    }

    pub fn draw(&mut self, frame: &Frame, how: Redraw) {
        match how {
            Redraw::None => {}
            Redraw::Full => {
                self.whole(frame, Waveform::Gc16, UpdateMode::Full);
            }
            Redraw::Partial => {
                for r in &frame.dynamic {
                    self.update(&frame.surface, *r, self.clock, UpdateMode::Partial);
                }
            }
        }
    }
}

/// The next nav redraw's waveform and mode, logged so device observations match the log.
pub fn nav_redraw(p: &mut NavPolicy) -> (Waveform, UpdateMode) {
    let r = p.next();
    match r.1 {
        UpdateMode::Full => logf!("nav redraw: full {:?}", r.0),
        UpdateMode::Partial => logf!("nav redraw: partial {:?}", r.0),
    }
    r
}

/// Invert a `border`-px outline of `r` in place (clipped to the surface). Inversion is its own
/// inverse, so a second call restores the surface.
pub fn invert_outline(s: &mut screen::Surface, r: Rect, border: u32) {
    let (sw, sh) = (s.width() as i32, s.height() as i32);
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = (r.x + r.w as i32).min(sw);
    let y1 = (r.y + r.h as i32).min(sh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let b = border as i32;
    for y in y0..y1 {
        let edge_row = y < r.y + b || y >= r.y + r.h as i32 - b;
        let xs: Vec<i32> = if edge_row {
            (x0..x1).collect()
        } else {
            (x0..x1)
                .filter(|x| *x < r.x + b || *x >= r.x + r.w as i32 - b)
                .collect()
        };
        // Runs of consecutive x, inverted pixel by pixel through one blit per run.
        let mut i = 0;
        while i < xs.len() {
            let start = xs[i];
            let mut row = Vec::new();
            while i < xs.len() && xs[i] == start + row.len() as i32 {
                row.push(255 - s.pixel(xs[i] as u32, y as u32).unwrap_or(255));
                i += 1;
            }
            let _ = s.blit(&row, row.len() as u32, 1, start, y);
        }
    }
}

/// Logs what the device offers for local time, then applies the configured `TZ` override. Runs before
/// The highlightable target rect under a logical touch-down. The exit corner and the page-turn
/// zones are never highlighted (a page-turn zone is a whole side; the turn is its own feedback).
pub fn target_rect(frame: &Frame, x: i32, y: i32) -> Option<Rect> {
    let inside = |r: &Rect| x >= r.x && y >= r.y && x < r.x + r.w as i32 && y < r.y + r.h as i32;
    if inside(&ui::exit_rect(frame.size().0)) {
        return None;
    }
    frame
        .targets
        .iter()
        .find(|(r, _)| inside(r))
        .filter(|(_, t)| !matches!(t, Target::PrevPage | Target::NextPage))
        .map(|(r, _)| *r)
}

/// Milliseconds from `from` to `to`, or "-" when that stage did not happen.
pub fn ms_since(from: Instant, to: Option<Instant>) -> String {
    to.map_or_else(
        || "-".into(),
        |t| t.saturating_duration_since(from).as_millis().to_string(),
    )
}

pub const HIGHLIGHT_PX: u32 = 4;

#[cfg(test)]
mod tests {
    use super::*;
    use screen::Orientation;

    #[test]
    fn highlight_target_and_outline() {
        let r = Rect::new(10, 10, 20, 12);
        let f = Frame {
            orientation: Orientation::Portrait,
            surface: screen::Surface::new(ui::WIDTH, ui::HEIGHT, 255),
            dynamic: Vec::new(),
            targets: vec![
                (r, Target::Back),
                (Rect::new(0, 100, 50, 50), Target::PrevPage),
                (ui::exit_rect(ui::WIDTH), Target::Rotate),
            ],
        };
        assert_eq!(target_rect(&f, 15, 15), Some(r));
        assert_eq!(target_rect(&f, 500, 500), None);
        assert_eq!(target_rect(&f, 20, 120), None, "page-turn zone");
        assert_eq!(
            target_rect(&f, ui::WIDTH as i32 - 5, 5),
            None,
            "exit corner"
        );
        let mut s = f.surface;
        invert_outline(&mut s, r, 4);
        assert_eq!(s.pixel(10, 10), Some(0), "corner");
        assert_eq!(s.pixel(29, 21), Some(0), "far corner");
        assert_eq!(s.pixel(13, 15), Some(0), "left border");
        assert_eq!(s.pixel(14, 15), Some(255), "interior untouched");
        assert_eq!(s.pixel(30, 10), Some(255), "outside untouched");
        invert_outline(&mut s, r, 4);
        assert!(s.data().iter().all(|p| *p == 255), "second call restores");
    }
}
