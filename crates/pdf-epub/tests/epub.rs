//! The writer, read back with the exporter's parser.

use datapad_feed::books::{parse_book, Parsed};
use feeds::models::{Anchor, BlockKind};
use pdf_epub::epub::write;
use pdf_epub::{Block, Book, Chapter, EpubError, Image, ImageFormat, Note, Span};

fn span(text: &str) -> Span {
    Span {
        text: text.into(),
        ..Span::default()
    }
}

fn bold(text: &str) -> Span {
    Span {
        bold: true,
        ..span(text)
    }
}

fn italic(text: &str) -> Span {
    Span {
        italic: true,
        ..span(text)
    }
}

fn mark(text: &str, note: usize) -> Span {
    Span {
        superscript: true,
        note: Some(note),
        ..span(text)
    }
}

fn para(text: &str) -> Block {
    Block::Paragraph(vec![span(text)])
}

fn item(depth: u8, text: &str) -> Block {
    Block::ListItem {
        depth,
        text: vec![span(text)],
    }
}

fn heading(level: u8, in_contents: bool, text: Vec<Span>) -> Block {
    Block::Heading {
        level,
        text,
        in_contents,
    }
}

fn picture(format: ImageFormat) -> Image {
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(60, 60, |x, _| {
        image::Rgb([(x * 4) as u8, 90, 200])
    }));
    let mut bytes = std::io::Cursor::new(Vec::new());
    let kind = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
    };
    img.write_to(&mut bytes, kind).unwrap();
    Image {
        format,
        width: 60,
        height: 60,
        bytes: bytes.into_inner(),
    }
}

fn sample() -> Book {
    Book {
        title: "A <Test> & \"Book\"".into(),
        author: Some("Some One".into()),
        language: "en".into(),
        identifier: "urn:test:1".into(),
        cover: Some(0),
        images: vec![picture(ImageFormat::Png), picture(ImageFormat::Jpeg)],
        chapters: vec![
            Chapter {
                title: Some("One & only".into()),
                depth: 0,
                blocks: vec![
                    Block::Paragraph(vec![
                        span("a "),
                        bold("bold"),
                        span(" and "),
                        italic("slant"),
                        mark("1", 0),
                        span("\nnext"),
                    ]),
                    heading(2, true, vec![span("Part"), mark("2", 1)]),
                    Block::Quote(vec![span("quoted")]),
                    item(0, "top"),
                    item(1, "deep"),
                    item(2, "deeper"),
                    item(0, "back"),
                    Block::Image {
                        image: 1,
                        alt: "a \"pic\"".into(),
                    },
                    heading(3, false, vec![span("Quiet")]),
                    para("end"),
                ],
                notes: vec![
                    Note {
                        blocks: vec![
                            Block::Paragraph(vec![span("the "), italic("first")]),
                            item(0, "in a note"),
                        ],
                    },
                    Note {
                        blocks: vec![para("second note")],
                    },
                ],
            },
            Chapter {
                title: None,
                depth: 0,
                blocks: vec![
                    para("before"),
                    heading(2, true, vec![span("Loose")]),
                    para("after"),
                ],
                notes: Vec::new(),
            },
            Chapter {
                title: Some("Child".into()),
                depth: 1,
                blocks: vec![heading(2, true, vec![span("Grandchild")]), para("x")],
                notes: Vec::new(),
            },
        ],
    }
}

