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
    /// Inter Italic (upstream 4.1 italic OTF, subset). Bold-italic draws Bold.
    Italic,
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

/// A styled text run for [`Fonts::wrap_tagged`]: `text` whose first char sits at char offset
/// `src` of its source text, drawn in `w`, carrying an opaque `tag` (0 = none).
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
    pub text: &'a str,
    pub w: Weight,
    pub src: u32,
    pub tag: u32,
}

/// One wrapped line: `(text, weight, tag)` pieces and the half-open source char range
/// `[start, end)` it covers (collapsed whitespace and stripped glyphs fall between lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrapLine {
    pub pieces: Vec<(String, Weight, u32)>,
    pub start: u32,
    pub end: u32,
}

type GlyphCache = RefCell<HashMap<(Weight, u32, char), (Metrics, Vec<u8>)>>;

/// Memoised `wrap` results keyed by (weight, px bits, max width, text); cleared past `WRAP_MEMO_CAP`.
type WrapMemo = RefCell<HashMap<(Weight, u32, i32, String), Vec<String>>>;

const WRAP_MEMO_CAP: usize = 4096;

pub struct Fonts {
    regular: Font,
    medium: Font,
    bold: Font,
    italic: Font,
    /// Rasterized glyphs keyed by (weight, px bits, char). Single-threaded session use only.
    cache: GlyphCache,
    /// Memo for [`Fonts::wrap_memo`]; cleared when the unsupported-glyph policy changes.
    wrap_memo: WrapMemo,
    #[cfg(test)]
    wrap_misses: std::cell::Cell<u32>,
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
            italic: load(include_bytes!("../fonts/Inter-Italic.otf")),
            cache: RefCell::new(HashMap::new()),
            wrap_memo: RefCell::new(HashMap::new()),
            #[cfg(test)]
            wrap_misses: std::cell::Cell::new(0),
            unsupported: UnsupportedGlyphs::Strip,
        }
    }

    /// Set the unsupported-glyph policy (default `Strip`).
    pub fn with_unsupported(mut self, u: UnsupportedGlyphs) -> Fonts {
        self.unsupported = u;
        self.wrap_memo.borrow_mut().clear();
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
            Weight::Italic => &self.italic,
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

    /// Draw `s` centred on `cx` (its left edge is `cx - width / 2`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_center(
        &self,
        surf: &mut Surface,
        w: Weight,
        s: &str,
        px: f32,
        cx: i32,
        baseline: i32,
        gray: u8,
    ) {
        let width = self.measure(w, s, px);
        self.draw(surf, w, s, px, cx - width / 2, baseline, gray);
    }

    /// [`Fonts::wrap`] remembered per (weight, px, width, text): each distinct text wraps once while
    /// resident; the map is cleared wholesale past 4096 entries.
    pub fn wrap_memo(&self, w: Weight, text: &str, px: f32, max_w: i32) -> Vec<String> {
        let key = (w, px.to_bits(), max_w, text.to_string());
        if let Some(v) = self.wrap_memo.borrow().get(&key) {
            return v.clone();
        }
        #[cfg(test)]
        self.wrap_misses.set(self.wrap_misses.get() + 1);
        let v = self.wrap(w, text, px, max_w);
        let mut m = self.wrap_memo.borrow_mut();
        if m.len() >= WRAP_MEMO_CAP {
            m.clear();
        }
        m.insert(key, v.clone());
        v
    }

    /// Greedy word-wrap into lines no wider than `max_w`; words wider than `max_w` are split by character.
    pub fn wrap(&self, w: Weight, text: &str, px: f32, max_w: i32) -> Vec<String> {
        self.wrap_runs(&[(text, w)], px, max_w)
            .into_iter()
            .map(|l| l.into_iter().map(|(t, _)| t).collect())
            .collect()
    }

    /// Greedy word-wrap of styled `runs` (each word fragment measured in its own weight). Words
    /// break at whitespace, which collapses to one space drawn in the weight of the preceding
    /// character; a run crossing a line break keeps its weight on both lines; words wider than
    /// `max_w` are split by character. [`Fonts::wrap`] is the single-weight case.
    pub fn wrap_runs(
        &self,
        runs: &[(&str, Weight)],
        px: f32,
        max_w: i32,
    ) -> Vec<Vec<(String, Weight)>> {
        let tagged: Vec<Run> = runs
            .iter()
            .map(|&(text, w)| Run {
                text,
                w,
                src: 0,
                tag: 0,
            })
            .collect();
        self.wrap_tagged(&tagged, px, max_w)
            .into_iter()
            .map(|l| l.pieces.into_iter().map(|(t, w, _)| (t, w)).collect())
            .collect()
    }

    /// [`Fonts::wrap_runs`] over [`Run`]s that carry a source offset and a tag. Every output line
    /// reports the source range it covers, taken from the offsets of its first and last non-space
    /// characters (never from re-counting the wrapped text); pieces split on weight and tag.
    pub fn wrap_tagged(&self, runs: &[Run], px: f32, max_w: i32) -> Vec<WrapLine> {
        /// Marks the synthetic space joining two words (it has no source offset).
        const SYNTH: u32 = u32::MAX;
        #[derive(Clone, Copy)]
        struct C {
            ch: char,
            w: Weight,
            tag: u32,
            src: u32,
        }
        type Cs = Vec<C>;
        let mut words: Vec<Cs> = Vec::new();
        let mut word: Cs = Vec::new();
        for r in runs {
            for (i, ch) in r.text.chars().enumerate() {
                if ch.is_whitespace() {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                } else if self.supported(r.w, ch) {
                    word.push(C {
                        ch,
                        w: r.w,
                        tag: r.tag,
                        src: r.src + i as u32,
                    });
                }
            }
        }
        if !word.is_empty() {
            words.push(word);
        }
        let to_line = |cs: &Cs| -> WrapLine {
            let mut pieces: Vec<(String, Weight, u32)> = Vec::new();
            for c in cs {
                match pieces.last_mut() {
                    Some((t, lw, lt)) if *lw == c.w && *lt == c.tag => t.push(c.ch),
                    _ => pieces.push((c.ch.to_string(), c.w, c.tag)),
                }
            }
            let start = cs.iter().find(|c| c.src != SYNTH).map_or(0, |c| c.src);
            let end = cs
                .iter()
                .rev()
                .find(|c| c.src != SYNTH)
                .map_or(0, |c| c.src + 1);
            WrapLine { pieces, start, end }
        };
        let width = |cs: &Cs| -> i32 {
            let mut runs: Vec<(String, Weight)> = Vec::new();
            for c in cs {
                match runs.last_mut() {
                    Some((t, lw)) if *lw == c.w => t.push(c.ch),
                    _ => runs.push((c.ch.to_string(), c.w)),
                }
            }
            runs.iter().map(|(t, w)| self.measure(*w, t, px)).sum()
        };
        let mut lines: Vec<WrapLine> = Vec::new();
        let mut cur: Cs = Vec::new();
        for word in words {
            let mut cand = cur.clone();
            if let Some(&l) = cand.last() {
                // The joining space belongs to a tagged span only when the span continues.
                let tag = if word[0].tag == l.tag { l.tag } else { 0 };
                cand.push(C {
                    ch: ' ',
                    src: SYNTH,
                    tag,
                    ..l
                });
            }
            cand.extend(word.iter().copied());
            if width(&cand) <= max_w {
                cur = cand;
                continue;
            }
            if !cur.is_empty() {
                lines.push(to_line(&std::mem::take(&mut cur)));
            }
            let mut piece: Cs = Vec::new();
            for &c in &word {
                piece.push(c);
                if width(&piece) > max_w && piece.len() > 1 {
                    piece.pop();
                    lines.push(to_line(&std::mem::take(&mut piece)));
                    piece.push(c);
                }
            }
            cur = piece;
        }
        if !cur.is_empty() {
            lines.push(to_line(&cur));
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
    fn wrap_memo_wraps_once_and_tracks_policy() {
        let f = Fonts::embedded();
        let t = "A fairly long title that needs to wrap onto a second line for sure";
        let a = f.wrap_memo(Weight::Bold, t, 34.0, 300);
        let b = f.wrap_memo(Weight::Bold, t, 34.0, 300);
        assert_eq!(a, b);
        assert_eq!(a, f.wrap(Weight::Bold, t, 34.0, 300));
        assert_eq!(f.wrap_misses.get(), 1);
        f.wrap_memo(Weight::Bold, t, 34.0, 200);
        assert_eq!(f.wrap_misses.get(), 2);
        let f = f.with_unsupported(UnsupportedGlyphs::Keep);
        f.wrap_memo(Weight::Bold, t, 34.0, 300);
        assert_eq!(f.wrap_misses.get(), 3);
    }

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
    fn embedded_italic_face_is_live() {
        let f = Fonts::embedded();
        // Inter's italic keeps the upright advances, so the proof is in the ink.
        let draw = |w| {
            let mut s = Surface::new(300, 60, 255);
            f.draw(&mut s, w, "fig", 30.0, 5, 40, 0);
            s.to_pgm_bytes()
        };
        assert_ne!(draw(Weight::Regular), draw(Weight::Italic));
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
