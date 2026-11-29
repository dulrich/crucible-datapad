use super::*;

/// A borrowed 8-bit gray bitmap (tightly packed rows) the caller supplies for an image block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gray<'a> {
    pub w: u32,
    pub h: u32,
    pub data: &'a [u8],
}

/// Decode a binary PGM (`P5`, maxval 255, one whitespace byte before the pixels): `(w, h, pixels)`.
/// Anything else (other magic, 16-bit maxval, zero size, a short body) is `None`.
pub fn parse_pgm(b: &[u8]) -> Option<(u32, u32, &[u8])> {
    let (w, h, i) = feeds::pgm::header(b, feeds::pgm::Syntax::Strict)?;
    if w == 0 || h == 0 {
        return None;
    }
    let n = (w as usize).checked_mul(h as usize)?;
    let body = b.get(i..)?;
    (body.len() >= n).then(|| (w, h, &body[..n]))
}

/// Draw an image line: the pixels `pixels` supplies for a found image when their size is the
/// laid-out one, else the framed placeholder at the laid-out height `h` (never a reflow).
pub(super) fn draw_image<'a>(
    g: Geo,
    f: &Fonts,
    s: &mut Surface,
    img: &Img,
    y: i32,
    h: i32,
    pixels: &dyn Fn(&str) -> Option<Gray<'a>>,
) {
    let gray =
        img.src.as_deref().and_then(pixels).filter(|p| {
            p.w == img.w && p.h == img.h && p.data.len() >= p.w as usize * p.h as usize
        });
    match gray {
        Some(p) => {
            // Clip to the page body (an image taller than it cannot be split).
            let rows = p.h.min((g.body_bottom() - y).max(0) as u32);
            let x = g.tx + (MEASURE - p.w as i32) / 2;
            let n = p.w as usize * rows as usize;
            s.blit(&p.data[..n], p.w, rows, x, y);
        }
        None => {
            let r = Rect::new(g.tx, y, MEASURE as u32, h as u32);
            frame_rect(s, r, 3, 0xA0);
            let t = f.ellipsize(Weight::Medium, &img.alt, 26.0, MEASURE - 40);
            let tw = f.measure(Weight::Medium, &t, 26.0);
            f.draw(
                s,
                Weight::Medium,
                &t,
                26.0,
                g.tx + (MEASURE - tw) / 2,
                y + h / 2 + 9,
                0x60,
            );
        }
    }
}
