//! `META-INF/container.xml` -> OPF: metadata, manifest, spine, and the TOC (EPUB 3 `nav`,
//! falling back to the NCX). Member paths are archive-absolute and normalised.

use super::xml::{epub_type, local, tokens, Tok};
use super::zip::Zip;
use crate::util::percent_decode_lossy;

#[derive(Debug, Clone, Default)]
pub struct Opf {
    pub title: Option<String>,
    pub author: Option<String>,
    /// Sort form of `author`: its `opf:file-as` (EPUB 2), else the `file-as` that refines it.
    pub author_file_as: Option<String>,
    /// Spine documents in reading order (member paths).
    pub spine: Vec<String>,
    /// Stylesheet members.
    pub css: Vec<String>,
    nav: Option<String>,
    ncx: Option<String>,
}

/// One raw TOC entry: title, depth, member path with an optional `#fragment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawToc {
    pub title: String,
    pub level: u8,
    pub href: String,
}

/// Resolves `href` (percent-encoded, relative to the member `base`) to a normalised member
/// path, keeping a `#fragment`. `None` for an external URL or a path escaping the root.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    if href.contains("://") || href.starts_with("mailto:") {
        return None;
    }
    let (path, frag) = match href.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (href, None),
    };
    let decoded = percent_decode_lossy(path);
    let mut parts: Vec<&str> = if path.is_empty() {
        base.split('/').collect()
    } else {
        base.rsplit_once('/')
            .map_or(vec![], |(d, _)| d.split('/').collect())
    };
    if !path.is_empty() {
        for seg in decoded.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                s => parts.push(s),
            }
        }
    }
    let p = parts.join("/");
    Some(match frag {
        Some(f) => format!("{p}#{}", percent_decode_lossy(f)),
        None => p,
    })
}

fn text_until(toks: &[Tok], from: usize, end: &str) -> (String, usize) {
    let mut s = String::new();
    let mut i = from;
    while i < toks.len() {
        match &toks[i] {
            Tok::End(n) if local(n) == end => break,
            Tok::Text(t) => s.push_str(t),
            _ => {}
        }
        i += 1;
    }
    (s.split_whitespace().collect::<Vec<_>>().join(" "), i)
}

impl Opf {
    pub fn read(zip: &Zip) -> Result<(String, Opf), String> {
        let container = zip.text("META-INF/container.xml")?;
        let opf_path = tokens(&container)
            .iter()
            .find_map(|t| match t {
                Tok::Start { name, .. } if local(name) == "rootfile" => {
                    t.attr("full-path").map(str::to_string)
                }
                _ => None,
            })
            .ok_or("container.xml names no rootfile")?;
        let toks = tokens(&zip.text(&opf_path)?);
        let mut o = Opf::default();
        let mut items: Vec<(String, String, String, String)> = Vec::new(); // id, path, type, props
        let mut spine_ids = Vec::new();
        let mut toc_id = None;
        let mut author_id = None;
        let mut file_as: Vec<(&str, String)> = Vec::new(); // refined id, value
        for (i, t) in toks.iter().enumerate() {
            let Tok::Start { name, attrs, empty } = t else {
                continue;
            };
            match local(name) {
                "title" if o.title.is_none() => {
                    o.title = Some(text_until(&toks, i + 1, "title").0).filter(|s| !s.is_empty());
                }
                "creator" if o.author.is_none() => {
                    o.author =
                        Some(text_until(&toks, i + 1, "creator").0).filter(|s| !s.is_empty());
                    if o.author.is_some() {
                        author_id = t.attr("id");
                        o.author_file_as = attrs
                            .iter()
                            .find(|(k, v)| local(k) == "file-as" && !v.trim().is_empty())
                            .map(|(_, v)| v.clone());
                    }
                }
                "meta" if !empty && t.attr("property") == Some("file-as") => {
                    if let Some(id) = t.attr("refines").and_then(|r| r.strip_prefix('#')) {
                        file_as.push((id, text_until(&toks, i + 1, "meta").0));
                    }
                }
                "item" => {
                    let path = t.attr("href").and_then(|h| resolve(&opf_path, h));
                    if let (Some(id), Some(path)) = (t.attr("id"), path) {
                        items.push((
                            id.into(),
                            path,
                            t.attr("media-type").unwrap_or("").into(),
                            t.attr("properties").unwrap_or("").into(),
                        ));
                    }
                }
                "spine" => toc_id = t.attr("toc").map(str::to_string),
                "itemref" if t.attr("linear") != Some("no") => {
                    spine_ids.extend(t.attr("idref").map(str::to_string));
                }
                _ => {}
            }
        }
        if o.author_file_as.is_none() {
            o.author_file_as = file_as
                .into_iter()
                .find(|(id, v)| Some(*id) == author_id && !v.is_empty())
                .map(|(_, v)| v);
        }
        for id in &spine_ids {
            if let Some(it) = items.iter().find(|it| &it.0 == id) {
                o.spine.push(it.1.clone());
            }
        }
        for (id, path, ty, props) in &items {
            if ty == "text/css" {
                o.css.push(path.clone());
            }
            if props.split_whitespace().any(|p| p == "nav") {
                o.nav = Some(path.clone());
            }
            if Some(id) == toc_id.as_ref() || ty == "application/x-dtbncx+xml" {
                o.ncx.get_or_insert(path.clone());
            }
        }
        Ok((opf_path, o))
    }

