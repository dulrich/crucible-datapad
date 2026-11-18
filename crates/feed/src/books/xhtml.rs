//! One spine XHTML document -> flow [`Block`]s, out-of-flow footnote bodies and element-id
//! anchors. Span offsets are Unicode scalar offsets into the block's `text`.

use super::opf::resolve;
use super::xml::{epub_type, local, tokens, Tok};
use feeds::models::{Block, BlockKind};
use std::collections::HashSet;

/// Class selectors whose rules set bold / italic (simple `.c` / `tag.c` selectors only).
#[derive(Debug, Default)]
pub struct Css {
    bold: HashSet<String>,
    italic: HashSet<String>,
}

impl Css {
    pub fn add(&mut self, s: &str) {
        let mut s = s.to_string();
        while let Some(i) = s.find("/*") {
            let end = s[i..].find("*/").map_or(s.len(), |e| i + e + 2);
            s.replace_range(i..end, "");
        }
        for rule in s.split('}') {
            let Some((sel, decl)) = rule.split_once('{') else {
                continue;
            };
            let d: String = decl
                .to_ascii_lowercase()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let italic = d.contains("font-style:italic") || d.contains("font-style:oblique");
            let bold = is_bold_decl(&d);
            if !italic && !bold {
                continue;
            }
            for one in sel.split(',') {
                let one = one.trim();
                let Some((tag, class)) = one.split_once('.') else {
                    continue;
                };
                let simple = |s: &str| {
                    s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                };
                if !simple(tag) || class.is_empty() || !simple(class) {
                    continue;
                }
                if italic {
                    self.italic.insert(class.to_string());
                }
                if bold {
                    self.bold.insert(class.to_string());
                }
            }
        }
    }
}

fn is_bold_decl(d: &str) -> bool {
    ["font-weight:bold", "font-weight:bolder"]
        .iter()
        .any(|p| d.contains(p))
        || ["600", "700", "800", "900"]
            .iter()
            .any(|w| d.contains(&format!("font-weight:{w}")))
}

/// A parsed spine document.
#[derive(Debug, Default)]
pub struct DocOut {
    /// Flow blocks; image blocks carry `src` = the member path (resolved later).
    pub blocks: Vec<Block>,
    /// Footnote bodies keyed `member#id`; their note spans carry raw keys like the flow's.
    pub notes: Vec<(String, Vec<Block>)>,
    /// `member#id` -> (doc-local block, char).
    pub anchors: Vec<(String, u32, u32)>,
    /// `member#id` of an element inside a footnote body -> that note's key.
    pub note_alias: Vec<(String, String)>,
}

const BLOCK_TAGS: [&str; 33] = [
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "ul",
    "ol",
    "blockquote",
    "section",
    "article",
    "body",
    "header",
    "footer",
    "aside",
    "nav",
    "figure",
    "figcaption",
    "table",
    "tr",
    "td",
    "th",
    "dl",
    "dt",
    "dd",
    "pre",
    "hr",
    "address",
    "main",
    "center",
];
const SKIP_TAGS: [&str; 4] = ["head", "script", "style", "title"];
const NOTE_TYPES: [&str; 5] = ["footnote", "rearnote", "endnote", "note", "footnotes"];
const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const NO_REF: u32 = u32::MAX;

struct Frame {
    name: String,
    flags: u8,
    note_ref: u32,
}

struct Collect {
    key: String,
    depth: usize,
    blocks: Vec<Block>,
}

struct Builder<'a> {
    member: &'a str,
    css: &'a Css,
    stack: Vec<Frame>,
    text: String,
    chars: Vec<(u8, u32)>,
    space: bool,
    refs: Vec<String>,
    skip: usize,
    note: Option<Collect>,
    out: DocOut,
}

