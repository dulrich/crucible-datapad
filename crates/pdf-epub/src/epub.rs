//! [`Book`] -> EPUB 3 in a deterministic ZIP, shaped as the exporter's parser
//! (`crates/feed/src/books/`) reads it. The writer never repairs: a book it cannot write
//! faithfully is [`EpubError::Invalid`], naming chapter and block (numbered from 1).

use crate::{Block, Book, Chapter, EpubError, Image, ImageFormat, Span};
use std::fmt::Write as _;

/// The exporter's largest accepted member (`zip::MAX_MEMBER`).
pub(crate) const MAX_MEMBER: usize = 16 * 1024 * 1024;
const MODIFIED: &str = "2000-01-01T00:00:00Z";
/// 1980-01-01, the DOS epoch.
const DOS_DATE: u16 = 0x0021;

fn invalid(msg: impl Into<String>) -> EpubError {
    EpubError::Invalid(msg.into())
}

/// A character XML 1.0 allows.
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

/// Text the reader will show: not white space and not one of the marks the exporter drops.
fn visible(s: &str) -> bool {
    s.chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '\u{ad}' | '\u{200b}' | '\u{feff}'))
}

fn check_chars(s: &str, at: &str) -> Result<(), EpubError> {
    match s.chars().find(|c| !xml_char(*c)) {
        Some(c) => Err(invalid(format!(
            "{at}: U+{:04X} is not allowed in XML",
            u32::from(c)
        ))),
        None => Ok(()),
    }
}

fn spans(b: &Block) -> &[Span] {
    match b {
        Block::Heading { text, .. } | Block::ListItem { text, .. } => text,
        Block::Paragraph(t) | Block::Quote(t) => t,
        Block::Image { .. } => &[],
    }
}

/// Rules shared by chapter blocks and note blocks.
fn check_block(
    b: &Block,
    at: &str,
    images: usize,
    notes: usize,
    list_depth: &mut Option<u8>,
) -> Result<(), EpubError> {
    if let Block::Image { image, alt } = b {
        *list_depth = None;
        if *image >= images {
            return Err(invalid(format!("{at}: image {image} is out of range")));
        }
        return check_chars(alt, at);
    }
    for s in spans(b) {
        check_chars(&s.text, at)?;
        if let Some(n) = s.note {
            if n >= notes {
                return Err(invalid(format!("{at}: note {n} is out of range")));
            }
        }
    }
    if !spans(b).iter().any(|s| visible(&s.text)) {
        return Err(invalid(format!("{at}: text block without visible text")));
    }
    match b {
        Block::Heading { level, .. } if !(2..=6).contains(level) => {
            return Err(invalid(format!("{at}: heading level {level}")));
        }
        Block::ListItem { depth, .. } => {
            let max = list_depth.map_or(0, |d| d.saturating_add(1));
            if *depth > max {
                return Err(invalid(format!(
                    "{at}: list depth {depth} is more than one level deeper"
                )));
            }
            *list_depth = Some(*depth);
        }
        _ => *list_depth = None,
    }
    Ok(())
}

/// Every note must be reachable from the chapter's own blocks, directly or through a note
/// that is: any other note would never show in the reader.
fn check_referred(ch: &Chapter, at: &str) -> Result<(), EpubError> {
    let mut seen = vec![false; ch.notes.len()];
    let mut todo: Vec<&Block> = ch.blocks.iter().collect();
    while let Some(b) = todo.pop() {
        for s in spans(b) {
            if let Some(n) = s.note.filter(|_| visible(&s.text)) {
                if let (Some(flag), Some(note)) = (seen.get_mut(n), ch.notes.get(n)) {
                    if !*flag {
                        *flag = true;
                        todo.extend(&note.blocks);
                    }
                }
            }
        }
    }
    match seen.iter().position(|s| !s) {
        Some(n) => Err(invalid(format!(
            "{at}, note {}: no span refers to it",
            n + 1
        ))),
        None => Ok(()),
    }
}

