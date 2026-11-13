//! Markdown note -> block model (front matter, headings, paragraphs, list items, quotes).

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Block {
    pub kind: &'static str,
    pub text: String,
    pub level: Option<u8>,
}

fn block(kind: &'static str, text: String, level: Option<u8>) -> Block {
    Block { kind, text, level }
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

/// Strips inline markup: links and wikilinks become their text; images and embeds vanish.
pub fn clean_inline(s: &str) -> String {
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
                        out.push_str(&clean_inline(&inner));
                        i = p + 1;
                        continue;
                    }
                }
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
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

pub fn to_blocks(md: &str) -> Vec<Block> {
    let mut lines = md.lines().peekable();
    // Front matter: `---` on the very first line up to the next `---` / `...`.
    if lines.peek().is_some_and(|l| l.trim_end() == "---") {
        lines.next();
        let mut closed = false;
        let mut skipped = Vec::new();
        for l in lines.by_ref() {
            if matches!(l.trim_end(), "---" | "...") {
                closed = true;
                break;
            }
            skipped.push(l);
        }
        if !closed {
            return Vec::new(); // unterminated front matter: nothing usable
        }
    }

    let mut blocks = Vec::new();
    let mut buf = String::new();
    let mut open = Open::None;
    let mut fence: Option<String> = None;

    fn flush(blocks: &mut Vec<Block>, buf: &mut String, open: &mut Open) {
        let text = clean_inline(buf);
        let kind = match open {
            Open::Paragraph => "paragraph",
            Open::ListItem => "listItem",
            Open::Quote => "quote",
            Open::None => "",
        };
        if !kind.is_empty() && !text.is_empty() {
            blocks.push(block(kind, text, None));
        }
        buf.clear();
        *open = Open::None;
    }

    for line in lines {
        let t = line.trim();
        if let Some(f) = &fence {
            if t.starts_with(f.as_str()) {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            flush(&mut blocks, &mut buf, &mut open);
            fence = Some(t[..3].to_string());
            continue;
        }
        if t.is_empty() {
            flush(&mut blocks, &mut buf, &mut open);
            continue;
        }
        if let Some((level, text)) = heading(t) {
            flush(&mut blocks, &mut buf, &mut open);
            let text = clean_inline(text);
            if !text.is_empty() {
                blocks.push(block("heading", text, Some(level)));
            }
            continue;
        }
        if is_rule(t) {
            flush(&mut blocks, &mut buf, &mut open);
            continue;
        }
        if let Some(rest) = t.strip_prefix('>') {
            if open != Open::Quote {
                flush(&mut blocks, &mut buf, &mut open);
                open = Open::Quote;
            }
            if !buf.is_empty() {
                buf.push(' ');
            }
            buf.push_str(rest.trim_start_matches('>').trim());
            continue;
        }
        if let Some(item) = list_marker(t) {
            flush(&mut blocks, &mut buf, &mut open);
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
            flush(&mut blocks, &mut buf, &mut open);
            open = Open::Paragraph;
        } else {
            buf.push(' ');
        }
        buf.push_str(t);
    }
    flush(&mut blocks, &mut buf, &mut open);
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
    fn image_only_paragraph_vanishes() {
        assert!(to_blocks("![pic](a.png)\n\n![[b.png]]\n").is_empty());
    }

    #[test]
    fn hash_without_space_is_paragraph() {
        assert_eq!(
            kt("#tag line\n"),
            vec![("paragraph", "#tag line".into(), None)]
        );
    }
}
