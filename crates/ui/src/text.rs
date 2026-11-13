//! fontdue text: measure, draw (left/right aligned at a baseline), word-wrap, ellipsize.
//! Coverage is blended onto the 8-bit `screen::Surface` (white=255, black=0).

use fontdue::{Font, FontSettings, Metrics};
use screen::Surface;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Bold,
}

type GlyphCache = RefCell<HashMap<(Weight, u32, char), (Metrics, Vec<u8>)>>;

pub struct Fonts {
    regular: Font,
    medium: Font,
    bold: Font,
    /// Rasterized glyphs keyed by (weight, px bits, char). Single-threaded session use only.
    cache: GlyphCache,
}

fn load(bytes: &'static [u8]) -> Font {
    Font::from_bytes(bytes, FontSettings::default()).expect("embedded Inter font parses")
}

impl Fonts {
    /// The embedded Inter Regular/Medium/Bold (OFL 1.1, see `fonts/OFL.txt`).
    pub fn embedded() -> Fonts {
        Fonts {
            regular: load(include_bytes!("../fonts/Inter-Regular.otf")),
            medium: load(include_bytes!("../fonts/Inter-Medium.otf")),
            bold: load(include_bytes!("../fonts/Inter-Bold.otf")),
            cache: RefCell::new(HashMap::new()),
        }
    }

    fn font(&self, w: Weight) -> &Font {
        match w {
            Weight::Regular => &self.regular,
            Weight::Medium => &self.medium,
            Weight::Bold => &self.bold,
        }
    }

    /// Advance width of `s` in whole pixels.
    pub fn measure(&self, w: Weight, s: &str, px: f32) -> i32 {
        let f = self.font(w);
        let cache = self.cache.borrow();
        s.chars()
            .map(|c| match cache.get(&(w, px.to_bits(), c)) {
                Some((m, _)) => m.advance_width,
                None => f.metrics(c, px).advance_width,
            })
            .sum::<f32>()
            .round() as i32
    }

