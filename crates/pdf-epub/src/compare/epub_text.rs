//! Reads the text of a finished EPUB back: spine order, tags removed, entities decoded, head
//! left out. Knows nothing of the writer's book model.

use std::collections::BTreeMap;

/// Largest member this reader inflates.
const MAX_MEMBER: usize = 64 * 1024 * 1024;

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        b.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn le32(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// Members by name, from the central directory.
fn members(zip: &[u8]) -> Option<BTreeMap<String, Vec<u8>>> {
    let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let (count, mut at) = (le16(zip, end + 10)?, le32(zip, end + 16)?);
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let method = le16(zip, at + 10)?;
        let size = le32(zip, at + 20)?;
        let name_len = le16(zip, at + 28)?;
        let local = le32(zip, at + 42)?;
        let name = String::from_utf8(zip.get(at + 46..at + 46 + name_len)?.to_vec()).ok()?;
        at += 46 + name_len + le16(zip, at + 30)? + le16(zip, at + 32)?;
        let data = local + 30 + le16(zip, local + 26)? + le16(zip, local + 28)?;
        let raw = zip.get(data..data + size)?;
        let bytes = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, MAX_MEMBER).ok()?,
            _ => return None,
        };
        out.insert(name, bytes);
    }
    Some(out)
}

fn attribute<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag.get(at..)?.split('"').next()
}

fn decode(entity: &str) -> Option<char> {
    Some(match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        e => {
            let n = e.strip_prefix('#')?;
            let code = match n.strip_prefix('x') {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// The text of one XHTML body; a block tag becomes a space.
fn body_text(html: &str, out: &mut String) {
    let Some(start) = html.find("<body") else {
        return;
    };
    let mut rest = &html[start..];
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            let end = rest.find('>').map_or(rest.len(), |e| e + 1);
            let name = rest[1..end].trim_start_matches('/');
            let inline = ["a ", "a>", "b>", "i>", "sup>"]
                .iter()
                .any(|t| name.starts_with(t));
            if !inline {
                out.push(' ');
            }
            rest = &rest[end..];
            continue;
        }
        if c == '&' {
            if let Some((e, d)) = rest
                .find(';')
                .and_then(|e| Some((e, decode(rest.get(1..e)?)?)))
            {
                out.push(d);
                rest = &rest[e + 1..];
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
}

/// The whole text in reading order; an error names what is missing.
pub(super) fn read(zip: &[u8]) -> Result<String, String> {
    let members = members(zip).ok_or("the EPUB cannot be read back")?;
    let text = |name: &str| {
        members
            .get(name)
            .and_then(|b| std::str::from_utf8(b).ok())
            .ok_or_else(|| format!("the EPUB has no readable {name}"))
    };
    let container = text("META-INF/container.xml")?;
    let opf_name = container
        .split('<')
        .find(|t| t.starts_with("rootfile "))
        .and_then(|t| attribute(t, "full-path"))
        .ok_or("the EPUB names no package file")?;
    let opf = text(opf_name)?;
    let dir = opf_name.rsplit_once('/').map_or("", |(d, _)| d);
    let tags = || opf.split('<').filter(|t| !t.starts_with('/'));
    let items: BTreeMap<&str, &str> = tags()
        .filter(|t| t.starts_with("item "))
        .filter(|t| attribute(t, "properties") != Some("nav"))
        .filter_map(|t| Some((attribute(t, "id")?, attribute(t, "href")?)))
        .collect();
    let mut out = String::new();
    for id in tags()
        .filter(|t| t.starts_with("itemref "))
        .filter_map(|t| attribute(t, "idref"))
    {
        if let Some(href) = items.get(id) {
            let name = if dir.is_empty() {
                (*href).to_owned()
            } else {
                format!("{dir}/{href}")
            };
            body_text(text(&name)?, &mut out);
            out.push(' ');
        }
    }
    Ok(out)
}
