//! Markdown note -> block model (front matter, headings, paragraphs, list items, quotes).

use serde::Serialize;

/// A local or remote image reference found in the note (not serialised).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImgRef {
    /// Decoded target path as written in the note (without `#anchor`).
    pub path: String,
    /// `![[wikilink]]` embed (enables the `_attachments/` lookup).
    pub wiki: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_type: Option<String>,
    /// Image blocks: `Some(None)` serialises as `null` (unrenderable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(skip)]
    pub img: Option<ImgRef>,
    /// Bold spans as half-open char offsets into `text`, sorted and non-overlapping.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bold: Vec<(u32, u32)>,
}

fn block(kind: &'static str, text: String, level: Option<u8>) -> Block {
    Block {
        kind,
        text,
        level,
        quoted: None,
        callout_type: None,
        src: None,
        w: None,
        h: None,
        alt: None,
        img: None,
        bold: Vec::new(),
    }
}

/// A text block from raw inline markdown: cleaned text plus its bold ranges.
fn text_block(kind: &'static str, raw: &str, level: Option<u8>) -> Option<Block> {
    let (text, bold) = clean_inline_bold(raw);
    if text.is_empty() {
        return None;
    }
    let mut b = block(kind, text, level);
    b.bold = bold;
    Some(b)
}

const IMAGE_EXTS: [&str; 7] = ["jpg", "jpeg", "png", "webp", "gif", "avif", "svg"];