    /// The `nav` TOC if it yields entries, else the NCX's.
    pub fn toc(&self, zip: &Zip) -> Vec<RawToc> {
        let nav = self
            .nav
            .as_ref()
            .and_then(|p| Some((p, zip.text(p).ok()?)))
            .map(|(p, s)| nav_toc(p, &s))
            .unwrap_or_default();
        if !nav.is_empty() {
            return nav;
        }
        self.ncx
            .as_ref()
            .and_then(|p| Some((p, zip.text(p).ok()?)))
            .map(|(p, s)| ncx_toc(p, &s))
            .unwrap_or_default()
    }
}

/// `<nav epub:type="toc">` nested `ol > li > a` entries.
pub fn nav_toc(base: &str, s: &str) -> Vec<RawToc> {
    let toks = tokens(s);
    let mut out = Vec::new();
    let Some(start) = toks.iter().position(|t| {
        matches!(t, Tok::Start { name, .. } if name == "nav") && epub_type(t, &["toc"])
    }) else {
        return out;
    };
    let (mut depth, mut nav_depth) = (0u8, 0u32);
    let mut i = start;
    while i < toks.len() {
        match &toks[i] {
            Tok::Start { name, empty, .. } if name == "nav" && !empty => nav_depth += 1,
            Tok::End(n) if n == "nav" => {
                nav_depth -= 1;
                if nav_depth == 0 {
                    break;
                }
            }
            Tok::Start {
                name, empty: false, ..
            } if name == "ol" => depth += 1,
            Tok::End(n) if n == "ol" => depth = depth.saturating_sub(1),
            t @ Tok::Start {
                name, empty: false, ..
            } if name == "a" => {
                let (title, j) = text_until(&toks, i + 1, "a");
                if let Some(href) = t.attr("href").and_then(|h| resolve(base, h)) {
                    if !title.is_empty() {
                        out.push(RawToc {
                            title,
                            level: depth.saturating_sub(1),
                            href,
                        });
                    }
                }
                i = j;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// NCX `navMap > navPoint` (nested) entries.
pub fn ncx_toc(base: &str, s: &str) -> Vec<RawToc> {
    let toks = tokens(s);
    let mut out = Vec::new();
    let mut depth = 0u8;
    let mut label: Option<String> = None;
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Start {
                name, empty: false, ..
            } if local(name) == "navpoint" => {
                depth += 1;
                label = None;
            }
            Tok::End(n) if local(n) == "navpoint" => depth = depth.saturating_sub(1),
            Tok::Start {
                name, empty: false, ..
            } if local(name) == "text" => {
                let (t, j) = text_until(&toks, i + 1, "text");
                label.get_or_insert(t);
                i = j;
            }
            t @ Tok::Start { name, .. } if local(name) == "content" => {
                if let (Some(title), Some(href)) = (
                    label.take().filter(|l| !l.is_empty()),
                    t.attr("src").and_then(|h| resolve(base, h)),
                ) {
                    out.push(RawToc {
                        title,
                        level: depth.saturating_sub(1),
                        href,
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_hrefs() {
        assert_eq!(
            resolve("OEBPS/text/a.xhtml", "../img/x%20y.jpg").as_deref(),
            Some("OEBPS/img/x y.jpg")
        );
        assert_eq!(
            resolve("OEBPS/a.xhtml", "#fn1").as_deref(),
            Some("OEBPS/a.xhtml#fn1")
        );
        assert_eq!(
            resolve("a.xhtml", "b.xhtml#c").as_deref(),
            Some("b.xhtml#c")
        );
        assert_eq!(resolve("a.xhtml", "../../x"), None);
        assert_eq!(resolve("a.xhtml", "http://x/y"), None);
    }
}
