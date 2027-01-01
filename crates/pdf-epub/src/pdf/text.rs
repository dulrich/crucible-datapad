//! Glyphs to characters, font facts, superscripts, overprints and broken fonts.

use crate::{Char, Font, Page};
use hayro_cmap::BfString;
use hayro_font::{CharCode, FontCache, FontGlyph, GlyphId};
use hayro_interpret::font::OutlineGlyph;
use hayro_interpret::InterpreterSettings;
use hayro_syntax::content::ops::TypedInstruction;
use hayro_syntax::content::TypedIter;
use hayro_syntax::object::{Array, Dict, Name, Object, Stream};
use hayro_syntax::page::{Page as PdfPage, Resources};
use hayro_syntax::Pdf;
use kurbo::Affine;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Deepest nesting of form XObjects followed (the interpreter's own limit).
const MAX_FORM_DEPTH: u32 = 50;
/// Forms walked per page before the walk gives up and says so.
const MAX_FORM_VISITS: u32 = 20_000;
/// Most `Parent` links followed from a page.
const MAX_PARENTS: usize = 64;
/// About tan(6 degrees).
const MAX_SLANT: f64 = 0.1051;

// ---- document strings

/// PDFDocEncoding where it differs from Latin-1.
fn pdf_doc_char(b: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{fffd}', '€',
    ];
    match b {
        0x18..=0x1f => LOW[usize::from(b - 0x18)],
        0x80..=0xa0 => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

/// A PDF text string: UTF-16BE or UTF-8 with a byte order mark, else PDFDocEncoding.
pub(super) fn doc_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let units = rest
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c.get(1).copied().unwrap_or(0)]));
        char::decode_utf16(units)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    } else if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        String::from_utf8_lossy(rest).into_owned()
    } else {
        bytes.iter().map(|&b| pdf_doc_char(b)).collect()
    }
}

/// A document title or author: control characters become spaces; blank is `None`.
pub(super) fn info_string(bytes: Option<&[u8]>) -> Option<String> {
    let text: String = doc_string(bytes?)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    Some(text.trim().to_string()).filter(|s| !s.is_empty())
}

// ---- characters

/// The characters a glyph's Unicode value stands for: ligatures split, anything unusable as
/// U+FFFD. The flag says whether anything was unusable.
pub(super) fn split_value(value: Option<BfString>) -> (Vec<char>, bool) {
    let text = match value {
        Some(BfString::Char(c)) => c.to_string(),
        Some(BfString::String(s)) => s,
        None => String::new(),
    };
    let mut out = Vec::new();
    let mut bad = text.is_empty();
    for c in text.chars() {
        match c {
            '\u{fb00}' => out.extend(['f', 'f']),
            '\u{fb01}' => out.extend(['f', 'i']),
            '\u{fb02}' => out.extend(['f', 'l']),
            '\u{fb03}' => out.extend(['f', 'f', 'i']),
            '\u{fb04}' => out.extend(['f', 'f', 'l']),
            '\u{fb05}' | '\u{fb06}' => out.extend(['s', 't']),
            c if c.is_control()
                || c == '\u{fffd}'
                || matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{10fffd}') =>
            {
                bad = true;
                out.push('\u{fffd}');
            }
            c => out.push(c),
        }
    }
    if out.is_empty() {
        out.push('\u{fffd}');
    }
    (out, bad)
}

/// A glyph as drawn, before it becomes characters.
pub(super) struct Placed {
    /// Glyph space (1000 units per em) to page coordinates, `stretch` included.
    pub transform: Affine,
    /// In 1/1000 em, without `stretch`.
    pub advance: f64,
    pub stretch: f64,
    pub code: u32,
    pub value: Option<BfString>,
    /// The font program's key; `None` for Type 3.
    pub key: Option<u128>,
    pub hidden: bool,
    pub vertical: bool,
}

