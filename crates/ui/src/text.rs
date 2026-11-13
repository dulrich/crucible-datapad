//! fontdue text: measure, draw (left/right aligned at a baseline), word-wrap, ellipsize.
//! Coverage is blended onto the 8-bit `screen::Surface` (white=255, black=0).

use fontdue::{Font, FontSettings, Metrics};
use screen::Surface;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Bold,
}

/// What to do with a character the face has no glyph for (it would draw as the missing-glyph box).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UnsupportedGlyphs {
    /// Remove it before measuring, drawing, wrapping and ellipsizing (whitespace is never removed).
    #[default]
    Strip,
    /// Pass it through to the face unchanged.
    Keep,
}

type GlyphCache = RefCell<HashMap<(Weight, u32, char), (Metrics, Vec<u8>)>>;

pub struct Fonts {
    regular: Font,
    medium: Font,
    bold: Font,
    /// Rasterized glyphs keyed by (weight, px bits, char). Single-threaded session use only.
    cache: GlyphCache,
    unsupported: UnsupportedGlyphs,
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
            unsupported: UnsupportedGlyphs::Strip,
        }
    }

    /// Set the unsupported-glyph policy (default `Strip`).
    pub fn with_unsupported(mut self, u: UnsupportedGlyphs) -> Fonts {
        self.unsupported = u;
        self
    }

    fn supported(&self, w: Weight, c: char) -> bool {
        c.is_whitespace()
            || self.unsupported == UnsupportedGlyphs::Keep
            || self.font(w).lookup_glyph_index(c) != 0
    }

    /// `s` without unsupported characters. Unchanged (borrowed) when nothing is removed; otherwise
    /// the space runs a removal exposes are collapsed to one and the edges trimmed.
    fn clean<'a>(&self, w: Weight, s: &'a str) -> Cow<'a, str> {
        if s.chars().all(|c| self.supported(w, c)) {
            return Cow::Borrowed(s);
        }
        let mut out = String::with_capacity(s.len());
        for c in s.chars().filter(|&c| self.supported(w, c)) {
            if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
                continue;
            }
            out.push(c);
        }
        out.truncate(out.trim_end_matches(' ').len());
        Cow::Owned(out)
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
        let s = self.clean(w, s);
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
        let s = self.clean(w, s);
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
            let word = &*self.clean(w, word);
            if word.is_empty() {
                continue;
            }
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

    /// Greedy word-wrap of styled `runs` (each word fragment measured in its own weight). Words
    /// break at whitespace, which collapses to one space drawn in the weight of the preceding
    /// character; a run crossing a line break keeps its weight on both lines; words wider than
    /// `max_w` are split by character. Plain single-weight input wraps exactly like [`Fonts::wrap`].
    pub fn wrap_runs(
        &self,
        runs: &[(&str, Weight)],
        px: f32,
        max_w: i32,
    ) -> Vec<Vec<(String, Weight)>> {
        type Cs = Vec<(char, Weight)>;
        let mut words: Vec<Cs> = Vec::new();
        let mut word: Cs = Vec::new();
        for (t, w) in runs {
            for ch in t.chars() {
                if ch.is_whitespace() {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                } else if self.supported(*w, ch) {
                    word.push((ch, *w));
                }
            }
        }
        if !word.is_empty() {
            words.push(word);
        }
        let to_runs = |cs: &Cs| -> Vec<(String, Weight)> {
            let mut out: Vec<(String, Weight)> = Vec::new();
            for &(c, w) in cs {
                match out.last_mut() {
                    Some((t, lw)) if *lw == w => t.push(c),
                    _ => out.push((c.to_string(), w)),
                }
            }
            out
        };
        let width = |cs: &Cs| -> i32 {
            to_runs(cs)
                .iter()
                .map(|(t, w)| self.measure(*w, t, px))
                .sum()
        };
        let mut lines: Vec<Vec<(String, Weight)>> = Vec::new();
        let mut cur: Cs = Vec::new();
        for word in words {
            let mut cand = cur.clone();
            if let Some(&(_, w)) = cand.last() {
                cand.push((' ', w));
            }
            cand.extend(word.iter().copied());
            if width(&cand) <= max_w {
                cur = cand;
                continue;
            }
            if !cur.is_empty() {
                lines.push(to_runs(&std::mem::take(&mut cur)));
            }
            let mut piece: Cs = Vec::new();
            for &(ch, w) in &word {
                piece.push((ch, w));
                if width(&piece) > max_w && piece.len() > 1 {
                    piece.pop();
                    lines.push(to_runs(&std::mem::take(&mut piece)));
                    piece.push((ch, w));
                }
            }
            cur = piece;
        }
        if !cur.is_empty() {
            lines.push(to_runs(&cur));
        }
        lines
    }

    /// `s` unchanged if it fits in `max_w`, else truncated with a trailing ellipsis that fits.
    pub fn ellipsize(&self, w: Weight, s: &str, px: f32, max_w: i32) -> String {
        let s = &*self.clean(w, s);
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
    fn wrap_runs_plain_matches_wrap() {
        let f = Fonts::embedded();
        let text = "The quick brown fox jumps over the lazy dog while Supercalifragilisticexpialidocious_and_more_and_more_and_more keeps going";
        for max in [150, 300, 600] {
            let a = f.wrap(Weight::Regular, text, 30.0, max);
            let b: Vec<String> = f
                .wrap_runs(&[(text, Weight::Regular)], 30.0, max)
                .into_iter()
                .map(|l| l.into_iter().map(|(t, _)| t).collect())
                .collect();
            assert_eq!(a, b, "max {max}");
        }
    }

    #[test]
    fn wrap_runs_bold_crosses_break_and_fits() {
        let f = Fonts::embedded();
        let runs = [
            ("plain words then ", Weight::Regular),
            (
                "bold words that run across the line break for sure",
                Weight::Bold,
            ),
            (" tail", Weight::Regular),
        ];
        let max = 300;
        let lines = f.wrap_runs(&runs, 30.0, max);
        assert!(lines.len() >= 3);
        for l in &lines {
            let w: i32 = l.iter().map(|(t, w)| f.measure(*w, t, 30.0)).sum();
            assert!(w <= max, "{l:?} = {w}");
        }
        // the bold span continues Bold on the next line
        let bold_lines = lines
            .iter()
            .filter(|l| l.iter().any(|(_, w)| *w == Weight::Bold))
            .count();
        assert!(bold_lines >= 2, "{lines:?}");
        let all: String = lines.iter().flatten().map(|(t, _)| t.as_str()).collect();
        assert!(all.contains("across") && all.ends_with("tail"));
    }

    fn px_of(f: &Fonts, s: &str) -> (i32, Vec<u8>) {
        let mut surf = Surface::new(400, 60, 255);
        let d = f.draw(&mut surf, Weight::Regular, s, 30.0, 5, 40, 0);
        (d, surf.to_pgm_bytes())
    }

    #[test]
    fn strip_removes_emoji_with_clean_spacing() {
        let f = Fonts::embedded();
        assert_eq!(px_of(&f, "Launch \u{1F389} day"), px_of(&f, "Launch day"));
        assert_eq!(px_of(&f, "Launch \u{1F389}"), px_of(&f, "Launch"));
        assert_eq!(px_of(&f, "\u{1F389} Launch"), px_of(&f, "Launch"));
        assert_eq!(f.measure(Weight::Regular, "\u{4E2D}\u{6587}", 30.0), 0);
        assert_eq!(
            f.ellipsize(Weight::Regular, "a \u{1F389} b", 30.0, 400),
            "a b"
        );
        assert_eq!(f.wrap(Weight::Regular, "a \u{1F389} b", 30.0, 400), ["a b"]);
    }

    #[test]
    fn keep_preserves_emoji_behaviour() {
        let f = Fonts::embedded().with_unsupported(UnsupportedGlyphs::Keep);
        let strip = Fonts::embedded();
        assert_ne!(
            px_of(&f, "Launch \u{1F389} day"),
            px_of(&strip, "Launch day")
        );
        let font = f.font(Weight::Regular);
        let sum: f32 = "a\u{1F600}b"
            .chars()
            .map(|c| font.metrics(c, 30.0).advance_width)
            .sum();
        assert_eq!(
            f.measure(Weight::Regular, "a\u{1F600}b", 30.0),
            sum.round() as i32
        );
    }

    #[test]
    fn wrap_runs_strip_across_styled_runs() {
        let f = Fonts::embedded();
        let lines = f.wrap_runs(
            &[
                ("alpha ", Weight::Regular),
                ("\u{1F389}", Weight::Bold),
                (" beta", Weight::Regular),
            ],
            30.0,
            600,
        );
        assert_eq!(
            lines,
            vec![vec![("alpha beta".to_string(), Weight::Regular)]]
        );
        let lines = f.wrap_runs(
            &[("x ", Weight::Regular), ("bo\u{1F389}ld", Weight::Bold)],
            30.0,
            600,
        );
        assert_eq!(
            lines,
            vec![vec![
                ("x ".to_string(), Weight::Regular),
                ("bold".to_string(), Weight::Bold)
            ]]
        );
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