fn validate(book: &Book) -> Result<(), EpubError> {
    for (name, value) in [
        ("title", &book.title),
        ("language", &book.language),
        ("identifier", &book.identifier),
    ] {
        check_chars(value, name)?;
        if !visible(value) {
            return Err(invalid(format!("blank {name}")));
        }
    }
    if let Some(a) = &book.author {
        check_chars(a, "author")?;
    }
    let images = book.images.len();
    if let Some(c) = book.cover.filter(|&c| c >= images) {
        return Err(invalid(format!("cover: image {c} is out of range")));
    }
    if book.chapters.is_empty() {
        return Err(invalid("no chapters"));
    }
    for (i, ch) in book.chapters.iter().enumerate() {
        let at = format!("chapter {}", i + 1);
        match &ch.title {
            Some(t) => {
                check_chars(t, &at)?;
                if !visible(t) {
                    return Err(invalid(format!("{at}: title without visible text")));
                }
            }
            None if ch.blocks.is_empty() => {
                return Err(invalid(format!("{at}: untitled and without blocks")));
            }
            None => {}
        }
        let mut depth = None;
        for (j, b) in ch.blocks.iter().enumerate() {
            let at = format!("{at}, block {}", j + 1);
            check_block(b, &at, images, ch.notes.len(), &mut depth)?;
        }
        for (n, note) in ch.notes.iter().enumerate() {
            let at = format!("{at}, note {}", n + 1);
            let mut depth = None;
            let mut text = false;
            for (j, b) in note.blocks.iter().enumerate() {
                let at = format!("{at}, block {}", j + 1);
                // The exporter drops images inside a note.
                if matches!(b, Block::Image { .. }) {
                    return Err(invalid(format!("{at}: an image in a note would be lost")));
                }
                check_block(b, &at, images, ch.notes.len(), &mut depth)?;
                text = true;
            }
            if !text {
                return Err(invalid(format!("{at}: note without visible text")));
            }
        }
        check_referred(ch, &at)?;
    }
    Ok(())
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// Inline markup of a block; consecutive spans of one note share one `noteref` link.
fn inline(text: &[Span], out: &mut String) {
    let mut i = 0;
    while i < text.len() {
        let note = text[i].note;
        let mut j = i + 1;
        while j < text.len() && note.is_some() && text[j].note == note {
            j += 1;
        }
        if let Some(n) = note {
            let _ = write!(out, "<a epub:type=\"noteref\" href=\"#n{n}\">");
        }
        for s in &text[i..j] {
            let tags = [(s.bold, "b"), (s.italic, "i"), (s.superscript, "sup")];
            for (on, t) in tags {
                if on {
                    let _ = write!(out, "<{t}>");
                }
            }
            out.push_str(&escape(&s.text).replace('\n', "<br/>"));
            for (on, t) in tags.into_iter().rev() {
                if on {
                    let _ = write!(out, "</{t}>");
                }
            }
        }
        if note.is_some() {
            out.push_str("</a>");
        }
        i = j;
    }
}

fn image_name(i: usize, img: &Image) -> String {
    match img.format {
        ImageFormat::Png => format!("images/i{i}.png"),
        ImageFormat::Jpeg => format!("images/i{i}.jpg"),
    }
}

fn img_tag(book: &Book, i: usize, alt: &str, out: &mut String) {
    // `validate` checked the index.
    if let Some(img) = book.images.get(i) {
        let _ = writeln!(
            out,
            "<div><img src=\"{}\" alt=\"{}\"/></div>",
            image_name(i, img),
            escape(alt)
        );
    }
}

/// Writes `blocks`, nesting consecutive list items as `ul`/`li`. `ids` gives headings the id
/// `h<block index>`.
fn blocks_html(book: &Book, blocks: &[Block], ids: bool, out: &mut String) {
    // Depth of the innermost open list item.
    let mut open: Option<u8> = None;
    for (j, b) in blocks.iter().enumerate() {
        if let Block::ListItem { depth, text } = b {
            match open {
                None => out.push_str("<ul>\n<li>"),
                Some(d) if *depth > d => out.push_str("\n<ul>\n<li>"),
                Some(d) => {
                    for _ in *depth..d {
                        out.push_str("</li>\n</ul>\n");
                    }
                    out.push_str("</li>\n<li>");
                }
            }
            inline(text, out);
            open = Some(*depth);
            continue;
        }
        close_lists(&mut open, out);
        match b {
            Block::Heading { level, text, .. } => {
                if ids {
                    let _ = write!(out, "<h{level} id=\"h{j}\">");
                } else {
                    let _ = write!(out, "<h{level}>");
                }
                inline(text, out);
                let _ = writeln!(out, "</h{level}>");
            }
            Block::Paragraph(text) => {
                out.push_str("<p>");
                inline(text, out);
                out.push_str("</p>\n");
            }
            Block::Quote(text) => {
                out.push_str("<blockquote><p>");
                inline(text, out);
                out.push_str("</p></blockquote>\n");
            }
            Block::Image { image, alt } => img_tag(book, *image, alt, out),
            Block::ListItem { .. } => {}
        }
    }
    close_lists(&mut open, out);
}

fn close_lists(open: &mut Option<u8>, out: &mut String) {
    if let Some(d) = open.take() {
        for _ in 0..=d {
            out.push_str("</li>\n</ul>\n");
        }
    }
}

fn xhtml(lang: &str, title: &str, body: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{l}\" lang=\"{l}\">\n<head><title>{t}</title></head>\n<body>\n{body}</body>\n</html>\n",
        l = escape(lang),
        t = escape(title),
    )
    .into_bytes()
}