impl Placed {
    /// Adds the glyph's characters to `page`, or counts why not.
    pub(super) fn add(self, page: &mut Page, fonts: &mut FontTable<'_>, seen: &mut Overprint) {
        let [a, b, c, d, x, y] = self.transform.as_coeffs();
        let along = a.hypot(b);
        let size = if along > 0.0 {
            (a * d - b * c).abs() / along * 1000.0
        } else {
            c.hypot(d) * 1000.0
        };
        let upright = !self.vertical
            && a > 0.0
            && d < 0.0
            && b.abs() <= MAX_SLANT * a
            && c.abs() <= MAX_SLANT * -d;
        let stretch = if self.stretch.is_finite() && self.stretch != 0.0 {
            self.stretch
        } else {
            1.0
        };
        let width = if upright { a } else { along } * self.advance / stretch;
        let finite = [x, y, size, width].iter().all(|v| v.is_finite());
        let (w, h) = (f64::from(page.width), f64::from(page.height));
        if !finite || x < -0.5 || x > w + 0.5 || y < -0.5 || y > h + 0.5 {
            page.issues.off_page += 1;
            return;
        }

        let (chars, no_unicode) = split_value(self.value);
        let font = fonts.resolve(self.key);
        let mut identity: String = chars.iter().collect();
        if no_unicode {
            identity.push_str(&self.code.to_string());
        }
        let (x, y, size) = (x as f32, y as f32, size as f32);
        if let Some((start, len)) = seen.find(font.index, &identity, x, y, size) {
            page.issues.overprinted += 1;
            if !self.hidden {
                // A visible copy of hidden text makes it visible.
                for ch in page.chars.iter_mut().skip(start).take(len) {
                    ch.hidden = false;
                }
            }
            return;
        }
        seen.insert(
            font.index,
            identity,
            x,
            y,
            size,
            (page.chars.len(), chars.len()),
        );

        let issues = &mut page.issues;
        issues.no_unicode += u32::from(no_unicode);
        issues.no_font_name += u32::from(font.unnamed);
        issues.conflicting_font += u32::from(font.conflicting);
        let step = width as f32 / chars.len() as f32;
        for (i, c) in chars.into_iter().enumerate() {
            let x0 = x + step * i as f32;
            page.chars.push(Char {
                c,
                x0,
                x1: x0 + step,
                y,
                size,
                font: font.index,
                superscript: false,
                upright,
                hidden: self.hidden,
            });
        }
    }
}

// ---- overprints

struct Kept {
    x: f32,
    y: f32,
    size: f32,
    chars: (usize, usize),
}

/// A grid of the glyphs kept on one page.
#[derive(Default)]
pub(super) struct Overprint {
    grid: HashMap<(usize, String, i32, i32, i32), Vec<Kept>>,
}

/// Grid level for a glyph size: cells of `2^level` points, at least as wide as 0.1 em.
fn level(size: f32) -> i32 {
    (0.1 * size).max(0.05).log2().ceil() as i32
}

impl Overprint {
    fn find(&self, font: usize, id: &str, x: f32, y: f32, size: f32) -> Option<(usize, usize)> {
        let near = 0.1 * size;
        let base = level(size);
        for lv in base - 1..=base + 1 {
            let cell = (lv as f32).exp2();
            let (cx, cy) = ((x / cell).floor() as i32, (y / cell).floor() as i32);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let key = (font, id.to_string(), lv, cx + dx, cy + dy);
                    let hit = self.grid.get(&key).and_then(|v| {
                        v.iter().find(|k| {
                            (k.size - size).abs() <= 0.01 * size.max(k.size)
                                && (k.x - x).hypot(k.y - y) <= near
                        })
                    });
                    if let Some(k) = hit {
                        return Some(k.chars);
                    }
                }
            }
        }
        None
    }

    fn insert(
        &mut self,
        font: usize,
        id: String,
        x: f32,
        y: f32,
        size: f32,
        chars: (usize, usize),
    ) {
        let lv = level(size);
        let cell = (lv as f32).exp2();
        let key = (
            font,
            id,
            lv,
            (x / cell).floor() as i32,
            (y / cell).floor() as i32,
        );
        self.grid
            .entry(key)
            .or_default()
            .push(Kept { x, y, size, chars });
    }
}

// ---- superscripts