fn parse(bytes: &[u8], name: &str) -> Parsed {
    let path = std::env::temp_dir().join(format!("pdf-epub-{}-{name}.epub", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let parsed = parse_book(&path, "0a", "0b").unwrap();
    std::fs::remove_file(&path).unwrap();
    parsed
}

/// Name and content of every member, read from the local headers.
fn members(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let u16_at = |i: usize| usize::from(u16::from_le_bytes([zip[i], zip[i + 1]]));
    let u32_at = |i: usize| u16_at(i) | (u16_at(i + 2) << 16);
    let mut out = Vec::new();
    let mut at = 0;
    while zip[at..].starts_with(b"PK\x03\x04") {
        let (method, size, n) = (u16_at(at + 8), u32_at(at + 18), u16_at(at + 26));
        let name = String::from_utf8(zip[at + 30..at + 30 + n].to_vec()).unwrap();
        let data = &zip[at + 30 + n..at + 30 + n + size];
        let data = match method {
            0 => data.to_vec(),
            _ => miniz_oxide::inflate::decompress_to_vec(data).unwrap(),
        };
        out.push((name, data));
        at += 30 + n + size;
    }
    out
}

/// Every start tag closes in order and every `&` starts an entity.
fn assert_well_formed(name: &str, xml: &str) {
    let mut open = Vec::new();
    for part in xml.split('<').skip(1) {
        let (tag, after) = part.split_once('>').expect(name);
        for (i, _) in after.match_indices('&') {
            let rest = &after[i..];
            assert!(
                ["&amp;", "&lt;", "&gt;", "&quot;"]
                    .iter()
                    .any(|e| rest.starts_with(e)),
                "{name}: {rest}"
            );
        }
        if tag.starts_with(['?', '!']) || tag.ends_with('/') {
            continue;
        }
        let word = tag.trim_start_matches('/').split_whitespace().next();
        let word = word.expect(name).to_string();
        if tag.starts_with('/') {
            assert_eq!(open.pop(), Some(word), "{name}");
        } else {
            open.push(word);
        }
    }
    assert!(open.is_empty(), "{name}: {open:?}");
}

#[test]
fn members_are_ordered_well_formed_and_deterministic() {
    let bytes = write(&sample()).unwrap();
    assert_eq!(bytes, write(&sample()).unwrap());
    let all = members(&bytes);
    let names: Vec<&str> = all.iter().map(|m| m.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "mimetype",
            "META-INF/container.xml",
            "OEBPS/content.opf",
            "OEBPS/nav.xhtml",
            "OEBPS/cover.xhtml",
            "OEBPS/ch001.xhtml",
            "OEBPS/ch002.xhtml",
            "OEBPS/ch003.xhtml",
            "OEBPS/images/i0.png",
            "OEBPS/images/i1.jpg",
        ]
    );
    // Stored, first: the type string lies at a fixed offset.
    assert_eq!(&bytes[30..58], b"mimetypeapplication/epub+zip");
    for (name, data) in &all[1..8] {
        assert_well_formed(name, std::str::from_utf8(data).unwrap());
    }
    let chapter = std::str::from_utf8(&all[5].1).unwrap();
    assert!(chapter.contains("<a epub:type=\"noteref\" href=\"#n0\"><sup>1</sup></a>"));
    assert!(chapter.contains("<aside epub:type=\"footnote\" id=\"n1\">"));
}

#[test]
fn the_exporter_reads_blocks_notes_pictures_and_contents() {
    let parsed = parse(&write(&sample()).unwrap(), "read");
    assert_eq!(parsed.stats.errors, Vec::<String>::new());
    assert_eq!(parsed.stats.unresolved_notes, 0);
    assert_eq!(parsed.stats.unresolved_toc, 0);
    assert_eq!(parsed.stats.images_dropped, 0);
    assert_eq!(parsed.stats.note_refs, 2);
    assert_eq!(parsed.book.title, "A <Test> & \"Book\"");
    assert_eq!(parsed.book.author.as_deref(), Some("Some One"));

    // The cover is section 0.
    assert_eq!(parsed.sections.len(), 4);
    assert_eq!(parsed.sections[0].blocks[0].kind, BlockKind::Image);
    let b = &parsed.sections[1].blocks;
    let kinds: Vec<_> = b.iter().map(|b| (b.kind, b.level)).collect();
    assert_eq!(
        kinds,
        [
            (BlockKind::Heading, Some(1)),
            (BlockKind::Paragraph, None),
            (BlockKind::Heading, Some(2)),
            (BlockKind::Quote, None),
            (BlockKind::ListItem, None),
            (BlockKind::ListItem, Some(1)),
            (BlockKind::ListItem, Some(2)),
            (BlockKind::ListItem, None),
            (BlockKind::Image, None),
            (BlockKind::Heading, Some(3)),
            (BlockKind::Paragraph, None),
        ]
    );
    assert_eq!(b[0].text, "One & only");
    assert_eq!(b[1].text, "a bold and slant1\nnext");
    assert_eq!(b[1].bold, [(2, 6)]);
    assert_eq!(b[1].italic, [(11, 16)]);
    let note_text = |id: &str| -> Vec<&str> {
        let note = parsed.book.notes.iter().find(|n| n.id == id).unwrap();
        note.blocks.iter().map(|b| b.text.as_str()).collect()
    };
    assert_eq!((b[1].notes[0].0, b[1].notes[0].1), (16, 17));
    assert_eq!(note_text(&b[1].notes[0].2), ["the first", "in a note"]);
    assert_eq!(note_text(&b[2].notes[0].2), ["second note"]);
    assert_eq!(b[8].alt.as_deref(), Some("a \"pic\""));

    let toc: Vec<_> = parsed
        .book
        .toc
        .iter()
        .map(|t| (t.title.as_str(), t.level, t.anchor))
        .collect();
    let at = |section, block| Anchor {
        section,
        block,
        char: 0,
    };
    assert_eq!(
        toc,
        [
            ("One & only", 0, at(1, 0)),
            ("Part", 1, at(1, 2)),
            ("Loose", 0, at(2, 1)),
            ("Child", 1, at(3, 0)),
            ("Grandchild", 2, at(3, 1)),
        ]
    );
    // The anchors point at the headings themselves.
    for (title, _, a) in &toc {
        let block = &parsed.sections[a.section as usize].blocks[a.block as usize];
        assert_eq!(block.kind, BlockKind::Heading, "{title}");
        assert!(block.text.starts_with(title), "{title}: {}", block.text);
    }
}

#[test]
fn a_book_without_contents_gets_the_book_title() {
    let book = Book {
        title: "Plain".into(),
        language: "en".into(),
        identifier: "id".into(),
        chapters: vec![Chapter {
            blocks: vec![para("text")],
            ..Chapter::default()
        }],
        ..Book::default()
    };
    let parsed = parse(&write(&book).unwrap(), "plain");
    let toc = &parsed.book.toc;
    assert_eq!((toc.len(), toc[0].title.as_str()), (1, "Plain"));
    assert_eq!(parsed.stats.unresolved_toc, 0);
}

type Breaker = fn(&mut Book);

#[test]
fn each_rule_refuses_the_book() {
    let cases: [(&str, Breaker, &str); 20] = [
        (
            "image",
            |b| {
                b.chapters[1].blocks.push(Block::Image {
                    image: 9,
                    alt: String::new(),
                })
            },
            "image 9",
        ),
        ("cover", |b| b.cover = Some(2), "cover"),
        (
            "note index",
            |b| {
                b.chapters[1]
                    .blocks
                    .push(Block::Paragraph(vec![mark("3", 0)]))
            },
            "note 0 is out of range",
        ),
        (
            "unreferred",
            |b| {
                b.chapters[1].notes.push(Note {
                    blocks: vec![para("lost")],
                })
            },
            "chapter 2, note 1: no span",
        ),
        (
            "empty note",
            |b| b.chapters[0].notes[1].blocks.clear(),
            "note without visible text",
        ),
        (
            "picture in a note",
            |b| {
                b.chapters[0].notes[1].blocks.push(Block::Image {
                    image: 0,
                    alt: String::new(),
                })
            },
            "image in a note",
        ),
        (
            "blank block",
            |b| b.chapters[1].blocks.push(para(" \u{ad} ")),
            "chapter 2, block 4: text block without",
        ),
        (
            "blank chapter title",
            |b| b.chapters[0].title = Some(" ".into()),
            "title without",
        ),
        (
            "untitled and empty",
            |b| b.chapters[1].blocks.clear(),
            "untitled",
        ),
        (
            "heading 1",
            |b| {
                b.chapters[1]
                    .blocks
                    .push(heading(1, false, vec![span("h")]))
            },
            "heading level 1",
        ),
        (
            "heading 7",
            |b| {
                b.chapters[1]
                    .blocks
                    .push(heading(7, false, vec![span("h")]))
            },
            "heading level 7",
        ),
        (
            "contents jump",
            |b| b.chapters[2].depth = 2,
            "chapter 3: contents entry",
        ),
        (
            "contents start",
            |b| b.chapters[0].depth = 1,
            "chapter 1: contents",
        ),
        (
            "list jump",
            |b| b.chapters[1].blocks.extend([item(0, "a"), item(2, "b")]),
            "list depth 2",
        ),
        (
            "list start",
            |b| b.chapters[1].blocks.push(item(1, "a")),
            "list depth 1",
        ),
        (
            "control character",
            |b| b.chapters[1].blocks.push(para("a\u{1}")),
            "U+0001",
        ),
        ("title", |b| b.title = " ".into(), "blank title"),
        ("language", |b| b.language.clear(), "blank language"),
        ("chapters", |b| b.chapters.clear(), "no chapters"),
        (
            "large member",
            |b| b.images[1].bytes = vec![0; 16 * 1024 * 1024 + 1],
            "over 16 MiB",
        ),
    ];
    for (name, change, expected) in cases {
        let mut book = sample();
        change(&mut book);
        match write(&book) {
            Err(EpubError::Invalid(m)) => assert!(m.contains(expected), "{name}: {m}"),
            Ok(_) => panic!("{name}: written"),
        }
    }
    let mut book = sample();
    book.identifier.clear();
    assert!(write(&book).is_err());
}