impl Builder<'_> {
    fn kind(&self) -> (BlockKind, Option<u8>) {
        for f in self.stack.iter().rev() {
            match f.name.as_str() {
                h if h.len() == 2 && h.starts_with('h') && h.as_bytes()[1].is_ascii_digit() => {
                    return (BlockKind::Heading, Some(h.as_bytes()[1] - b'0'));
                }
                "li" => {
                    let depth = self
                        .stack
                        .iter()
                        .filter(|f| f.name == "ul" || f.name == "ol")
                        .count()
                        .saturating_sub(1);
                    return (
                        BlockKind::ListItem,
                        u8::try_from(depth).ok().filter(|d| *d > 0),
                    );
                }
                "blockquote" => return (BlockKind::Quote, None),
                _ => {}
            }
        }
        (BlockKind::Paragraph, None)
    }

    fn push_char(&mut self, c: char) {
        let top = self.stack.last();
        let flags = (
            top.map_or(0, |f| f.flags),
            top.map_or(NO_REF, |f| f.note_ref),
        );
        self.text.push(c);
        self.chars.push(flags);
    }

    fn add_text(&mut self, t: &str) {
        for c in t.chars() {
            match c {
                '\u{ad}' | '\u{200b}' | '\u{feff}' => {}
                c if c.is_whitespace() => self.space = true,
                c => {
                    if self.space && !self.chars.is_empty() && !self.text.ends_with('\n') {
                        self.push_char(' ');
                    }
                    self.space = false;
                    self.push_char(c);
                }
            }
        }
    }

    fn flush(&mut self) {
        self.space = false;
        while self.text.ends_with('\n') {
            self.text.pop();
            self.chars.pop();
        }
        if self.text.is_empty() {
            return;
        }
        let (kind, level) = self.kind();
        // as the markdown exporter: a space never starts or ends a span
        let text: Vec<char> = self.text.chars().collect();
        let ranges = |bit: u8, chars: &[(u8, u32)]| {
            let mut r: Vec<(u32, u32)> = Vec::new();
            for (k, &(f, _)) in chars.iter().enumerate() {
                let k32 = k as u32;
                if f & bit == 0 {
                    continue;
                }
                match r.last_mut() {
                    Some(x) if x.1 == k32 => x.1 = k32 + 1,
                    _ if text[k].is_whitespace() => {}
                    _ => r.push((k32, k32 + 1)),
                }
            }
            for x in &mut r {
                while x.1 > x.0 && text[x.1 as usize - 1].is_whitespace() {
                    x.1 -= 1;
                }
            }
            r
        };
        let mut notes: Vec<(u32, u32, String)> = Vec::new();
        for (k, &(_, n)) in self.chars.iter().enumerate() {
            let k = k as u32;
            if n == NO_REF {
                continue;
            }
            match notes.last_mut() {
                Some(x) if x.1 == k && x.2 == self.refs[n as usize] => x.1 = k + 1,
                _ => notes.push((k, k + 1, self.refs[n as usize].clone())),
            }
        }
        let b = Block {
            kind,
            text: std::mem::take(&mut self.text),
            level,
            bold: ranges(BOLD, &self.chars),
            italic: ranges(ITALIC, &self.chars),
            notes,
            ..Default::default()
        };
        self.chars.clear();
        match &mut self.note {
            Some(c) => c.blocks.push(b),
            None => self.out.blocks.push(b),
        }
    }

    fn start(&mut self, t: &Tok, name: &str, empty: bool) {
        if SKIP_TAGS.contains(&name) {
            if !empty {
                self.skip += 1;
            }
            return;
        }
        let is_block = BLOCK_TAGS.contains(&name);
        if is_block || name == "img" || name == "image" {
            self.flush();
        }
        if name == "br" {
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.push_char('\n');
            }
            self.space = false;
            return;
        }
        if let (Some(id), Some(c)) = (t.attr("id"), &self.note) {
            // an id inside a footnote body (`<aside>…<span id="x"/>`) addresses that note
            self.out
                .note_alias
                .push((format!("{}#{id}", self.member), c.key.clone()));
        } else if let Some(id) = t.attr("id") {
            self.out.anchors.push((
                format!("{}#{id}", self.member),
                self.out.blocks.len() as u32,
                self.chars.len() as u32,
            ));
        }
        if name == "img" || name == "image" {
            let src = t.attr("src").or(t.attr("xlink:href")).or(t.attr("href"));
            if let (None, Some(path)) = (&self.note, src.and_then(|s| resolve(self.member, s))) {
                self.out.blocks.push(Block {
                    kind: BlockKind::Image,
                    src: Some(path),
                    alt: t.attr("alt").filter(|a| !a.is_empty()).map(str::to_string),
                    ..Default::default()
                });
            }
            return;
        }
        if empty {
            return;
        }
        if self.note.is_none() && epub_type(t, &NOTE_TYPES) {
            {
                // an id-less footnote is addressed by its document (`href="notes.xhtml"`)
                let key = t.attr("id").map_or_else(
                    || self.member.to_string(),
                    |id| format!("{}#{id}", self.member),
                );
                self.note = Some(Collect {
                    key,
                    depth: self.stack.len(),
                    blocks: Vec::new(),
                });
            }
        }
        let parent = self.stack.last();
        let mut flags = parent.map_or(0, |f| f.flags);
        let mut note_ref = parent.map_or(NO_REF, |f| f.note_ref);
        let classes = t.attr("class").unwrap_or("");
        let style: String = t
            .attr("style")
            .unwrap_or("")
            .to_ascii_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if matches!(name, "b" | "strong")
            || classes
                .split_whitespace()
                .any(|c| self.css.bold.contains(c))
            || is_bold_decl(&style)
        {
            flags |= BOLD;
        }
        if matches!(name, "i" | "em" | "cite" | "dfn" | "var")
            || classes
                .split_whitespace()
                .any(|c| self.css.italic.contains(c))
            || style.contains("font-style:italic")
        {
            flags |= ITALIC;
        }
        if name == "a" && epub_type(t, &["noteref"]) {
            if let Some(key) = t.attr("href").and_then(|h| resolve(self.member, h)) {
                self.refs.push(key);
                note_ref = (self.refs.len() - 1) as u32;
            }
        }
        self.stack.push(Frame {
            name: name.to_string(),
            flags,
            note_ref,
        });
    }

    fn end(&mut self, name: &str) {
        if SKIP_TAGS.contains(&name) {
            self.skip = self.skip.saturating_sub(1);
            return;
        }
        let Some(pos) = self.stack.iter().rposition(|f| f.name == name) else {
            return;
        };
        if BLOCK_TAGS.contains(&name) {
            self.flush();
        }
        self.stack.truncate(pos);
        if self
            .note
            .as_ref()
            .is_some_and(|c| self.stack.len() <= c.depth)
        {
            self.flush();
            if let Some(c) = self.note.take() {
                self.out.notes.push((c.key, c.blocks));
            }
        }
    }
}