/// Marks characters that are clearly smaller than a full-size neighbour on their line and
/// raised above its baseline, and those that continue such a run.
pub(super) fn mark_superscripts(chars: &mut [Char]) {
    let usable = |c: &Char| c.upright && !c.c.is_whitespace() && c.size > 0.0;
    let mut by_y: Vec<usize> = (0..chars.len()).filter(|&i| usable(&chars[i])).collect();
    by_y.sort_by(|&a, &b| chars[a].y.total_cmp(&chars[b].y));
    let largest = by_y.iter().map(|&i| chars[i].size).fold(0.0f32, f32::max);
    let gap = |a: &Char, b: &Char| (b.x0 - a.x1).max(a.x0 - b.x1).max(0.0);

    let mut found = Vec::new();
    for &i in &by_y {
        let c = &chars[i];
        let first = by_y.partition_point(|&j| chars[j].y <= c.y);
        let (mut beside, mut on_top) = (false, false);
        for &j in by_y[first..]
            .iter()
            .take_while(|&&j| chars[j].y - c.y < largest)
        {
            let n = &chars[j];
            let raise = n.y - c.y;
            if c.size >= 0.85 * n.size || raise <= 0.12 * n.size || raise >= n.size {
                continue;
            }
            let overlap = c.x1.min(n.x1) - c.x0.max(n.x0);
            if overlap > 0.3 * (c.x1 - c.x0) {
                // A small line above a large one, not a mark beside it.
                on_top = true;
                break;
            }
            beside |= gap(c, n) <= n.size;
        }
        if beside && !on_top {
            found.push(i);
        }
    }
    for &i in &found {
        chars[i].superscript = true;
    }

    // Later marks of a run ("123") are too far from the word; follow the run instead.
    while let Some(i) = found.pop() {
        let (y, size, x0, x1) = (chars[i].y, chars[i].size, chars[i].x0, chars[i].x1);
        let first = by_y.partition_point(|&j| chars[j].y < y - 0.05 * size);
        let next: Vec<usize> = by_y[first..]
            .iter()
            .copied()
            .take_while(|&j| chars[j].y <= y + 0.05 * size)
            .filter(|&j| {
                let n = &chars[j];
                !n.superscript
                    && (n.size - size).abs() <= 0.05 * size
                    && (n.x0 - x1).max(x0 - n.x1) <= 0.3 * size
            })
            .collect();
        for j in next {
            chars[j].superscript = true;
            found.push(j);
        }
    }
}

// ---- fonts

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Facts {
    name: String,
    italic: bool,
    bold: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Resolved {
    pub index: usize,
    pub unnamed: bool,
    pub conflicting: bool,
}

struct Candidate<'a> {
    font: hayro_font::Font<'a>,
    two_byte: bool,
}

/// What the document's font dictionaries say, by font program key.
pub(super) struct FontTable<'a> {
    cache: FontCache<'a>,
    facts: HashMap<u128, BTreeSet<Facts>>,
    loaded: HashMap<u128, Vec<Candidate<'a>>>,
    resolved: HashMap<Option<u128>, Resolved>,
    fonts: Vec<Font>,
    seen_dicts: HashSet<&'a [u8]>,
    seen_forms: HashSet<(u32, i32)>,
}

/// The base font name without its `ABCDEF+` subset prefix.
fn base_name(dict: &Dict<'_>) -> String {
    let Some(name) = dict.get::<Name<'_>>("BaseFont") else {
        return String::new();
    };
    let name = String::from_utf8_lossy(name.as_ref()).into_owned();
    match name.split_once('+') {
        Some((p, rest)) if p.len() == 6 && p.bytes().all(|b| b.is_ascii_uppercase()) => {
            rest.to_string()
        }
        _ => name,
    }
}

fn facts_of(dict: &Dict<'_>) -> Facts {
    let descriptor = dict.get::<Dict<'_>>("FontDescriptor").or_else(|| {
        dict.get::<Array<'_>>("DescendantFonts")
            .and_then(|a| a.iter::<Dict<'_>>().next())
            .and_then(|d| d.get::<Dict<'_>>("FontDescriptor"))
    });
    let number = |key: &str| {
        descriptor
            .as_ref()
            .and_then(|d| d.get::<f32>(key))
            .unwrap_or(0.0)
    };
    let flags = descriptor
        .as_ref()
        .and_then(|d| d.get::<u32>("Flags"))
        .unwrap_or(0);
    let name = base_name(dict);
    let lower = name.to_ascii_lowercase();
    let named = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    Facts {
        italic: flags & (1 << 6) != 0 || number("ItalicAngle") != 0.0 || named(&["ital", "obli"]),
        bold: flags & (1 << 18) != 0
            || number("FontWeight") >= 600.0
            || named(&["bold", "black", "heavy", "semib", "demi"]),
        name,
    }
}