fn chapter_name(i: usize) -> String {
    format!("ch{:03}.xhtml", i + 1)
}

fn chapter_doc(book: &Book, ch: &Chapter) -> Vec<u8> {
    let mut body = String::new();
    if let Some(t) = &ch.title {
        let _ = writeln!(body, "<h1>{}</h1>", escape(t));
    }
    blocks_html(book, &ch.blocks, true, &mut body);
    for (n, note) in ch.notes.iter().enumerate() {
        let _ = writeln!(body, "<aside epub:type=\"footnote\" id=\"n{n}\">");
        blocks_html(book, &note.blocks, false, &mut body);
        body.push_str("</aside>\n");
    }
    xhtml(
        &book.language,
        ch.title.as_deref().unwrap_or(&book.title),
        &body,
    )
}

/// A contents entry.
struct Entry {
    level: u8,
    title: String,
    href: String,
}

/// A heading's contents title: its text without note reference marks.
fn heading_title(text: &[Span]) -> String {
    let join = |skip_notes: bool| -> String {
        text.iter()
            .filter(|s| !(skip_notes && s.note.is_some()))
            .map(|s| s.text.replace('\n', " "))
            .collect()
    };
    let t = join(true);
    if visible(&t) {
        t
    } else {
        join(false)
    }
}

fn contents(book: &Book) -> Result<Vec<Entry>, EpubError> {
    let mut out: Vec<Entry> = Vec::new();
    let mut push = |e: Entry, at: &str| -> Result<(), EpubError> {
        let max = out.last().map_or(0, |p| p.level.saturating_add(1));
        if e.level > max {
            return Err(invalid(format!(
                "{at}: contents entry at depth {} is more than one level deeper",
                e.level
            )));
        }
        out.push(e);
        Ok(())
    };
    for (i, ch) in book.chapters.iter().enumerate() {
        let at = format!("chapter {}", i + 1);
        let file = chapter_name(i);
        if let Some(t) = &ch.title {
            push(
                Entry {
                    level: ch.depth,
                    title: t.clone(),
                    href: file.clone(),
                },
                &at,
            )?;
        }
        for (j, b) in ch.blocks.iter().enumerate() {
            let Block::Heading {
                text,
                in_contents: true,
                ..
            } = b
            else {
                continue;
            };
            let at = format!("{at}, block {}", j + 1);
            let level = ch
                .depth
                .checked_add(u8::from(ch.title.is_some()))
                .ok_or_else(|| invalid(format!("{at}: contents too deep")))?;
            push(
                Entry {
                    level,
                    title: heading_title(text),
                    href: format!("{file}#h{j}"),
                },
                &at,
            )?;
        }
    }
    if out.is_empty() {
        out.push(Entry {
            level: 0,
            title: book.title.clone(),
            href: if book.cover.is_some() {
                "cover.xhtml".into()
            } else {
                chapter_name(0)
            },
        });
    }
    Ok(out)
}

fn nav_doc(book: &Book, entries: &[Entry]) -> Vec<u8> {
    let mut body = String::from("<nav epub:type=\"toc\" id=\"toc\">\n<ol>\n<li>");
    let mut level = 0u8;
    for (k, e) in entries.iter().enumerate() {
        if k > 0 {
            if e.level > level {
                body.push_str("\n<ol>\n<li>");
            } else {
                for _ in e.level..level {
                    body.push_str("</li>\n</ol>\n");
                }
                body.push_str("</li>\n<li>");
            }
        }
        level = e.level;
        let _ = write!(
            body,
            "<a href=\"{}\">{}</a>",
            escape(&e.href),
            escape(&e.title)
        );
    }
    for _ in 0..level {
        body.push_str("</li>\n</ol>\n");
    }
    body.push_str("</li>\n</ol>\n</nav>\n");
    xhtml(&book.language, &book.title, &body)
}

