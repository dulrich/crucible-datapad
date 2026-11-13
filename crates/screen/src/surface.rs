//! Owned 8-bpp surface with clipped fill and blit.

use crate::{Error, Result};

/// Rectangle in pixels; origin may be negative (clipped on use).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    /// Intersect with `[0,width) x [0,height)`; `None` if empty. Returns (x, y, w, h).
    pub fn clip(self, width: u32, height: u32) -> Option<(usize, usize, usize, usize)> {
        let x0 = (self.x as i64).max(0);
        let y0 = (self.y as i64).max(0);
        let x1 = (self.x as i64 + self.w as i64).min(width as i64);
        let y1 = (self.y as i64 + self.h as i64).min(height as i64);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((
            x0 as usize,
            y0 as usize,
            (x1 - x0) as usize,
            (y1 - y0) as usize,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Surface {
    width: u32,
    height: u32,
    stride: u32,
    data: Vec<u8>,
}

impl Surface {
    /// New surface filled with `gray`; stride equals width.
    pub fn new(width: u32, height: u32, gray: u8) -> Surface {
        Surface {
            width,
            height,
            stride: width,
            data: vec![gray; width as usize * height as usize],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn stride(&self) -> u32 {
        self.stride
    }
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.data[y as usize * self.stride as usize + x as usize])
    }

    /// Fill `rect` with `gray`, clipped to the surface (out-of-range is a no-op).
    pub fn fill_rect(&mut self, rect: Rect, gray: u8) {
        let Some((x, y, w, h)) = rect.clip(self.width, self.height) else {
            return;
        };
        let stride = self.stride as usize;
        for row in y..y + h {
            self.data[row * stride + x..row * stride + x + w].fill(gray);
        }
    }

    /// Copy a tightly packed `src_w` x `src_h` gray bitmap to (`dst_x`, `dst_y`), clipped.
    /// Errors if `src` is shorter than `src_w * src_h`.
    pub fn blit(
        &mut self,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<()> {
        let need = src_w as usize * src_h as usize;
        if src.len() < need {
            return Err(Error::BadSource(format!(
                "{} bytes for a {src_w}x{src_h} bitmap (need {need})",
                src.len()
            )));
        }
        let Some((x, y, w, h)) =
            Rect::new(dst_x, dst_y, src_w, src_h).clip(self.width, self.height)
        else {
            return Ok(());
        };
        let sx = (x as i64 - dst_x as i64) as usize;
        let sy = (y as i64 - dst_y as i64) as usize;
        let stride = self.stride as usize;
        for r in 0..h {
            let s = (sy + r) * src_w as usize + sx;
            self.data[(y + r) * stride + x..(y + r) * stride + x + w]
                .copy_from_slice(&src[s..s + w]);
        }
        Ok(())
    }

    /// Binary PGM (P5, maxval 255), rows without stride padding.
    pub fn to_pgm_bytes(&self) -> Vec<u8> {
        let mut out = format!("P5\n{} {}\n255\n", self.width, self.height).into_bytes();
        for row in 0..self.height as usize {
            let s = row * self.stride as usize;
            out.extend_from_slice(&self.data[s..s + self.width as usize]);
        }
        out
    }

    pub fn write_pgm(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let p = path.as_ref();
        std::fs::write(p, self.to_pgm_bytes()).map_err(|e| Error::Io(p.display().to_string(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_clips_partial_outside_and_empty() {
        let mut s = Surface::new(4, 3, 255);
        s.fill_rect(Rect::new(-2, -1, 4, 2), 0);
        assert_eq!(s.pixel(0, 0), Some(0));
        assert_eq!(s.pixel(1, 0), Some(0));
        assert_eq!(s.pixel(2, 0), Some(255));
        assert_eq!(s.pixel(0, 1), Some(255));
        let before = s.clone();
        s.fill_rect(Rect::new(10, 10, 5, 5), 0);
        s.fill_rect(Rect::new(-9, 0, 3, 3), 0);
        s.fill_rect(Rect::new(1, 1, 0, 5), 0);
        s.fill_rect(Rect::new(1, 1, 5, 0), 0);
        s.fill_rect(Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX), 0);
        assert_eq!(s, before);
    }

    #[test]
    fn blit_clips_and_rejects_short_source() {
        let mut s = Surface::new(4, 3, 255);
        let src = [1, 2, 3, 4, 5, 6];
        s.blit(&src, 3, 2, -1, 2).unwrap();
        // visible: src row 0 cols 1..3 at dst row 2, x 0..2
        assert_eq!(s.pixel(0, 2), Some(2));
        assert_eq!(s.pixel(1, 2), Some(3));
        assert_eq!(s.pixel(2, 2), Some(255));
        assert_eq!(s.pixel(0, 1), Some(255));
        let before = s.clone();
        s.blit(&src, 3, 2, 99, 0).unwrap();
        assert_eq!(s, before);
        assert!(s.blit(&src[..5], 3, 2, 0, 0).is_err());
    }

    #[test]
    fn pgm_header_and_pixels() {
        let mut s = Surface::new(3, 2, 255);
        s.fill_rect(Rect::new(1, 1, 1, 1), 0);
        let b = s.to_pgm_bytes();
        let hdr = b"P5\n3 2\n255\n";
        assert_eq!(&b[..hdr.len()], hdr);
        let px = &b[hdr.len()..];
        assert_eq!(px, &[255, 255, 255, 255, 0, 255]);
    }
}