impl<'a> FontTable<'a> {
    /// Collects every font dictionary of the page resources (parents too), their ExtGState
    /// fonts and form XObjects.
    pub(super) fn collect(pdf: &'a Pdf, settings: &InterpreterSettings) -> Self {
        let mut table = FontTable {
            cache: FontCache::new(),
            facts: HashMap::new(),
            loaded: HashMap::new(),
            resolved: HashMap::new(),
            fonts: Vec::new(),
            seen_dicts: HashSet::new(),
            seen_forms: HashSet::new(),
        };
        for page in pdf.pages().iter() {
            table.resources(page.resources(), settings, 0);
            let mut node = Some(page.raw().clone());
            for _ in 0..MAX_PARENTS {
                let Some(dict) = node else { break };
                if let Some(r) = dict.get::<Dict<'a>>("Resources") {
                    table.resources(&Resources::new(r), settings, 0);
                }
                node = dict.get::<Dict<'a>>("Parent");
            }
        }
        table
    }

    fn resources(&mut self, res: &Resources<'a>, settings: &InterpreterSettings, depth: u32) {
        for key in res.fonts.keys() {
            if let Some(dict) = res.fonts.get::<Dict<'a>>(key.as_ref()) {
                self.dict(&dict, settings);
            }
        }
        for key in res.ext_g_states.keys() {
            let font = res
                .ext_g_states
                .get::<Dict<'a>>(key.as_ref())
                .and_then(|gs| gs.get::<Array<'a>>("Font"))
                .and_then(|a| a.iter::<Dict<'a>>().next());
            if let Some(dict) = font {
                self.dict(&dict, settings);
            }
        }
        if depth >= MAX_FORM_DEPTH {
            return;
        }
        for key in res.x_objects.keys() {
            let Some(stream) = res.x_objects.get::<Stream<'a>>(key.as_ref()) else {
                continue;
            };
            let id = stream.obj_id();
            if !self.seen_forms.insert((id.obj_number, id.gen_number)) {
                continue;
            }
            if let Some(r) = stream.dict().get::<Dict<'a>>("Resources") {
                self.resources(&Resources::new(r), settings, depth + 1);
            }
        }
    }

    fn dict(&mut self, dict: &Dict<'a>, settings: &InterpreterSettings) {
        if !self.seen_dicts.insert(dict.data()) {
            return;
        }
        let Some(font) = self
            .cache
            .font(dict, &settings.font_resolver, &settings.cmap_resolver)
        else {
            return;
        };
        let code = font.read_code(&[32, 32, 32, 32], 0);
        if let FontGlyph::Outline(glyph) = font.glyph(GlyphId::NOTDEF, code) {
            let key = glyph.identifier().font_key();
            self.facts.entry(key).or_default().insert(facts_of(dict));
            let two_byte = dict.get::<Name<'_>>("Subtype").as_deref() == Some(b"Type0");
            self.loaded
                .entry(key)
                .or_default()
                .push(Candidate { font, two_byte });
        }
    }

    /// The horizontal stretch the interpreter put into a substituted glyph's transform: asked
    /// of a font of this key that gives the glyph the same advance.
    pub(super) fn stretch(&self, key: u128, glyph: &OutlineGlyph, advance: f32) -> f64 {
        let advance = f64::from(advance);
        for c in self.loaded.get(&key).into_iter().flatten() {
            let lengths: &[u8] = if c.two_byte { &[2, 1] } else { &[1] };
            for &len in lengths {
                let code = CharCode {
                    value: glyph.char_code(),
                    len,
                };
                if c.font.map_code(code) == glyph.glyph_id()
                    && (c.font.code_advance(code).x - advance).abs() < 1e-3
                {
                    return c.font.glyph_stretch(glyph.glyph_id(), code);
                }
            }
        }
        1.0
    }

    fn resolve(&mut self, key: Option<u128>) -> Resolved {
        if let Some(r) = self.resolved.get(&key) {
            return *r;
        }
        let set = key.and_then(|k| self.facts.get(&k));
        let (font, conflicting) = match set.and_then(|s| s.first().map(|f| (s, f))) {
            Some((set, first)) if !first.name.is_empty() || set.len() > 1 => {
                let italic = set.iter().all(|f| f.italic == first.italic);
                let bold = set.iter().all(|f| f.bold == first.bold);
                let name = set.iter().all(|f| f.name == first.name);
                (
                    Font {
                        name: first.name.clone(),
                        italic: italic.then_some(first.italic),
                        bold: bold.then_some(first.bold),
                    },
                    !(italic && bold && name),
                )
            }
            _ => (Font::default(), false),
        };
        // A conflict's first name in sorted order may be empty: that glyph has no name.
        let unnamed = font.name.is_empty();
        let font = if unnamed { Font::default() } else { font };
        let index = self
            .fonts
            .iter()
            .position(|f| *f == font)
            .unwrap_or_else(|| {
                self.fonts.push(font);
                self.fonts.len() - 1
            });
        let r = Resolved {
            index,
            unnamed,
            conflicting,
        };
        self.resolved.insert(key, r);
        r
    }

    pub(super) fn into_fonts(self) -> Vec<Font> {
        self.fonts
    }
}