fn opf(book: &Book) -> Vec<u8> {
    let mut meta = format!(
        "<dc:identifier id=\"uid\">{}</dc:identifier>\n<dc:title>{}</dc:title>\n<dc:language>{}</dc:language>\n",
        escape(&book.identifier),
        escape(&book.title),
        escape(&book.language)
    );
    if let Some(a) = &book.author {
        let _ = writeln!(meta, "<dc:creator>{}</dc:creator>", escape(a));
    }
    let _ = writeln!(
        meta,
        "<meta property=\"dcterms:modified\">{MODIFIED}</meta>"
    );
    if let Some(c) = book.cover {
        let _ = writeln!(meta, "<meta name=\"cover\" content=\"i{c}\"/>");
    }
    let xhtml_item = |id: &str, href: &str, extra: &str| {
        format!("<item id=\"{id}\" href=\"{href}\" media-type=\"application/xhtml+xml\"{extra}/>\n")
    };
    let mut manifest = xhtml_item("nav", "nav.xhtml", " properties=\"nav\"");
    let mut spine = String::new();
    if book.cover.is_some() {
        manifest.push_str(&xhtml_item("cover", "cover.xhtml", ""));
        spine.push_str("<itemref idref=\"cover\"/>\n");
    }
    for i in 0..book.chapters.len() {
        let id = format!("c{}", i + 1);
        manifest.push_str(&xhtml_item(&id, &chapter_name(i), ""));
        let _ = writeln!(spine, "<itemref idref=\"{id}\"/>");
    }
    for (i, img) in book.images.iter().enumerate() {
        let media = match img.format {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
        };
        let cover = if book.cover == Some(i) {
            " properties=\"cover-image\""
        } else {
            ""
        };
        let _ = writeln!(
            manifest,
            "<item id=\"i{i}\" href=\"{}\" media-type=\"{media}\"{cover}/>",
            image_name(i, img)
        );
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\">\n<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n{meta}</metadata>\n<manifest>\n{manifest}</manifest>\n<spine>\n{spine}</spine>\n</package>\n"
    )
    .into_bytes()
}

const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}

/// A ZIP with fixed timestamps; members in the order they are added.
#[derive(Default)]
struct ZipWriter {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl ZipWriter {
    fn add(&mut self, name: &str, data: &[u8], deflate: bool) -> Result<(), EpubError> {
        let too_big = || invalid(format!("member {name} is over 16 MiB"));
        if data.len() > MAX_MEMBER {
            return Err(too_big());
        }
        let packed = deflate.then(|| miniz_oxide::deflate::compress_to_vec(data, 6));
        let body = packed.as_deref().unwrap_or(data);
        if body.len() > MAX_MEMBER {
            return Err(too_big());
        }
        let huge = || invalid("the book is too large for a ZIP without zip64");
        let offset = u32::try_from(self.out.len()).map_err(|_| huge())?;
        self.count = self.count.checked_add(1).ok_or_else(huge)?;
        // version needed, flags, method, time, date, CRC, sizes, name and extra length
        let mut common = Vec::new();
        for v in [20u16, 0, if deflate { 8 } else { 0 }, 0, DOS_DATE] {
            common.extend(v.to_le_bytes());
        }
        for v in [crc32(data), body.len() as u32, data.len() as u32] {
            common.extend(v.to_le_bytes());
        }
        common.extend((name.len() as u16).to_le_bytes());
        common.extend(0u16.to_le_bytes());

        self.out.extend(0x0403_4b50u32.to_le_bytes());
        self.out.extend(&common);
        self.out.extend(name.as_bytes());
        self.out.extend(body);

        self.central.extend(0x0201_4b50u32.to_le_bytes());
        self.central.extend(20u16.to_le_bytes());
        self.central.extend(&common);
        // comment length, disk, internal and external attributes
        self.central.extend([0u8; 10]);
        self.central.extend(offset.to_le_bytes());
        self.central.extend(name.as_bytes());
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>, EpubError> {
        let huge = || invalid("the book is too large for a ZIP without zip64");
        let offset = u32::try_from(self.out.len()).map_err(|_| huge())?;
        let size = u32::try_from(self.central.len()).map_err(|_| huge())?;
        self.out.extend(&self.central);
        self.out.extend(0x0605_4b50u32.to_le_bytes());
        self.out.extend([0u8; 4]);
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(self.count.to_le_bytes());
        self.out.extend(size.to_le_bytes());
        self.out.extend(offset.to_le_bytes());
        self.out.extend(0u16.to_le_bytes());
        Ok(self.out)
    }
}

/// The EPUB bytes of `book`. The same book gives the same bytes.
pub fn write(book: &Book) -> Result<Vec<u8>, EpubError> {
    validate(book)?;
    let entries = contents(book)?;
    let mut zip = ZipWriter::default();
    zip.add("mimetype", b"application/epub+zip", false)?;
    let container = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>\n";
    zip.add("META-INF/container.xml", container, true)?;
    zip.add("OEBPS/content.opf", &opf(book), true)?;
    zip.add("OEBPS/nav.xhtml", &nav_doc(book, &entries), true)?;
    if let Some(c) = book.cover {
        let mut body = String::new();
        img_tag(book, c, &book.title, &mut body);
        zip.add(
            "OEBPS/cover.xhtml",
            &xhtml(&book.language, &book.title, &body),
            true,
        )?;
    }
    for (i, ch) in book.chapters.iter().enumerate() {
        let name = format!("OEBPS/{}", chapter_name(i));
        zip.add(&name, &chapter_doc(book, ch), true)?;
    }
    for (i, img) in book.images.iter().enumerate() {
        let name = format!("OEBPS/{}", image_name(i, img));
        zip.add(&name, &img.bytes, false)?;
    }
    zip.finish()
}
