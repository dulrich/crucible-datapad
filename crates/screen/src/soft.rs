//! In-memory backend for host tests and previews.

use crate::abi::{UpdateMode, Waveform};
use crate::{Error, Geometry, Rect, Result, Screen, Surface, WaitOutcome, WHITE};
use std::time::{Duration, Instant};

/// One recorded `send_update` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateRecord {
    pub rect: Rect,
    pub waveform: Waveform,
    pub mode: UpdateMode,
    pub marker: u32,
}

/// Software screen: `present` copies into an internal white-initialised surface.
pub struct Software {
    buf: Surface,
    updates: Vec<UpdateRecord>,
}

impl Software {
    pub fn new(width: u32, height: u32) -> Software {
        Software {
            buf: Surface::new(width, height, WHITE),
            updates: Vec::new(),
        }
    }

    pub fn updates(&self) -> &[UpdateRecord] {
        &self.updates
    }

    pub fn buffer(&self) -> &Surface {
        &self.buf
    }

    pub fn to_pgm_bytes(&self) -> Vec<u8> {
        self.buf.to_pgm_bytes()
    }

    pub fn write_pgm(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        self.buf.write_pgm(path)
    }
}

impl Screen for Software {
    fn geometry(&self) -> Geometry {
        Geometry {
            width: self.buf.width(),
            height: self.buf.height(),
            stride: self.buf.stride(),
        }
    }

    fn present(&mut self, surface: &Surface, rect: Rect) -> Result<()> {
        let Some((x, y, w, h)) = rect.clip(
            surface.width().min(self.buf.width()),
            surface.height().min(self.buf.height()),
        ) else {
            return Ok(());
        };
        let ss = surface.stride() as usize;
        let mut tmp = Vec::with_capacity(w * h);
        for r in y..y + h {
            tmp.extend_from_slice(&surface.data()[r * ss + x..r * ss + x + w]);
        }
        self.buf.blit(&tmp, w as u32, h as u32, x as i32, y as i32)
    }

    fn send_update(
        &mut self,
        rect: Rect,
        waveform: Waveform,
        mode: UpdateMode,
        marker: u32,
    ) -> Result<i32> {
        let g = self.geometry();
        if rect.x < 0
            || rect.y < 0
            || rect.x as i64 + rect.w as i64 > g.width as i64
            || rect.y as i64 + rect.h as i64 > g.height as i64
        {
            return Err(Error::OutOfBounds(format!(
                "{rect:?} outside {}x{}",
                g.width, g.height
            )));
        }
        self.updates.push(UpdateRecord {
            rect,
            waveform,
            mode,
            marker,
        });
        Ok(0)
    }

    /// Completes immediately with raw 0 (there is no hardware to wait for).
    fn wait(&mut self, _marker: u32, _timeout: Duration) -> Result<WaitOutcome> {
        let t = Instant::now();
        Ok(WaitOutcome {
            raw: 0,
            elapsed: t.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_updates_in_order_and_presents() {
        let mut sw = Software::new(8, 8);
        let mut s = Surface::new(8, 8, WHITE);
        s.fill_rect(Rect::new(0, 0, 2, 2), 0);
        sw.present(&s, Rect::new(0, 0, 8, 8)).unwrap();
        let a = Rect::new(0, 0, 8, 8);
        let b = Rect::new(2, 2, 3, 3);
        sw.send_update(a, Waveform::Gc16, UpdateMode::Full, 1)
            .unwrap();
        sw.send_update(b, Waveform::Raw(77), UpdateMode::Partial, 2)
            .unwrap();
        let u = sw.updates();
        assert_eq!(u.len(), 2);
        assert_eq!(
            (u[0].rect, u[0].marker, u[0].mode),
            (a, 1, UpdateMode::Full)
        );
        assert_eq!((u[1].waveform, u[1].marker), (Waveform::Raw(77), 2));
        assert_eq!(sw.buffer().pixel(1, 1), Some(0));
        assert!(sw
            .send_update(Rect::new(6, 6, 3, 3), Waveform::Du, UpdateMode::Partial, 3)
            .is_err());
        assert!(sw.wait(1, Duration::from_millis(10)).is_ok());
    }
}
