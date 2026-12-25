//! Books: a synthetic EPUB built in-test (owned minimal zip writer, one deflated member),
//! parsed and served through `Server::handle`; plus the `#[ignore]` corpus gate.

use datapad_feed::books::{
    parse_book, split_block, Books, Catalog, Library, SECTION_CHARS, SECTION_IMAGES,
};
use datapad_feed::http::{Server, Slot};
use feeds::models::{
    book_id, book_lookup_path, Block, BlockKind, Book, BookIndex, BookIndexEntry, BookList,
    BookListQuery, BookSection, BookSort, BOOK_COLLECTIONS_PATH,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dpfeed-books-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| {
            (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
        })
    })
}

/// Minimal zip: local headers + central directory + EOCD.
fn zip(members: &[(&str, Vec<u8>, bool)]) -> Vec<u8> {
    let (mut out, mut cd) = (Vec::new(), Vec::new());
    for (name, data, deflate) in members {
        let body = if *deflate {
            miniz_oxide::deflate::compress_to_vec(data, 6)
        } else {
            data.clone()
        };
        let method: u16 = if *deflate { 8 } else { 0 };
        let off = out.len() as u32;
        let head = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central {
                h.extend(20u16.to_le_bytes());
            }
            h.extend(20u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(method.to_le_bytes());
            h.extend([0u8; 4]); // time, date
            h.extend(crc32(data).to_le_bytes());
            h.extend((body.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            if central {
                h.extend([0u8; 6]); // comment len, disk, int attr
                h.extend(0u32.to_le_bytes()); // ext attr
                h.extend(off.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(head(0x0403_4b50, false));
        out.extend(&body);
        cd.extend(head(0x0201_4b50, true));
    }
    let cd_off = out.len() as u32;
    out.extend(&cd);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((cd.len() as u32).to_le_bytes());
    out.extend(cd_off.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, _| image::Rgb([(x * 7 % 256) as u8, 90, 200]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn xhtml(body: &str) -> Vec<u8> {
    format!(
        "<?xml version='1.0' encoding='utf-8'?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\"><head><title>x</title><link href=\"s.css\" rel=\"stylesheet\"/></head><body>{body}</body></html>"
    )
    .into_bytes()
}

/// A long sentence-structured paragraph of `n` chars or more.
fn prose(n: usize) -> String {
    let mut s = String::new();
    while s.len() < n {
        s.push_str("The stoic writes a letter to his friend. ");
    }
    s.trim_end().to_string()
}

/// Spine: c1 (heading, noteref, 1-px rule, a real image, class italics), c2 (long chapter of
/// many paragraphs), c3 (one oversized bold paragraph), notes (footnote aside).
fn epub(nav: bool) -> Vec<u8> {
    epub_with(nav, "b")
}

/// [`epub`] with `mark` (one letter) in the first chapter.
fn epub_with(nav: bool, mark: &str) -> Vec<u8> {
    let container = br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.to_vec();
    let opf = format!(
        r#"<?xml version="1.0"?><package><metadata><dc:title>Synthetic &amp; Book</dc:title><dc:creator>A. Author</dc:creator></metadata><manifest>
<item id="c1" href="text/c1.xhtml" media-type="application/xhtml+xml"/>
<item id="c2" href="text/c2.xhtml" media-type="application/xhtml+xml"/>
<item id="c3" href="text/c3.xhtml" media-type="application/xhtml+xml"/>
<item id="n" href="text/notes.xhtml" media-type="application/xhtml+xml"/>
<item id="css" href="text/s.css" media-type="text/css"/>
<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
{}
</manifest><spine toc="ncx"><itemref idref="c1"/><itemref idref="c2"/><itemref idref="c3"/><itemref idref="n"/></spine></package>"#,
        if nav {
            r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#
        } else {
            ""
        }
    );
    let navdoc = xhtml(
        r##"<nav epub:type="toc"><ol><li><a href="text/c1.xhtml">Chapter One</a><ol><li><a href="text/c1.xhtml#sub">Sub</a></li></ol></li><li><a href="text/c2.xhtml">Chapter Two</a></li><li><a href="text/c3.xhtml#big">Big</a></li></ol></nav>"##,
    );
    let ncx = br#"<?xml version="1.0"?><ncx><navMap><navPoint id="a"><navLabel><text>One (ncx)</text></navLabel><content src="text/c1.xhtml"/><navPoint id="b"><navLabel><text>Sub (ncx)</text></navLabel><content src="text/c1.xhtml#sub"/></navPoint></navPoint><navPoint id="c"><navLabel><text>Two (ncx)</text></navLabel><content src="text/c2.xhtml"/></navPoint></navMap></ncx>"#.to_vec();
    let mut c1 = xhtml(
        r##"<h1>Chapter One</h1><p class="it">Slanted text<a epub:type="noteref" href="notes.xhtml#fn1">1</a>.</p><img src="../img/rule.png"/><p id="sub">After the rule.</p><img src="../img/pic.png" alt="a picture"/>"##,
    );
    c1.extend(format!("<!-- {mark} -->").bytes());
    let c2: String = (0..120)
        .map(|i| format!("<p>Paragraph {i}. {}</p>", prose(800)))
        .collect();
    let big = prose(SECTION_CHARS * 2 + 100);
    let c3 = format!("<p id=\"big\">Start <b>{big}</b> end.</p>");
    let notes =
        xhtml(r#"<aside epub:type="footnote" id="fn1"><p>The <i>footnote</i> body.</p></aside>"#);
    let mut m = vec![
        ("mimetype", b"application/epub+zip".to_vec(), false),
        ("META-INF/container.xml", container, false),
        ("OEBPS/content.opf", opf.into_bytes(), false),
        ("OEBPS/toc.ncx", ncx, false),
        (
            "OEBPS/text/s.css",
            b".it { font-style: italic }".to_vec(),
            false,
        ),
        ("OEBPS/text/c1.xhtml", c1, false),
        ("OEBPS/text/c2.xhtml", xhtml(&c2), true),
        ("OEBPS/text/c3.xhtml", xhtml(&c3), false),
        ("OEBPS/text/notes.xhtml", notes, false),
        ("OEBPS/img/rule.png", png(73, 1), false),
        ("OEBPS/img/pic.png", png(40, 20), false),
    ];
    if nav {
        m.push(("OEBPS/nav.xhtml", navdoc, false));
    }
    zip(&m)
}

fn write_epub(dir: &Path, stem: &str, nav: bool) -> PathBuf {
    let p = dir.join(format!("{stem}.epub"));
    std::fs::write(&p, epub(nav)).unwrap();
    p
}

#[test]
fn synthetic_epub_parses_into_bounded_sections() {
    let d = tmpdir("parse");
    let p = parse_book(&write_epub(&d, "Synth_B000", true), "id", "rev").unwrap();
    let b = &p.book;
    assert_eq!(b.title, "Synthetic & Book");
    assert_eq!(b.author.as_deref(), Some("A. Author"));
    assert!(p.stats.errors.is_empty(), "{:?}", p.stats.errors);
    // c1 one section; c2 (~98k chars) and c3 (~82k chars) split; notes doc has no flow
    assert!(p.sections.len() >= 7, "{}", p.sections.len());
    for (s, info) in p.sections.iter().zip(&b.sections) {
        let chars: usize = s.blocks.iter().map(|b| b.text.chars().count()).sum();
        assert_eq!(chars as u32, info.chars);
        assert!(chars <= SECTION_CHARS && (info.images as usize) <= SECTION_IMAGES);
    }
    assert_eq!(
        b.chars,
        b.sections.iter().map(|s| u64::from(s.chars)).sum::<u64>()
    );
    // the rule image is dropped, the picture served as route 0
    let s0 = &p.sections[0].blocks;
    let imgs: Vec<&Block> = s0.iter().filter(|b| b.kind == BlockKind::Image).collect();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0].src.as_deref(), Some("id/rev/img/0.pgm"));
    assert_eq!((imgs[0].w, imgs[0].h), (Some(40), Some(20)));
    assert_eq!((p.images.len(), p.stats.images_dropped), (1, 1));
    // class-CSS italics and the noteref span resolve
    assert_eq!(s0[1].text, "Slanted text1.");
    assert_eq!(s0[1].italic, vec![(0, 14)]);
    assert_eq!(s0[1].notes, vec![(12, 13, "n0".to_string())]);
    assert_eq!(b.notes.len(), 1);
    assert_eq!(b.notes[0].blocks[0].text, "The footnote body.");
    assert_eq!((p.stats.note_refs, p.stats.unresolved_notes), (1, 0));
    // TOC from nav, every entry anchored inside the book
    let titles: Vec<(&str, u8)> = b.toc.iter().map(|t| (t.title.as_str(), t.level)).collect();
    assert_eq!(
        titles,
        vec![
            ("Chapter One", 0),
            ("Sub", 1),
            ("Chapter Two", 0),
            ("Big", 0)
        ]
    );
    assert_eq!((b.toc[1].anchor.section, b.toc[1].anchor.block), (0, 2));
    assert_eq!(b.toc[2].anchor.section, 1);
    let big = b.toc[3].anchor;
    assert_eq!((big.block, big.char), (0, 0));
    // the oversized paragraph split at sentence boundaries, bold re-based into each piece
    let pieces: Vec<&Block> = p.sections[big.section as usize..]
        .iter()
        .flat_map(|s| &s.blocks)
        .collect();
    assert!(pieces.len() >= 3);
    assert!(pieces[0].text.starts_with("Start The stoic") && pieces[0].text.ends_with("friend."));
    assert_eq!(
        pieces[0].bold,
        vec![(6, pieces[0].text.chars().count() as u32)]
    );
    let last = pieces.last().unwrap();
    assert!(last.text.ends_with(" end."));
    assert_eq!(last.bold, vec![(0, last.text.chars().count() as u32 - 5)]);
}

#[test]
fn ncx_only_toc_is_the_fallback() {
    let d = tmpdir("ncx");
    let p = parse_book(&write_epub(&d, "Ncx", false), "id", "rev").unwrap();
    let t: Vec<(&str, u8, u32)> = p
        .book
        .toc
        .iter()
        .map(|t| (t.title.as_str(), t.level, t.anchor.section))
        .collect();
    assert_eq!(
        t,
        vec![
            ("One (ncx)", 0, 0),
            ("Sub (ncx)", 1, 0),
            ("Two (ncx)", 0, 1)
        ]
    );
}

#[test]
fn split_rebases_spans_and_note_refs() {
    let text = "Aa bb. Cc dd. Ee ff.";
    let b = Block {
        kind: BlockKind::Paragraph,
        text: text.into(),
        bold: vec![(3, 10)],
        italic: vec![(14, 20)],
        notes: vec![(4, 5, "n1".into()), (17, 19, "n2".into())],
        ..Default::default()
    };
    let p = split_block(&b, 8);
    let got: Vec<(&str, u32)> = p.iter().map(|(b, s)| (b.text.as_str(), *s)).collect();
    assert_eq!(got, vec![("Aa bb.", 0), ("Cc dd.", 7), ("Ee ff.", 14)]);
    assert_eq!(
        (p[0].0.bold.clone(), p[1].0.bold.clone()),
        (vec![(3, 6)], vec![(0, 3)])
    );
    assert_eq!(p[2].0.italic, vec![(0, 6)]);
    assert_eq!(p[0].0.notes, vec![(4, 5, "n1".to_string())]);
    assert_eq!(p[2].0.notes, vec![(3, 5, "n2".to_string())]);
    // no sentence or space in reach: hard cut
    let w = Block {
        text: "abcdefghij".into(),
        ..b.clone()
    };
    assert_eq!(split_block(&w, 4).len(), 3);
}

const TOKEN: &str = "tok";

fn server(dir: &Path) -> (Server, Arc<Library>) {
    let lib = Arc::new(Library::new(dir.to_path_buf()));
    lib.refresh();
    let slot: Slot = Arc::new(Mutex::new(None));
    (Server::new(TOKEN.into(), slot).with_books(lib.clone()), lib)
}

fn get(s: &mut Server, path: &str) -> (u16, Vec<u8>) {
    let r = s.handle("GET", path, Some("Bearer tok"));
    (r.status, r.body)
}

/// The lookup answer for `id`.
fn lookup(s: &mut Server, id: &str) -> BookIndex {
    let (st, body) = get(s, &format!("/{}", book_lookup_path(&[id])));
    assert_eq!(st, 200);
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn routes_serve_rev_pinned_books() {
    let d = tmpdir("routes");
    let path = write_epub(&d, "Synth_B000", true);
    let (mut s, lib) = server(&d);
    let idx = lookup(&mut s, &book_id("Synth_B000"));
    assert_eq!(idx.books.len(), 1);
    let e = &idx.books[0];
    assert_eq!(
        (e.id.as_str(), e.stem.as_str()),
        (book_id("Synth_B000").as_str(), "Synth_B000")
    );
    assert_eq!(e.title, "Synthetic & Book");
    let base = format!("/books/{}/{}", e.id, e.rev);
    let (st, body) = get(&mut s, &format!("{base}/book.json"));
    assert_eq!(st, 200);
    let book: Book = serde_json::from_slice(&body).unwrap();
    assert_eq!(book.rev, e.rev);
    let (st, body) = get(&mut s, &format!("{base}/1.json"));
    assert_eq!(st, 200);
    assert_eq!(
        serde_json::from_slice::<BookSection>(&body).unwrap().index,
        1
    );
    let (st, pgm) = get(&mut s, &format!("{base}/img/0.pgm"));
    assert_eq!(st, 200);
    assert!(pgm.starts_with(b"P5\n40 20\n255\n"));
    assert!(lib.retained() > 0);
    for bad in [
        format!("{base}/{}.json", book.sections.len()),
        format!("{base}/img/1.pgm"),
        format!("/books/{}/0123456789abcdef/book.json", e.id),
        format!("/books/000000000000/{}/book.json", e.rev),
        format!("{base}/../book.json"),
        format!("{base}/%2e%2e/book.json"),
        format!("/books/{}/%2e%2e/book.json", e.id),
        format!("{base}/book.json/x"),
        format!("{base}/01.json"),
        format!("{base}/img/0.png"),
        "/books/../reading/index.json".into(),
        "/books/index.json".into(),
        "/books/list.json/x".into(),
        "/books/".into(),
    ] {
        assert_eq!(get(&mut s, &bad).0, 404, "{bad}");
    }
    assert_eq!(
        s.handle("GET", &format!("{base}/book.json"), None).status,
        401
    );
    assert_eq!(
        s.handle("GET", "/books/list.json?sort=x", Some("Bearer no"))
            .status,
        401
    );
    assert_eq!(
        s.handle("POST", "/books/list.json", Some("Bearer tok"))
            .status,
        405
    );
    assert!(!lib.wait_wake(Duration::ZERO), "no miss above wakes a scan");
    // a changed member is a new rev; the old rev is 404 at once, before any rescan
    let bytes = epub_with(true, "c");
    assert_eq!(bytes.len(), std::fs::read(&path).unwrap().len());
    std::fs::write(&path, &bytes).unwrap();
    touch(&path, 60);
    assert_eq!(
        get(&mut s, &format!("{base}/book.json")).0,
        404,
        "parsed book retained"
    );
    assert_eq!(get(&mut s, &format!("{base}/img/0.pgm")).0, 404);
    assert!(lib.refresh());
    let idx = lookup(&mut s, &e.id);
    assert_ne!(idx.books[0].rev, e.rev);
    assert_eq!(get(&mut s, &format!("{base}/book.json")).0, 404);
    let fresh = format!("/books/{}/{}/book.json", e.id, idx.books[0].rev);
    assert_eq!(get(&mut s, &fresh).0, 200);
}

/// Moves the mtime `secs` ahead: a new stamp without waiting for the clock.
fn touch(p: &Path, secs: u64) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(secs))
        .unwrap();
}

fn catalog(lib: &Library) -> Arc<Catalog> {
    match lib.books() {
        Books::Ready(c) => c,
        other => panic!("{other:?}"),
    }
}

fn only(lib: &Library) -> BookIndexEntry {
    let c = catalog(lib);
    assert_eq!(c.books().len(), 1);
    c.books()[0].meta.clone()
}

#[test]
fn id_and_rev_survive_a_move_and_a_copy() {
    let d = tmpdir("move");
    let rel = "Ana/Uno (1)/uno.epub";
    std::fs::create_dir_all(d.join("Ana/Uno (1)")).unwrap();
    std::fs::write(d.join(rel), epub(true)).unwrap();
    let (_, lib) = server(&d);
    let before = only(&lib);
    std::fs::create_dir(d.join("biblioteca")).unwrap();
    std::fs::rename(d.join("Ana"), d.join("biblioteca/Ana")).unwrap();
    assert!(lib.refresh());
    assert_eq!(only(&lib), before);
    assert_eq!(before.collection, "biblioteca");
    // a copy with another mtime
    let p = d.join("biblioteca").join(rel);
    std::fs::write(&p, epub(true)).unwrap();
    touch(&p, 60);
    assert!(lib.refresh());
    assert_eq!(only(&lib), before);
}

#[test]
fn a_pinned_miss_wakes_the_scan_and_the_moved_book_is_served_again() {
    let d = tmpdir("wake");
    let path = write_epub(&d, "Synth_B000", true);
    let lib = Arc::new(Library::new(d.clone()));
    let slot: Slot = Arc::new(Mutex::new(None));
    let mut s = Server::new(TOKEN.into(), slot).with_books(lib.clone());
    let scanner = lib.clone();
    // the interval never elapses here: after the first scan only a wake can rescan
    std::thread::spawn(move || scanner.run(Duration::from_secs(3600)));
    let deadline = Instant::now() + Duration::from_secs(20);
    let wait = |what: &str| {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    };
    while matches!(lib.books(), Books::NotScanned) {
        wait("no first scan");
    }
    let e = only(&lib);
    let url = format!("/books/{}/{}/book.json", e.id, e.rev);
    assert_eq!(get(&mut s, &url).0, 200);
    std::fs::create_dir(d.join("kindle")).unwrap();
    std::fs::rename(&path, d.join("kindle/Synth_B000.epub")).unwrap();
    assert_eq!(get(&mut s, &url).0, 404);
    while get(&mut s, &url).0 != 200 {
        wait("no rescan after the miss");
    }
    assert_eq!(only(&lib).collection, "kindle");
}

/// Each books route, the pinned ones for a book that does not exist, and a bad query.
fn statuses(s: &mut Server) -> Vec<u16> {
    [
        "collections.json",
        "list.json",
        "lookup.json?ids=0123456789ab",
        "list.json?sort=x",
        "0123456789ab/0123/book.json",
        "0123456789ab/0123/0.json",
        "0123456789ab/0123/img/0.pgm",
        "index.json",
    ]
    .iter()
    .map(|p| get(s, &format!("/books/{p}")).0)
    .collect()
}

#[test]
fn every_books_route_follows_the_library_state() {
    let gone = vec![404; 8];
    let ready = vec![200, 200, 200, 400, 404, 404, 404, 404];
    let books = tmpdir("states").join("books");
    let slot: Slot = Arc::new(Mutex::new(None));
    let mut bare = Server::new(TOKEN.into(), slot.clone());
    assert_eq!(statuses(&mut bare), gone, "no library");
    let lib = Arc::new(Library::new(books.clone()));
    let mut s = Server::new(TOKEN.into(), slot).with_books(lib.clone());
    let first = vec![503, 503, 503, 503, 503, 503, 503, 404];
    assert_eq!(statuses(&mut s), first, "before the first scan");
    lib.refresh();
    assert_eq!(statuses(&mut s), gone, "missing dir");
    // the dir appears empty, then goes away again: the listing is the same, the answer is not
    std::fs::create_dir(&books).unwrap();
    lib.refresh();
    assert_eq!(statuses(&mut s), ready);
    assert_eq!(
        get(&mut s, "/books/list.json").1,
        br#"{"total":0,"offset":0,"books":[],"letters":[]}"#
    );
    std::fs::remove_dir(&books).unwrap();
    lib.refresh();
    assert_eq!(statuses(&mut s), gone, "dir gone");
    assert_eq!(
        get(&mut s, "/reading/index.json").0,
        503,
        "notes unaffected"
    );
    use std::os::unix::fs::PermissionsExt;
    let d = tmpdir("locked");
    write_epub(&d, "Locked", true);
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&d).is_ok() {
        eprintln!("running as root: mode-000 case skipped");
    } else {
        assert_eq!(statuses(&mut server(&d).0), gone, "unreadable dir");
    }
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// One page with one picture, and `meta` in the OPF metadata.
fn small_epub(meta: &str, picture: Vec<u8>) -> Vec<u8> {
    let opf = format!(
        r#"<package><metadata>{meta}</metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#
    );
    zip(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="o.opf"/></rootfiles></container>"#
                .to_vec(),
            false,
        ),
        ("o.opf", opf.into_bytes(), false),
        ("c.xhtml", xhtml(r#"<p>x</p><img src="p.png"/>"#), false),
        ("p.png", picture, false),
    ])
}

#[test]
fn authors_sort_by_file_as_and_large_images_are_served() {
    let d = tmpdir("file-as");
    for (stem, meta) in [
        // EPUB 2; a second creator's file-as is not the author's
        (
            "two",
            r#"<dc:creator opf:file-as="Zola, &#201;mile" opf:role="aut">Émile Zola</dc:creator><dc:creator opf:file-as="Aa">Bb</dc:creator>"#,
        ),
        // EPUB 3
        (
            "three",
            r##"<dc:creator id="a">Ana Pérez</dc:creator><dc:creator id="b">Bo</dc:creator><meta refines="#b" property="file-as">Aa</meta><meta refines="#a" property="role">aut</meta><meta refines="#a" property="file-as">Pérez, Ana</meta>"##,
        ),
        ("plain", "<dc:creator>Quim</dc:creator>"),
        ("none", "<dc:title>N</dc:title>"),
    ] {
        let p = d.join(format!("{stem}.epub"));
        std::fs::write(p, small_epub(meta, png(900, 900))).unwrap();
    }
    let (mut s, _) = server(&d);
    let mut list = |sort| {
        let q = BookListQuery {
            sort,
            ..BookListQuery::default()
        };
        let l: BookList =
            serde_json::from_slice(&get(&mut s, &format!("/{}", q.path())).1).unwrap();
        l
    };
    let l = list(BookSort::Author);
    let shown: Vec<Option<&str>> = l.books.iter().map(|b| b.author.as_deref()).collect();
    assert_eq!(
        shown,
        [None, Some("Ana Pérez"), Some("Quim"), Some("Émile Zola")]
    );
    let letters: String = l.letters.iter().map(|l| l.letter).collect();
    assert_eq!(letters, "#PQZ");
    let stems: Vec<String> = list(BookSort::Title)
        .books
        .into_iter()
        .map(|b| b.stem)
        .collect();
    assert_eq!(stems, ["none", "plain", "three", "two"]);
    let c = get(&mut s, &format!("/{BOOK_COLLECTIONS_PATH}")).1;
    assert_eq!(c, br#"{"collections":[{"name":"unsorted","books":4}]}"#);
    // the 256 KiB bound is for the browse routes only
    let b = &l.books[0];
    let (st, pgm) = get(&mut s, &format!("/books/{}/{}/img/0.pgm", b.id, b.rev));
    assert_eq!(st, 200);
    assert!(pgm.len() > 256 * 1024, "{}", pgm.len());
}

/// Corpus gate over the real library (`cargo test -p datapad-feed -- --ignored books_real_library`).
#[test]
#[ignore]
fn books_real_library() {
    let Some(dir) = std::env::var_os("DATAPAD_FEED_BOOKS").filter(|v| !v.is_empty()) else {
        eprintln!("books_real_library: DATAPAD_FEED_BOOKS unset, skipped");
        return;
    };
    let dir = Path::new(&dir);
    let lib = Library::new(dir.to_path_buf());
    lib.refresh();
    let Books::Ready(found) = lib.books() else {
        eprintln!("books_real_library: {} absent, skipped", dir.display());
        return;
    };
    let mut failures: Vec<String> = found
        .failures()
        .iter()
        .map(|f| format!("{}: scan: {}", f.path.display(), f.error))
        .collect();
    let paths: Vec<&Path> = found.books().iter().map(|e| e.path.as_path()).collect();
    for p in &paths {
        let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
        // B004A8ZWM4: Calibre reported a missing image resource (rsrc1JA); exempt only from
        // the "no member read errors" assertion that resource could break.
        let missing_resource_ok = stem.ends_with("B004A8ZWM4");
        let r = match parse_book(p, "id", "rev") {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("{stem}: parse: {e}"));
                continue;
            }
        };
        let mut fail = |m: String| failures.push(format!("{stem}: {m}"));
        if r.book.toc.is_empty() {
            fail("empty TOC".into());
        }
        if r.stats.unresolved_toc > 0 {
            fail(format!("{} unresolved TOC entries", r.stats.unresolved_toc));
        }
        for t in &r.book.toc {
            let a = t.anchor;
            let ok = r
                .sections
                .get(a.section as usize)
                .and_then(|s| s.blocks.get(a.block as usize))
                .is_some_and(|b| a.char as usize <= b.text.chars().count());
            if !ok {
                fail(format!("TOC {:?} -> {a:?} outside the book", t.title));
            }
        }
        if r.stats.unresolved_notes > 0 {
            fail(format!("{} unresolved note refs", r.stats.unresolved_notes));
        }
        let ids: std::collections::HashSet<&str> =
            r.book.notes.iter().map(|n| n.id.as_str()).collect();
        let flow = r.sections.iter().flat_map(|s| &s.blocks);
        let note_blocks = r.book.notes.iter().flat_map(|n| &n.blocks);
        for b in flow.chain(note_blocks) {
            for n in &b.notes {
                if !ids.contains(n.2.as_str()) {
                    fail(format!("note ref {} unresolved", n.2));
                }
            }
        }
        for (i, s) in r.book.sections.iter().enumerate() {
            if s.chars as usize > SECTION_CHARS || s.images as usize > SECTION_IMAGES {
                fail(format!("section {i} over bound: {s:?}"));
            }
        }
        if !r.stats.errors.is_empty() && !missing_resource_ok {
            fail(format!("errors: {:?}", r.stats.errors));
        }
    }
    eprintln!(
        "books_real_library: {} books, {} failures",
        paths.len(),
        failures.len()
    );
    for f in &failures {
        eprintln!("  {f}");
    }
    assert!(!paths.is_empty());
    assert!(failures.is_empty());
}