/// Unicode general category Cf (plus U+034F and the variation selectors U+FE0E/F).
fn is_invisible(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2
        | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F
        | 0xFE0E | 0xFE0F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// Drops invisible characters and maps U+2007 / U+00A0 to a plain space.
fn normalise_chars(s: &str) -> String {
    s.chars()
        .filter(|&c| !is_invisible(c))
        .map(|c| {
            if matches!(c, '\u{2007}' | '\u{00A0}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Removes `%% … %%` comments; an unterminated `%%` drops the rest.
fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("%%") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("%%") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn is_word(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric())
}

/// Strips `**x**`, `__x__`, `*x*`, `_x_` markers, keeping the text. A pair counts only when
/// the opener is followed by non-space and the closer preceded by non-space; `_` pairs also
/// need word boundaries outside, and `*` pairs may not sit inside a word (`2*3*4`).
fn strip_emphasis(s: &str) -> Vec<(char, bool)> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    emphasis(&c, false, &mut out);
    out
}

/// Emits the cleaned chars of `c`, each flagged when it sits inside a bold pair (`n >= 2`).
fn emphasis(c: &[char], bold: bool, out: &mut Vec<(char, bool)>) {
    let mut i = 0;
    while i < c.len() {
        let m = c[i];
        if m != '*' && m != '_' {
            out.push((m, bold));
            i += 1;
            continue;
        }
        let n = c[i..].iter().take_while(|&&x| x == m).count();
        let after = i + n;
        let opener_ok = n <= 3
            && c.get(after).is_some_and(|x| !x.is_whitespace())
            && (m == '*' || !is_word(i.checked_sub(1).and_then(|p| c.get(p))));
        if opener_ok {
            if let Some(j) = find_closer(
                c,
                after,
                m,
                n,
                is_word(i.checked_sub(1).and_then(|p| c.get(p))),
            ) {
                emphasis(&c[after..j], bold || n >= 2, out);
                i = j + n;
                continue;
            }
        }
        for _ in 0..n {
            out.push((m, bold));
        }
        i = after;
    }
}

fn find_closer(c: &[char], from: usize, m: char, n: usize, prev_word: bool) -> Option<usize> {
    let mut j = from;
    while j < c.len() {
        if c[j] != m {
            j += 1;
            continue;
        }
        let run = c[j..].iter().take_while(|&&x| x == m).count();
        if run == n && j > from && !c[j - 1].is_whitespace() {
            let next = c.get(j + n);
            let ok = if m == '_' {
                !is_word(next)
            } else {
                !(prev_word && is_word(next))
            };
            if ok {
                return Some(j);
            }
        }
        j += run;
    }
    None
}

/// Finds the index of the `]` matching the `[` at `open`, honouring nesting.
fn matching_bracket(c: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in c.iter().enumerate().skip(open) {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_seq(c: &[char], from: usize, pat: &[char]) -> Option<usize> {
    if c.len() < pat.len() {
        return None;
    }
    (from..=c.len() - pat.len()).find(|&i| c[i..i + pat.len()] == *pat)
}

/// `(` at `open` -> index of its `)` (nesting-aware).
fn matching_paren(c: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, ch) in c.iter().enumerate().skip(open) {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Strips inline markup: links and wikilinks become their text; images and embeds vanish;
/// emphasis markers are removed.
pub fn clean_inline(s: &str) -> String {
    clean_inline_bold(s).0
}

/// [`clean_inline`] plus the bold ranges (half-open char offsets into the returned text,
/// sorted, merged). Emphasis is stripped after link removal; whitespace is collapsed last
/// with the bold flag carried per char, so offsets are valid against the final text.
fn clean_inline_bold(s: &str) -> (String, Vec<(u32, u32)>) {
    let flagged = strip_emphasis(&inline_links(s));
    let mut chars: Vec<(char, bool)> = Vec::with_capacity(flagged.len());
    let mut pending: Option<bool> = None; // flag of the first whitespace in a pending run
    for (ch, b) in flagged {
        if ch.is_whitespace() {
            pending.get_or_insert(b);
            continue;
        }
        if let Some(wb) = pending.take() {
            if !chars.is_empty() {
                chars.push((' ', wb));
            }
        }
        chars.push((ch, b));
    }
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for (k, &(ch, b)) in chars.iter().enumerate() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        // A joining space extends a run but never starts one.
        if !b || (ch == ' ' && ranges.last().is_none_or(|r| r.1 != k)) {
            continue;
        }
        match ranges.last_mut() {
            Some(r) if r.1 == k => r.1 = k + 1,
            _ => ranges.push((k, k + 1)),
        }
    }
    // ...and never ends one.
    for r in &mut ranges {
        while r.1 > r.0 && chars[r.1 as usize - 1].0 == ' ' {
            r.1 -= 1;
        }
    }
    ranges.retain(|r| r.0 < r.1);
    (chars.iter().map(|&(c, _)| c).collect(), ranges)
}

/// Link/wikilink/image pass of [`clean_inline`]; emphasis is left in place.
fn inline_links(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '!' && c.get(i + 1) == Some(&'[') && c.get(i + 2) == Some(&'[') {
            if let Some(e) = find_seq(&c, i + 3, &[']', ']']) {
                i = e + 2;
                continue;
            }
        } else if c[i] == '!' && c.get(i + 1) == Some(&'[') {
            if let Some(close) = matching_bracket(&c, i + 1) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(p) = matching_paren(&c, close + 1) {
                        i = p + 1;
                        continue;
                    }
                }
            }
        } else if c[i] == '[' && c.get(i + 1) == Some(&'[') {
            if let Some(e) = find_seq(&c, i + 2, &[']', ']']) {
                let inner: String = c[i + 2..e].iter().collect();
                let text = match inner.split_once('|') {
                    Some((_, alias)) => alias.to_string(),
                    None => inner,
                };
                out.push_str(&text);
                i = e + 2;
                continue;
            }
        } else if c[i] == '[' {
            if let Some(close) = matching_bracket(&c, i) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(p) = matching_paren(&c, close + 1) {
                        let inner: String = c[i + 1..close].iter().collect();
                        out.push_str(&inline_links(&inner));
                        i = p + 1;
                        continue;
                    }
                }
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

/// One piece of a paragraph split at its images.
enum Seg {
    Text(String),
    Image(Block),
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(Ok(v)) = s.get(i + 1..i + 3).map(|h| u8::from_str_radix(h, 16)) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn file_stem(p: &str) -> String {
    let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
    name.rsplit_once('.').map_or(name, |(s, _)| s).to_string()
}

/// An image block for `target`, or `None` when it is not an image extension.
fn image_block(target: &str, alt: &str, wiki: bool) -> Option<Block> {
    let mut t = target.trim();
    if !wiki {
        t = t
            .strip_prefix('<')
            .map_or(t, |x| x.split('>').next().unwrap_or(x));
        t = t.split(" \"").next().unwrap_or(t).trim();
    }
    let t = t.split('#').next().unwrap_or(t).trim();
    let remote = t.starts_with("http://") || t.starts_with("https://");
    let plain = t.split('?').next().unwrap_or(t);
    let ext = plain.rsplit_once('.')?.1.to_ascii_lowercase();
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let mut alt = clean_inline(alt);
    if alt.is_empty() {
        alt = file_stem(plain);
    }
    if alt.is_empty() {
        alt = "image".into();
    }
    let mut b = block("image", String::new(), None);
    b.src = Some(None);
    b.alt = Some(alt);
    if !remote {
        b.img = Some(ImgRef {
            path: percent_decode(t),
            wiki,
        });
    }
    Some(b)
}

/// Splits inline text at image syntax pointing at an image extension. Other links and
/// embeds are left in the text (and cleaned by [`clean_inline`] later).
fn split_images(s: &str) -> Vec<Seg> {
    let c: Vec<char> = s.chars().collect();
    let mut segs = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '!' && c.get(i + 1) == Some(&'[') && c.get(i + 2) == Some(&'[') {
            if let Some(e) = find_seq(&c, i + 3, &[']', ']']) {
                let inner: String = c[i + 3..e].iter().collect();
                let (path, alias) = inner.split_once('|').unwrap_or((&inner, ""));
                // `|300` / `|300x200` are size hints, not alt text.
                let alias = if alias.chars().all(|x| x.is_ascii_digit() || x == 'x') {
                    ""
                } else {
                    alias
                };
                if let Some(b) = image_block(path, alias, true) {
                    segs.push(Seg::Text(std::mem::take(&mut text)));
                    segs.push(Seg::Image(b));
                    i = e + 2;
                    continue;
                }
                text.extend(&c[i..e + 2]);
                i = e + 2;
                continue;
            }
        } else if c[i] == '!' && c.get(i + 1) == Some(&'[') {
            if let Some(close) = matching_bracket(&c, i + 1) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(p) = matching_paren(&c, close + 1) {
                        let alt: String = c[i + 2..close].iter().collect();
                        let target: String = c[close + 2..p].iter().collect();
                        if let Some(b) = image_block(&target, &alt, false) {
                            segs.push(Seg::Text(std::mem::take(&mut text)));
                            segs.push(Seg::Image(b));
                            i = p + 1;
                            continue;
                        }
                        text.extend(&c[i..=p]);
                        i = p + 1;
                        continue;
                    }
                }
            }
        } else if c[i] == '[' && c.get(i + 1) != Some(&'[') {
            if let Some(close) = matching_bracket(&c, i) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(p) = matching_paren(&c, close + 1) {
                        // A linked image `[![alt](img)](href)` (the Substack chart shape)
                        // keeps its image; the link target is dropped.
                        let inner: String = c[i + 1..close].iter().collect();
                        let inner_segs = split_images(&inner);
                        if inner_segs.iter().any(|s| matches!(s, Seg::Image(_))) {
                            for s in inner_segs {
                                match s {
                                    Seg::Text(t) => text.push_str(&t),
                                    Seg::Image(b) => {
                                        segs.push(Seg::Text(std::mem::take(&mut text)));
                                        segs.push(Seg::Image(b));
                                    }
                                }
                            }
                            i = p + 1;
                            continue;
                        }
                        text.extend(&c[i..=p]);
                        i = p + 1;
                        continue;
                    }
                }
            }
        }
        text.push(c[i]);
        i += 1;
    }
    segs.push(Seg::Text(text));
    segs
}