// ---- text in broken fonts

/// Walks the content operators to count text shown in a font that is not set, not in the
/// resources or not loadable; the interpreter never reports that text as such.
pub(super) struct BrokenText<'s, 'a> {
    fonts: &'s FontTable<'a>,
    settings: &'s InterpreterSettings,
    visits: u32,
    count: u32,
}

impl<'s, 'a> BrokenText<'s, 'a> {
    pub(super) fn count(
        page: &PdfPage<'a>,
        fonts: &'s FontTable<'a>,
        settings: &'s InterpreterSettings,
    ) -> u32 {
        let mut walk = BrokenText {
            fonts,
            settings,
            visits: 0,
            count: 0,
        };
        walk.stream(page.typed_operations(), page.resources(), false, 0);
        walk.count
    }

    fn loads(&self, dict: &Dict<'a>) -> bool {
        self.fonts
            .cache
            .font(
                dict,
                &self.settings.font_resolver,
                &self.settings.cmap_resolver,
            )
            .is_some()
    }

    fn stream(&mut self, mut ops: TypedIter<'_>, res: &Resources<'a>, mut ok: bool, depth: u32) {
        let mut saved = Vec::new();
        while let Some(op) = ops.next() {
            let shows = match op {
                TypedInstruction::SaveState(_) => {
                    saved.push(ok);
                    false
                }
                TypedInstruction::RestoreState(_) => {
                    ok = saved.pop().unwrap_or(ok);
                    false
                }
                TypedInstruction::TextFont(t) => {
                    ok = res.get_font(t.0).is_some_and(|d| self.loads(&d));
                    false
                }
                TypedInstruction::SetGraphicsState(gs) => {
                    let font = res
                        .get_ext_g_state(gs.0)
                        .and_then(|d| d.get::<Array<'a>>("Font"))
                        .and_then(|a| a.iter::<Dict<'a>>().next());
                    if let Some(dict) = font {
                        ok = self.loads(&dict);
                    }
                    false
                }
                TypedInstruction::ShowText(s) => !s.0.as_bytes().is_empty(),
                TypedInstruction::NextLineAndShowText(s) => !s.0.as_bytes().is_empty(),
                TypedInstruction::ShowTextWithParameters(s) => !s.2.as_bytes().is_empty(),
                TypedInstruction::ShowTexts(s) => {
                    s.0.iter::<Object<'_>>()
                        .any(|o| matches!(o, Object::String(t) if !t.as_bytes().is_empty()))
                }
                TypedInstruction::XObject(x) => {
                    if let Some(form) = res.get_x_object(x.0) {
                        self.form(&form, res, ok, depth);
                    }
                    false
                }
                _ => false,
            };
            if shows && !ok {
                self.count = self.count.saturating_add(1);
            }
        }
    }

    fn form(&mut self, form: &Stream<'a>, res: &Resources<'a>, ok: bool, depth: u32) {
        let dict = form.dict();
        if dict.get::<Name<'_>>("Subtype").as_deref() != Some(b"Form") {
            return;
        }
        self.visits = self.visits.saturating_add(1);
        if depth >= MAX_FORM_DEPTH || self.visits > MAX_FORM_VISITS {
            // Not inspected, so not vouched for.
            self.count = self.count.saturating_add(1);
            return;
        }
        let Ok(data) = form.decoded_data() else {
            // Not inspected, so not vouched for.
            self.count = self.count.saturating_add(1);
            return;
        };
        let own = dict.get::<Dict<'a>>("Resources").map(Resources::new);
        self.stream(
            TypedIter::new(data.as_ref()),
            own.as_ref().unwrap_or(res),
            ok,
            depth + 1,
        );
    }
}
