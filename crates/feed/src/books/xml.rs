//! Small owned XML/XHTML tokenizer for Calibre-normalised EPUB documents: tags, attributes,
//! entities (named basics and numeric); comments, CDATA, processing instructions and
//! doctypes are skipped. Element and attribute names are lowercased.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        empty: bool,
    },
    End(String),
    Text(String),
}

impl Tok {
    /// Attribute `key` of a start tag.
    pub fn attr(&self, key: &str) -> Option<&str> {
        match self {
            Tok::Start { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }
}

/// `dc:title` -> `title`.
pub fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, l)| l)
}

/// Whether the whitespace-separated `epub:type` of `t` names any of `kinds`.
pub fn epub_type(t: &Tok, kinds: &[&str]) -> bool {
    t.attr("epub:type")
        .is_some_and(|v| v.split_whitespace().any(|w| kinds.contains(&w)))
}

fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let v = match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(v);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "copy" => '©',
        "shy" => '\u{ad}',
        _ => return None,
    })
}

/// Decodes entity references; an unknown one is kept verbatim.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest[1..].find(';').filter(|&j| j <= 10) {
            Some(j) if entity(&rest[1..=j]).is_some() => {
                out.extend(entity(&rest[1..=j]));
                rest = &rest[j + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_tag(body: &str) -> Option<Tok> {
    if let Some(name) = body.strip_prefix('/') {
        return Some(Tok::End(name.trim().to_ascii_lowercase()));
    }
    let (body, empty) = match body.strip_suffix('/') {
        Some(b) => (b, true),
        None => (body, false),
    };
    let name_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
    let name = body[..name_end].to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let mut attrs = Vec::new();
    let mut r = body[name_end..].trim_start();
    while !r.is_empty() {
        let k_end = r
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(r.len());
        let key = r[..k_end].to_ascii_lowercase();
        r = r[k_end..].trim_start();
        let Some(after_eq) = r.strip_prefix('=') else {
            if !key.is_empty() {
                attrs.push((key, String::new()));
            }
            continue;
        };
        r = after_eq.trim_start();
        let val;
        if let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let end = r[1..].find(q).map_or(r.len(), |e| e + 1);
            val = &r[1..end];
            r = r.get(end + 1..).unwrap_or("");
        } else {
            let end = r.find(char::is_whitespace).unwrap_or(r.len());
            val = &r[..end];
            r = &r[end..];
        }
        attrs.push((key, unescape(val)));
        r = r.trim_start();
    }
    Some(Tok::Start { name, attrs, empty })
}

/// Tokenizes `s`; malformed markup degrades to text or is dropped, never an error.
pub fn tokens(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            out.push(Tok::Text(unescape(rest)));
            break;
        };
        if lt > 0 {
            out.push(Tok::Text(unescape(&rest[..lt])));
        }
        rest = &rest[lt..];
        let skip_to = |pat: &str, from: usize| rest[from..].find(pat).map(|i| from + i + pat.len());
        let end = if rest.starts_with("<!--") {
            skip_to("-->", 4)
        } else if rest.starts_with("<![CDATA[") {
            skip_to("]]>", 9)
        } else if rest.starts_with("<?") {
            skip_to("?>", 2)
        } else if rest.starts_with("<!") {
            skip_to(">", 2)
        } else {
            let e = skip_to(">", 1);
            if let Some(t) = e.and_then(|e| parse_tag(rest[1..e - 1].trim())) {
                out.push(t);
            }
            e
        };
        match end {
            Some(e) => rest = &rest[e..],
            None => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_tags_attrs_entities() {
        let t = tokens(
            "<?xml v?><!-- c --><p class='a b' epub:type=\"noteref\">x &amp; &#233;&#x263A; &bogus;<br/></P><![CDATA[z]]>",
        );
        assert_eq!(t.len(), 4);
        assert_eq!(t[0].attr("class"), Some("a b"));
        assert!(epub_type(&t[0], &["noteref"]));
        assert_eq!(t[1], Tok::Text("x & é☺ &bogus;".into()));
        assert!(matches!(&t[2], Tok::Start { name, empty: true, .. } if name == "br"));
        assert_eq!(t[3], Tok::End("p".into()));
        assert_eq!(local("dc:title"), "title");
    }
}