    /// Draw `s` with its baseline at `baseline`, left edge at `x`, in gray `gray`. Returns the width drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        surf: &mut Surface,
        w: Weight,
        s: &str,
        px: f32,
        x: i32,
        baseline: i32,
        gray: u8,
    ) -> i32 {
        let f = self.font(w);
        let mut pen = x as f32;
        for ch in s.chars() {
            let key = (w, px.to_bits(), ch);
            let mut cache = self.cache.borrow_mut();
            let (m, bmp) = cache.entry(key).or_insert_with(|| f.rasterize(ch, px));
            let ox = pen.round() as i32 + m.xmin;
            let oy = baseline - m.height as i32 - m.ymin;
            surf.blend_coverage(bmp, m.width as u32, m.height as u32, ox, oy, gray);
            let adv = m.advance_width;
            drop(cache);
            pen += adv;
        }
        pen.round() as i32 - x
    }

    /// Draw `s` so that its right edge ends at `right`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_right(
        &self,
        surf: &mut Surface,
        w: Weight,
        s: &str,
        px: f32,
        right: i32,
        baseline: i32,
        gray: u8,
    ) {
        let width = self.measure(w, s, px);
        self.draw(surf, w, s, px, right - width, baseline, gray);
    }

    /// Greedy word-wrap into lines no wider than `max_w`; words wider than `max_w` are split by character.
    pub fn wrap(&self, w: Weight, text: &str, px: f32, max_w: i32) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        for word in text.split_whitespace() {
            let candidate = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if self.measure(w, &candidate, px) <= max_w {
                cur = candidate;
                continue;
            }
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            // `word` alone: split by characters if it still does not fit.
            let mut piece = String::new();
            for ch in word.chars() {
                piece.push(ch);
                if self.measure(w, &piece, px) > max_w && piece.chars().count() > 1 {
                    piece.pop();
                    lines.push(std::mem::take(&mut piece));
                    piece.push(ch);
                }
            }
            cur = piece;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        lines
    }

    /// `s` unchanged if it fits in `max_w`, else truncated with a trailing ellipsis that fits.
    pub fn ellipsize(&self, w: Weight, s: &str, px: f32, max_w: i32) -> String {
        if self.measure(w, s, px) <= max_w {
            return s.to_string();
        }
        let chars: Vec<char> = s.chars().collect();
        for n in (0..chars.len()).rev() {
            let mut t: String = chars[..n].iter().collect();
            t = t.trim_end().to_string();
            t.push('…');
            if self.measure(w, &t, px) <= max_w {
                return t;
            }
        }
        "…".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_never_exceeds_max_width() {
        let f = Fonts::embedded();
        let text = "The quick brown fox jumps over the lazy dog while Supercalifragilisticexpialidocious_and_more_and_more_and_more keeps going";
        for max in [150, 300, 600] {
            let lines = f.wrap(Weight::Regular, text, 30.0, max);
            assert!(lines.len() > 1);
            for l in &lines {
                assert!(f.measure(Weight::Regular, l, 30.0) <= max, "{l:?} > {max}");
            }
            let joined: String = lines.join(" ");
            assert_eq!(
                joined.replace(' ', ""),
                text.replace(' ', ""),
                "no text lost"
            );
        }
    }

    #[test]
    fn right_align_ends_at_x() {
        let f = Fonts::embedded();
        let mut s = Surface::new(400, 80, 255);
        let right = 380;
        f.draw_right(&mut s, Weight::Bold, "88", 40.0, right, 60, 0);
        let last_ink = (0..400u32)
            .rev()
            .find(|&x| (0..80u32).any(|y| s.pixel(x, y).unwrap() < 200))
            .unwrap() as i32;
        // ink ends within the glyph's side bearing of the right edge
        assert!((right - 6..=right + 1).contains(&last_ink), "{last_ink}");
        let w = f.measure(Weight::Bold, "88", 40.0);
        let mut s2 = Surface::new(400, 80, 255);
        let drawn = f.draw(&mut s2, Weight::Bold, "88", 40.0, right - w, 60, 0);
        assert!((right - w + drawn - right).abs() <= 1);
    }

    #[test]
    fn outside_subset_char_draws_and_measures() {
        let f = Fonts::embedded();
        let mut s = Surface::new(200, 60, 255);
        let d = f.draw(&mut s, Weight::Regular, "a中\u{1F600}b", 30.0, 5, 40, 0);
        assert_eq!(d, f.measure(Weight::Regular, "a中\u{1F600}b", 30.0));
    }

    #[test]
    fn cold_and_warm_cache_draw_identically() {
        let f = Fonts::embedded();
        let mut a = Surface::new(300, 60, 255);
        let mut b = Surface::new(300, 60, 255);
        f.draw(&mut a, Weight::Medium, "Hello, World 123", 28.0, 3, 40, 20);
        f.draw(&mut b, Weight::Medium, "Hello, World 123", 28.0, 3, 40, 20);
        assert_eq!(a.to_pgm_bytes(), b.to_pgm_bytes());
    }

    #[test]
    fn measure_equals_drawn_width() {
        let f = Fonts::embedded();
        let t = "Mixed Case: 42 items – ok";
        let m_cold = f.measure(Weight::Bold, t, 26.5);
        let mut s = Surface::new(500, 60, 255);
        let d = f.draw(&mut s, Weight::Bold, t, 26.5, 0, 40, 0);
        assert_eq!(m_cold, d);
        assert_eq!(f.measure(Weight::Bold, t, 26.5), d);
    }

    #[test]
    fn ellipsize_fits() {
        let f = Fonts::embedded();
        let t = f.ellipsize(
            Weight::Medium,
            "A very long title that cannot fit",
            30.0,
            200,
        );
        assert!(t.ends_with('…') && f.measure(Weight::Medium, &t, 30.0) <= 200);
        assert_eq!(f.ellipsize(Weight::Medium, "ok", 30.0, 200), "ok");
    }
}