fn is_rule(t: &str) -> bool {
    let mut it = t.chars().filter(|c| !c.is_whitespace());
    let Some(first) = it.next() else { return false };
    matches!(first, '-' | '*' | '_') && t.chars().filter(|c| !c.is_whitespace()).count() >= 3 && {
        t.chars().all(|c| c == first || c.is_whitespace())
    }
}

/// `-`, `*`, `+` or `1.`/`1)` followed by a space: returns the item text.
fn list_marker(t: &str) -> Option<&str> {
    let b = t.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && b[1] == b' ' {
        return Some(&t[2..]);
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && b.len() > digits + 1
        && matches!(b[digits], b'.' | b')')
        && b[digits + 1] == b' '
    {
        return Some(&t[digits + 2..]);
    }
    None
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    Some((u8::try_from(hashes).ok()?, text))
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Open {
    None,
    Paragraph,
    ListItem,
    Quote,
}

/// `[!type]`, optional `-`/`+`, optional title -> `(type lowercased, title)`.
fn callout_head(first: &str) -> Option<(String, String)> {
    let rest = first.trim().strip_prefix("[!")?;
    let (ty, after) = rest.split_once(']')?;
    if ty.is_empty()
        || !ty
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let title = after.trim_start_matches(['-', '+']).trim();
    Some((ty.to_lowercase(), title.to_string()))
}

fn capitalise(s: &str) -> String {
    let mut it = s.chars();
    it.next()
        .map(|f| f.to_uppercase().collect::<String>() + it.as_str())
        .unwrap_or_default()
}

/// Indentation width of a raw line (tab = 4).
fn indent_width(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Removes one `>` level (and one optional following space) from a raw quote line.
fn unquote(line: &str) -> &str {
    let t = line.trim_start();
    let r = t.strip_prefix('>').unwrap_or(t);
    r.strip_prefix(' ').unwrap_or(r)
}

pub fn to_blocks(md: &str) -> Vec<Block> {
    let md = strip_comments(&normalise_chars(md));
    let mut lines = md.lines().peekable();
    // Front matter: `---` on the very first line up to the next `---` / `...`.
    if lines.peek().is_some_and(|l| l.trim_end() == "---") {
        lines.next();
        let mut closed = false;
        for l in lines.by_ref() {
            if matches!(l.trim_end(), "---" | "...") {
                closed = true;
                break;
            }
        }
        if !closed {
            return Vec::new(); // unterminated front matter: nothing usable
        }
    }
    let rest: Vec<&str> = lines.collect();
    parse_lines(&rest)
}

fn parse_lines(lines: &[&str]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut buf = String::new();
    let mut open = Open::None;
    let mut level: Option<u8> = None;
    let mut fence: Option<String> = None;
    let mut stack: Vec<usize> = Vec::new();

    fn flush(blocks: &mut Vec<Block>, buf: &mut String, open: &mut Open, level: Option<u8>) {
        let kind = match open {
            Open::Paragraph => "paragraph",
            Open::ListItem => "listItem",
            Open::Quote => "quote",
            Open::None => "",
        };
        if kind.is_empty() {
            buf.clear();
            return;
        }
        let lvl = if kind == "listItem" { level } else { None };
        if kind == "quote" {
            if let Some(b) = text_block(kind, buf, None) {
                blocks.push(b);
            }
        } else {
            for seg in split_images(buf) {
                match seg {
                    Seg::Text(t) => {
                        if let Some(b) = text_block(kind, &t, lvl) {
                            blocks.push(b);
                        }
                    }
                    Seg::Image(b) => blocks.push(b),
                }
            }
        }
        buf.clear();
        *open = Open::None;
    }

    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        idx += 1;
        let t = line.trim();
        if let Some(f) = &fence {
            if t.starts_with(f.as_str()) {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            flush(&mut blocks, &mut buf, &mut open, level);
            stack.clear();
            fence = Some(t[..3].to_string());
            continue;
        }
        if t.is_empty() {
            flush(&mut blocks, &mut buf, &mut open, level);
            continue;
        }
        if let Some((lv, text)) = heading(t) {
            flush(&mut blocks, &mut buf, &mut open, level);
            stack.clear();
            if let Some(b) = text_block("heading", text, Some(lv)) {
                blocks.push(b);
            }
            continue;
        }
        if is_rule(t) {
            flush(&mut blocks, &mut buf, &mut open, level);
            stack.clear();
            continue;
        }
        if let Some(rest) = t.strip_prefix('>') {
            if open != Open::Quote {
                flush(&mut blocks, &mut buf, &mut open, level);
                stack.clear();
                if let Some((ty, title)) = callout_head(rest) {
                    let mut body: Vec<&str> = Vec::new();
                    while idx < lines.len() && lines[idx].trim_start().starts_with('>') {
                        body.push(unquote(lines[idx]));
                        idx += 1;
                    }
                    let mut b = text_block("callout", &title, None)
                        .unwrap_or_else(|| block("callout", capitalise(&ty), None));
                    b.callout_type = Some(ty);
                    blocks.push(b);
                    for mut inner in parse_lines(&body) {
                        inner.quoted = Some(true);
                        blocks.push(inner);
                    }
                    continue;
                }
                open = Open::Quote;
            }
            if !buf.is_empty() {
                buf.push(' ');
            }
            buf.push_str(rest.trim_start_matches('>').trim());
            continue;
        }
        if let Some(item) = list_marker(t) {
            flush(&mut blocks, &mut buf, &mut open, level);
            let w = indent_width(line);
            while stack.last().is_some_and(|&top| top > w) {
                stack.pop();
            }
            if stack.last().is_none_or(|&top| w >= top + 2) {
                stack.push(w);
            }
            let depth = (stack.len() - 1).min(3);
            level = (depth > 0).then_some(depth as u8);
            open = Open::ListItem;
            buf.push_str(item);
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if open == Open::ListItem && indented {
            buf.push(' ');
            buf.push_str(t);
            continue;
        }
        if open != Open::Paragraph {
            flush(&mut blocks, &mut buf, &mut open, level);
            stack.clear();
            open = Open::Paragraph;
        } else {
            buf.push(' ');
        }
        buf.push_str(t);
    }
    flush(&mut blocks, &mut buf, &mut open, level);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kt(md: &str) -> Vec<(&'static str, String, Option<u8>)> {
        to_blocks(md)
            .into_iter()
            .map(|b| (b.kind, b.text, b.level))
            .collect()
    }

    #[test]
    fn front_matter_dropped() {
        let md = "---\ntitle: X\nread: false\n---\n# Head\n\nBody line.\n";
        assert_eq!(
            kt(md),
            vec![
                ("heading", "Head".into(), Some(1)),
                ("paragraph", "Body line.".into(), None)
            ]
        );
    }

    #[test]
    fn unterminated_front_matter_yields_nothing() {
        assert!(to_blocks("---\ntitle: X\nstill going\n").is_empty());
    }

    #[test]
    fn every_block_type() {
        let md = "## Two ##\nfirst line\nsecond line\n\n- apple\n* pear\n+ plum\n1. one\n2) two\n  continued\n\n> quoted\n> more\n\n###### Six\n";
        assert_eq!(
            kt(md),
            vec![
                ("heading", "Two".into(), Some(2)),
                ("paragraph", "first line second line".into(), None),
                ("listItem", "apple".into(), None),
                ("listItem", "pear".into(), None),
                ("listItem", "plum".into(), None),
                ("listItem", "one".into(), None),
                ("listItem", "two continued".into(), None),
                ("quote", "quoted more".into(), None),
                ("heading", "Six".into(), Some(6)),
            ]
        );
    }

    #[test]
    fn code_fences_and_rules_dropped() {
        let md =
            "before\n\n```rust\n# not a heading\n- not a list\n```\n\n---\n\n~~~\nx\n~~~\nafter\n";
        assert_eq!(
            kt(md),
            vec![
                ("paragraph", "before".into(), None),
                ("paragraph", "after".into(), None)
            ]
        );
    }

    #[test]
    fn links_wikilinks_images_embeds() {
        assert_eq!(
            clean_inline("see [the page](https://x.test/a_(b)) now"),
            "see the page now"
        );
        assert_eq!(
            clean_inline("a [[Target|Alias]] b [[Plain]] c"),
            "a Alias b Plain c"
        );
        assert_eq!(
            clean_inline("x ![alt](img.png) y ![[embed.png]] z"),
            "x y z"
        );
        assert_eq!(clean_inline("[![alt](i.png)](https://x.test)"), "");
        assert_eq!(clean_inline("[unclosed and [[open"), "[unclosed and [[open");
        assert_eq!(clean_inline("[a [nested] b](u)"), "a [nested] b");
    }

    #[test]
    fn image_only_paragraph_becomes_image_blocks() {
        let b = to_blocks("![pic](a.png)\n\n![[b.png]]\n");
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].kind, b[0].alt.as_deref()), ("image", Some("pic")));
        assert_eq!((b[1].kind, b[1].alt.as_deref()), ("image", Some("b")));
    }

    #[test]
    fn linked_image_becomes_image_block() {
        let b = to_blocks("[![](d/_attachments/x_MD5.png)](https://cdn.test/a,b)\n\ntext\n");
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].kind, b[0].alt.as_deref()), ("image", Some("x_MD5")));
        assert_eq!(b[0].img.as_ref().unwrap().path, "d/_attachments/x_MD5.png");
        assert_eq!((b[1].kind, b[1].text.as_str()), ("paragraph", "text"));
    }

    #[test]
    fn comments_inline_and_multiline() {
        assert_eq!(
            kt("keep %% hidden %% this\n\n%% a\nmulti\nline %%\nafter\n"),
            vec![
                ("paragraph", "keep this".into(), None),
                ("paragraph", "after".into(), None)
            ]
        );
        assert_eq!(
            kt("before\n\n%% never closed\nsecret\n"),
            vec![("paragraph", "before".into(), None)]
        );
    }

    fn cb(s: &str) -> (String, Vec<(u32, u32)>) {
        clean_inline_bold(s)
    }

    #[test]
    fn bold_ranges_for_pairs() {
        assert_eq!(cb("**a**"), ("a".into(), vec![(0, 1)]));
        assert_eq!(cb("x __ab__ y"), ("x ab y".into(), vec![(2, 4)]));
        assert_eq!(cb("***a*** b"), ("a b".into(), vec![(0, 1)]));
        assert_eq!(cb("*a* _b_"), ("a b".into(), vec![]));
        assert_eq!(cb("**a"), ("**a".into(), vec![]));
        assert_eq!(cb("a **b"), ("a **b".into(), vec![]));
    }

    #[test]
    fn bold_ranges_nested_and_merged() {
        assert_eq!(cb("**a *b* c**"), ("a b c".into(), vec![(0, 5)]));
        assert_eq!(cb("**a __b__ c** d"), ("a b c d".into(), vec![(0, 5)]));
        assert_eq!(cb("**a** **b**"), ("a b".into(), vec![(0, 1), (2, 3)]));
    }

    #[test]
    fn bold_ranges_count_chars_not_bytes() {
        assert_eq!(cb("é😀 **é😀**"), ("é😀 é😀".into(), vec![(3, 5)]));
    }

    #[test]
    fn bold_ranges_survive_later_cleaning() {
        // links, wikilinks, embeds and whitespace collapse all shift offsets
        let (t, r) = cb("  [[P|al]]   ![[e.png]]  [**x  y**](u)\t **z**  ");
        assert_eq!(t, "al x y z");
        assert_eq!(r, vec![(3, 6), (7, 8)]);
        let b = to_blocks("%% c %% a  **b** [[X|yy]] **c**\n");
        assert_eq!(
            (b[0].text.as_str(), b[0].bold.clone()),
            ("a b yy c", vec![(2, 3), (7, 8)])
        );
        let h = to_blocks("# H **b**\n");
        assert_eq!(h[0].bold, vec![(2, 3)]);
    }

    #[test]
    fn emphasis_stripped_without_mangling() {
        assert_eq!(
            clean_inline("**bold** __bold2__ *it* _it2_ ***both***"),
            "bold bold2 it it2 both"
        );
        assert_eq!(clean_inline("a **bold *nested* x** b"), "a bold nested x b");
        for keep in [
            "snake_case_words here",
            "2*3*4",
            "a * b",
            "a lone * star",
            "a lone _ under",
            "a * b * c",
            "end_ _start",
        ] {
            assert_eq!(clean_inline(keep), keep, "{keep}");
        }
    }

    #[test]
    fn invisible_characters_stripped() {
        assert_eq!(
            kt("a\u{200B}b\u{FEFF}c\u{2060}d\u{034F}e\u{FE0F}f\u{200F}g\n"),
            vec![("paragraph", "abcdefg".into(), None)]
        );
        assert_eq!(
            kt("x\u{00A0}y\u{2007}z\n"),
            vec![("paragraph", "x y z".into(), None)]
        );
    }

    #[test]
    fn callout_with_and_without_title() {
        let b =
            to_blocks("> [!tip]- Handy trick\n> body line\n> more\n\n> [!WARNING]\n> careful\n");
        assert_eq!(b[0].kind, "callout");
        assert_eq!(b[0].text, "Handy trick");
        assert_eq!(b[0].callout_type.as_deref(), Some("tip"));
        assert_eq!(
            (b[1].kind, b[1].text.as_str(), b[1].quoted),
            ("paragraph", "body line more", Some(true))
        );
        assert_eq!(
            (b[2].text.as_str(), b[2].callout_type.as_deref()),
            ("Warning", Some("warning"))
        );
        assert_eq!(b[3].quoted, Some(true));
        let v = serde_json::to_value(&b[0]).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"kind":"callout","text":"Handy trick","level":null,"calloutType":"tip"})
        );
    }

    #[test]
    fn callout_body_keeps_lists_and_nested_quotes() {
        let b = to_blocks("> [!note] Title\n> - one\n>   - two\n> > deep\n");
        let got: Vec<_> = b
            .iter()
            .map(|b| (b.kind, b.text.as_str(), b.level, b.quoted))
            .collect();
        assert_eq!(
            got,
            vec![
                ("callout", "Title", None, None),
                ("listItem", "one", None, Some(true)),
                ("listItem", "two", Some(1), Some(true)),
                ("quote", "deep", None, Some(true)),
            ]
        );
    }

    #[test]
    fn plain_quote_is_not_a_callout() {
        assert_eq!(
            kt("> [not a callout] x\n"),
            vec![("quote", "[not a callout] x".into(), None)]
        );
    }

    #[test]
    fn nested_list_levels() {
        let md = "- a\n  - b\n    - c\n      - d\n        - e\n  - b2\n- a2\n\t- tab\n";
        let got: Vec<_> = to_blocks(md)
            .iter()
            .map(|b| (b.text.clone(), b.level))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a".into(), None),
                ("b".into(), Some(1)),
                ("c".into(), Some(2)),
                ("d".into(), Some(3)),
                ("e".into(), Some(3)),
                ("b2".into(), Some(1)),
                ("a2".into(), None),
                ("tab".into(), Some(1)),
            ]
        );
    }

    #[test]
    fn image_splits_paragraph_both_syntaxes() {
        let b = to_blocks("before ![the *alt*](pics/a%20b.png \"title\") mid ![[c.JPG|cap]] after ![[d.png|300]]\n");
        let got: Vec<_> = b
            .iter()
            .map(|b| (b.kind, b.text.as_str(), b.alt.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("paragraph", "before", None),
                ("image", "", Some("the alt")),
                ("paragraph", "mid", None),
                ("image", "", Some("cap")),
                ("paragraph", "after", None),
                ("image", "", Some("d")),
            ]
        );
        assert_eq!(
            b[1].img,
            Some(ImgRef {
                path: "pics/a b.png".into(),
                wiki: false
            })
        );
        assert_eq!(
            b[3].img,
            Some(ImgRef {
                path: "c.JPG".into(),
                wiki: true
            })
        );
        let v = serde_json::to_value(&b[1]).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"kind":"image","level":null,"src":null,"alt":"the alt"})
        );
    }

    #[test]
    fn remote_and_non_image_embeds() {
        let b = to_blocks(
            "![r](https://x.test/p.png)\n\nsee ![[note]] and [l](a.png) and ![x](doc.pdf) end\n",
        );
        assert_eq!(b[0].kind, "image");
        assert_eq!(b[0].src, Some(None));
        assert_eq!(b[0].img, None);
        assert_eq!(b.len(), 2);
        assert_eq!(b[1].text, "see and l and end");
    }

    #[test]
    fn hash_without_space_is_paragraph() {
        assert_eq!(
            kt("#tag line\n"),
            vec![("paragraph", "#tag line".into(), None)]
        );
    }
}