/// Parses one spine document `member` (archive path) with the book's class CSS.
pub fn parse_doc(member: &str, src: &str, css: &Css) -> DocOut {
    let mut b = Builder {
        member,
        css,
        stack: Vec::new(),
        text: String::new(),
        chars: Vec::new(),
        space: false,
        refs: Vec::new(),
        skip: 0,
        note: None,
        out: DocOut::default(),
    };
    for t in tokens(src) {
        match &t {
            Tok::Start { name, empty, .. } => {
                let name = local(name).to_string();
                if b.skip == 0 || SKIP_TAGS.contains(&name.as_str()) {
                    b.start(&t, &name, *empty);
                }
            }
            Tok::End(name) => {
                let name = local(name).to_string();
                if b.skip == 0 || SKIP_TAGS.contains(&name.as_str()) {
                    b.end(&name);
                }
            }
            Tok::Text(s) if b.skip == 0 => {
                let s = s.replace('\u{a0}', " ");
                b.add_text(&s);
            }
            Tok::Text(_) => {}
        }
    }
    b.flush();
    if let Some(c) = b.note.take() {
        b.out.notes.push((c.key, c.blocks));
    }
    b.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_spans_notes_and_anchors() {
        let mut css = Css::default();
        css.add("/* x */ .cal1, p.cal2 { font-style : italic } .cal3{font-weight:700} div .no{font-style:italic}");
        let doc = r##"<html><head><title>T</title><style>p{}</style></head><body>
<h2 id="c1">Chap <i>One</i></h2>
<p class="cal1">all   italic</p>
<p>a <b>bold</b> and <span class="cal3">heavy</span><br/>line two<a epub:type="noteref" href="#fn1">1</a></p>
<ul><li>top<ul><li id="deep">deep</li></ul></li></ul>
<blockquote><p>q</p></blockquote>
<img src="../img/a.jpg" alt="pic"/>
<aside epub:type="footnote" id="fn1"><p>The <em>note</em>.</p></aside>
</body></html>"##;
        let o = parse_doc("OEBPS/t/c.xhtml", doc, &css);
        let b = &o.blocks;
        assert_eq!(
            (b[0].kind, b[0].level, b[0].text.as_str()),
            (BlockKind::Heading, Some(2), "Chap One")
        );
        assert_eq!(b[0].italic, vec![(5, 8)]);
        assert_eq!(b[1].italic, vec![(0, 10)]);
        assert_eq!(b[2].text, "a bold and heavy\nline two1");
        assert_eq!(b[2].bold, vec![(2, 6), (11, 16)]);
        assert_eq!(
            b[2].notes,
            vec![(25, 26, "OEBPS/t/c.xhtml#fn1".to_string())]
        );
        assert_eq!((b[3].kind, b[3].level), (BlockKind::ListItem, None));
        assert_eq!((b[4].text.as_str(), b[4].level), ("deep", Some(1)));
        assert_eq!(b[5].kind, BlockKind::Quote);
        assert_eq!(
            (b[6].kind, b[6].src.as_deref()),
            (BlockKind::Image, Some("OEBPS/img/a.jpg"))
        );
        assert_eq!(b.len(), 7);
        assert_eq!(o.notes.len(), 1);
        assert_eq!(o.notes[0].0, "OEBPS/t/c.xhtml#fn1");
        assert_eq!(o.notes[0].1[0].italic, vec![(4, 8)]);
        assert!(o.anchors.contains(&("OEBPS/t/c.xhtml#c1".into(), 0, 0)));
        assert!(o.anchors.contains(&("OEBPS/t/c.xhtml#deep".into(), 4, 0)));
    }
}
