//! The reader, on small PDFs built here.

mod common;

use common::{one_font, PdfBuilder, HELV};
use hayro_font::StandardFont;
use pdf_epub::pdf::{count_text, open, read};
use pdf_epub::{Char, Document, ImageFormat, PdfError, TextCount};

fn doc(data: Vec<u8>) -> Document {
    read(&open(data).expect("readable PDF"))
}

fn text(chars: &[Char]) -> String {
    chars.iter().map(|c| c.c).collect()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.05
}

/// Each glyph of a run without kerning ends where the next starts.
fn assert_contiguous(chars: &[Char]) {
    for w in chars.windows(2) {
        assert!(near(w[0].x1, w[1].x0), "{:?} then {:?}", w[0], w[1]);
    }
}

#[test]
fn text_position_size_and_the_standard_font() {
    let d = doc(one_font(HELV, b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET"));
    let p = &d.pages[0];
    assert_eq!((p.width, p.height), (612.0, 792.0));
    assert_eq!(text(&p.chars), "Hello");
    let h = &p.chars[0];
    assert!(near(h.x0, 72.0) && near(h.y, 92.0) && near(h.size, 12.0));
    // Helvetica's H is 722/1000 em wide.
    assert!(near(h.x1, 72.0 + 0.722 * 12.0), "{h:?}");
    assert!(h.upright && !h.hidden && !h.superscript);
    assert_contiguous(&p.chars);
    assert_eq!(d.fonts[h.font].name, "Helvetica");
    assert_eq!(d.fonts[h.font].italic, Some(false));
    assert_eq!(d.fonts[h.font].bold, Some(false));
    assert!(d.has_text());
    assert_eq!(p.issues, Default::default());
}

fn widths(w: u32) -> String {
    vec![w.to_string(); 95].join(" ")
}

#[test]
fn x1_follows_the_pdf_widths_of_a_substituted_and_an_embedded_font() {
    let (data, _) = StandardFont::Helvetica.get_font_data();
    let bytes: &[u8] = (*data).as_ref();
    let mut embedded = PdfBuilder::new();
    let file = embedded.stream("/Subtype/Type1C", bytes);
    let desc = embedded.add(&format!(
        "<</Type/FontDescriptor/FontName/Own/Flags 32/FontFile3 {file} 0 R>>"
    ));
    let font = embedded.add(&format!(
        "<</Type/Font/Subtype/Type1/BaseFont/Own/Encoding/WinAnsiEncoding/FirstChar 32/LastChar 126/Widths[{}]/FontDescriptor {desc} 0 R>>",
        widths(600)
    ));
    let content: &[u8] = b"BT /F1 12 Tf 72 700 Td (Willow mill) Tj ET";
    embedded.page(&format!("/Font<</F1 {font} 0 R>>"), content, "");
    let substituted = one_font(
        &format!(
            "<</Type/Font/Subtype/TrueType/BaseFont/Garamond/Encoding/WinAnsiEncoding/FirstChar 32/LastChar 126/Widths[{}]>>",
            widths(600)
        ),
        content,
    );
    for (name, data) in [("embedded", embedded.build()), ("substituted", substituted)] {
        let d = doc(data);
        let chars = &d.pages[0].chars;
        assert_eq!(text(chars), "Willow mill", "{name}");
        for c in chars {
            assert!((c.x1 - c.x0 - 7.2).abs() < 0.05, "{name}: {c:?}");
        }
        assert_contiguous(chars);
    }
}

#[test]
fn ligatures_split_and_a_glyph_without_unicode_is_counted() {
    let d = doc(one_font(
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding<</Type/Encoding/Differences[65 /fi /ffl /zzqx]>>>>",
        b"BT /F1 12 Tf 72 700 Td (ABC) Tj ET",
    ));
    let p = &d.pages[0];
    assert_eq!(text(&p.chars), "fiffl\u{fffd}");
    assert_eq!(p.issues.no_unicode, 1);
    assert!(near(p.chars[0].x1, p.chars[1].x0));
    assert!(near(
        p.chars[0].x1 - p.chars[0].x0,
        p.chars[1].x1 - p.chars[1].x0
    ));
}

#[test]
fn superscripts_beside_a_word_at_line_start_and_in_runs() {
    let d = doc(one_font(
        HELV,
        b"BT /F1 12 Tf 72 700 Td (word) Tj /F1 7 Tf 5 Ts (123) Tj 0 Ts /F1 12 Tf ( next) Tj ET \
          BT /F1 7 Tf 72 665 Td (2) Tj ET BT /F1 12 Tf 77 660 Td (Note text) Tj ET \
          BT /F1 12 Tf 72 600 Td (Under) Tj /F1 7 Tf -3 Ts (9) Tj ET \
          BT /F1 7 Tf 72 534 Td (a small line of its own) Tj ET \
          BT /F1 12 Tf 72 520 Td (a large line under it) Tj ET",
    ));
    let sup: String = d.pages[0]
        .chars
        .iter()
        .filter(|c| c.superscript)
        .map(|c| c.c)
        .collect();
    assert_eq!(sup, "1232");
}

#[test]
fn italic_and_bold_from_name_and_descriptor() {
    let mut b = PdfBuilder::new();
    let by_name = b.add(
        "<</Type/Font/Subtype/Type1/BaseFont/ABCDEF+Times-BoldItalic/Encoding/WinAnsiEncoding>>",
    );
    let desc = b.add("<</Type/FontDescriptor/FontName/Plain/Flags 262208>>");
    let by_flags = b.add(&format!(
        "<</Type/Font/Subtype/Type1/BaseFont/Plain/Encoding/WinAnsiEncoding/FontDescriptor {desc} 0 R>>"
    ));
    b.page(
        &format!("/Font<</F1 {by_name} 0 R/F2 {by_flags} 0 R>>"),
        b"BT /F1 12 Tf 72 700 Td (a) Tj /F2 12 Tf 0 -20 Td (b) Tj ET",
        "",
    );
    let d = doc(b.build());
    let chars = &d.pages[0].chars;
    let first = &d.fonts[chars[0].font];
    assert_eq!(first.name, "Times-BoldItalic");
    assert_eq!((first.italic, first.bold), (Some(true), Some(true)));
    let second = &d.fonts[chars[1].font];
    assert_eq!(second.name, "Plain");
    assert_eq!((second.italic, second.bold), (Some(true), Some(true)));
}

#[test]
fn one_font_program_with_two_names_conflicts() {
    let mut b = PdfBuilder::new();
    let a = b.add("<</Type/Font/Subtype/Type1/BaseFont/Alpha/Encoding/WinAnsiEncoding>>");
    let z = b.add("<</Type/Font/Subtype/Type1/BaseFont/Zeta-Semib/Encoding/WinAnsiEncoding>>");
    b.page(
        &format!("/Font<</F1 {a} 0 R/F2 {z} 0 R>>"),
        b"BT /F1 12 Tf 72 700 Td (ab) Tj /F2 12 Tf 0 -20 Td (cd) Tj ET",
        "",
    );
    let d = doc(b.build());
    let p = &d.pages[0];
    assert_eq!(p.issues.conflicting_font, 4);
    let f = &d.fonts[p.chars[0].font];
    assert_eq!(f.name, "Alpha");
    // The second name says semibold: the fact they disagree on is unknown.
    assert_eq!((f.italic, f.bold), (Some(false), None));
}

#[test]
fn text_in_a_missing_or_unsupported_font_is_counted() {
    let type0 = "<</Type/Font/Subtype/Type0/BaseFont/Foo/Encoding/Identity-H>>";
    let ascii: &[u8] = b"(plain) Tj";
    let other: &[u8] = b"(caf\xe9) Tj";
    for (name, font, operand, shown) in [
        ("missing ascii", HELV, ascii, "F9"),
        ("missing non-ascii", HELV, other, "F9"),
        ("unsupported ascii", type0, ascii, "F1"),
        ("unsupported non-ascii", type0, other, "F1"),
    ] {
        let mut content = format!("BT /{shown} 12 Tf 72 700 Td ").into_bytes();
        content.extend(operand);
        content.extend(b" ET");
        let d = doc(one_font(font, &content));
        let p = &d.pages[0];
        assert_eq!(p.issues.broken_font_text, 1, "{name}");
        if name.ends_with("non-ascii") {
            assert!(p.chars.is_empty(), "{name}: {:?}", text(&p.chars));
        }
    }

    // Inside a form XObject that starts with the caller's resources.
    let mut b = PdfBuilder::new();
    let f = b.add(HELV);
    let form = b.stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 612 792]",
        b"BT /F9 12 Tf 72 700 Td (inside) Tj ET",
    );
    b.page(
        &format!("/Font<</F1 {f} 0 R>>/XObject<</X {form} 0 R>>"),
        b"BT /F1 12 Tf 72 600 Td (ok) Tj ET q /X Do Q",
        "",
    );
    let d = doc(b.build());
    assert_eq!(d.pages[0].issues.broken_font_text, 1);

    // A form whose data does not decode cannot be inspected.
    let mut b = PdfBuilder::new();
    let form = b.stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 612 792]/Filter/DCTDecode",
        b"not a JPEG",
    );
    b.page(&format!("/XObject<</X {form} 0 R>>"), b"/X Do", "");
    assert_eq!(doc(b.build()).pages[0].issues.broken_font_text, 1);
}

#[test]
fn overprints_hidden_text_and_glyphs_off_the_page() {
    let d = doc(one_font(
        HELV,
        b"BT /F1 12 Tf 2 Tr 72 700 Td (bold) Tj 0 Tr ET \
          BT /F1 12 Tf 3 Tr 72 600 Td (ghost) Tj ET \
          BT /F1 12 Tf 3 Tr 72 500 Td (seen) Tj 0 Tr ET BT /F1 12 Tf 72 500 Td (seen) Tj ET \
          BT /F1 12 Tf 700 400 Td (out) Tj ET",
    ));
    let p = &d.pages[0];
    assert_eq!(text(&p.chars), "boldghostseen");
    assert_eq!(p.issues.overprinted, 8);
    assert_eq!(p.issues.off_page, 3);
    let hidden: String = p.chars.iter().filter(|c| c.hidden).map(|c| c.c).collect();
    assert_eq!(hidden, "ghost");
}

#[test]
fn page_rotation_is_applied() {
    for (rotate, tm, x, y) in [
        // user (x, y) shows at (y, x)
        (90, "0 1 -1 0 30 40", 40.0, 30.0),
        // user (x, y) shows at (height - y, width - x)
        (270, "0 -1 1 0 150 80", 20.0, 50.0),
    ] {
        let mut b = PdfBuilder::new();
        let f = b.add(HELV);
        b.page(
            &format!("/Font<</F1 {f} 0 R>>"),
            format!("BT /F1 10 Tf {tm} Tm (up) Tj ET").as_bytes(),
            &format!("/MediaBox[0 0 200 100]/Rotate {rotate}"),
        );
        let d = doc(b.build());
        let p = &d.pages[0];
        assert_eq!((p.width, p.height), (100.0, 200.0), "{rotate}");
        let c = &p.chars[0];
        assert!(c.upright, "{rotate}: {c:?}");
        assert!(near(c.x0, x) && near(c.y, y), "{rotate}: {c:?}");
    }
    // Sideways text on an unrotated page is not upright.
    let d = doc(one_font(
        HELV,
        b"BT /F1 10 Tf 0 1 -1 0 100 100 Tm (up) Tj ET",
    ));
    assert!(!d.pages[0].chars[0].upright);
}

#[test]
fn outline_targets_direct_named_and_unresolved() {
    let mut b = PdfBuilder::new();
    let f = b.add(HELV);
    let res = format!("/Font<</F1 {f} 0 R>>");
    let first = b.page(&res, b"", "");
    let second = b.page(&res, b"", "");
    let root = b.next();
    let items: Vec<u32> = (1..=5).map(|i| root + i).collect();
    b.add(&format!(
        "<</Type/Outlines/First {} 0 R/Last {} 0 R>>",
        items[0], items[3]
    ));
    b.add(&format!(
        "<</Title(Direct)/Dest[{first} 0 R/XYZ 0 700 0]/Next {} 0 R/First {} 0 R>>",
        items[1], items[4]
    ));
    b.add(&format!(
        "<</Title(By Dests)/A<</S/GoTo/D/old>>/Next {} 0 R>>",
        items[2]
    ));
    b.add(&format!(
        "<</Title(By tree)/Dest(new)/Next {} 0 R>>",
        items[3]
    ));
    b.add("<</Title(Nowhere)/A<</S/URI/URI(http://example.invalid/)>>>>");
    b.add("<</Title(Child)/Dest(missing)>>");
    let leaf = b.add(&format!("<</Names[(new) <</D[{second} 0 R/FitH 500]>>]>>"));
    b.catalog = format!(
        "/Outlines {root} 0 R/Dests<</old[{second} 0 R/Fit]>>/Names<</Dests<</Kids[{leaf} 0 R]>>>>"
    );
    let d = doc(b.build());
    assert!(!d.outline_cut);
    let got: Vec<_> = d
        .outline
        .iter()
        .map(|e| (e.title.as_str(), e.level, e.page, e.y))
        .collect();
    assert_eq!(
        got,
        [
            ("Direct", 0, Some(0), Some(92.0)),
            ("Child", 1, None, None),
            ("By Dests", 0, Some(1), None),
            ("By tree", 0, Some(1), Some(292.0)),
            ("Nowhere", 0, None, None),
        ]
    );
}

#[test]
fn a_looping_outline_is_marked_as_cut() {
    let mut b = PdfBuilder::new();
    b.page("", b"", "");
    let root = b.next();
    b.add(&format!("<</First {} 0 R>>", root + 1));
    b.add(&format!("<</Title(Loop)/Next {} 0 R>>", root + 1));
    b.catalog = format!("/Outlines {root} 0 R");
    let d = doc(b.build());
    assert_eq!(
        (d.outline_cut, d.outline.len()),
        (true, 1),
        "{:?}",
        d.outline
    );
}

/// An 8 x 8 image of one colour.
fn rgb_image(b: &mut PdfBuilder, extra: &str) -> u32 {
    b.stream(
        &format!("/Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 8/ColorSpace/DeviceRGB{extra}"),
        &[10; 8 * 8 * 3],
    )
}

fn grey_image(b: &mut PdfBuilder, value: u8) -> u32 {
    b.stream(
        "/Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 8/ColorSpace/DeviceGray",
        &[value; 8 * 8],
    )
}

fn pixel(d: &Document, i: usize) -> u8 {
    let image = &d.images[i];
    assert_eq!(image.format, ImageFormat::Png);
    image::load_from_memory(&image.bytes).unwrap().to_rgb8()[(0, 0)][0]
}

#[test]
fn pictures_with_their_own_and_a_drawn_soft_mask_are_flattened_on_white() {
    let mut b = PdfBuilder::new();
    let clear = grey_image(&mut b, 0);
    let own = rgb_image(&mut b, &format!("/SMask {clear} 0 R"));
    let bare = rgb_image(&mut b, "");
    let mask = grey_image(&mut b, 0);
    let group = b.stream(
        &format!("/Type/XObject/Subtype/Form/BBox[0 0 612 792]/Group<</S/Transparency/CS/DeviceGray>>/Resources<</XObject<</M {mask} 0 R>>>>"),
        b"q 100 0 0 100 300 600 cm /M Do Q",
    );
    b.page(
        &format!("/XObject<</A {own} 0 R/B {bare} 0 R>>/ExtGState<</G<</SMask<</S/Luminosity/G {group} 0 R>>>>>>"),
        b"q 100 0 0 50 72 600 cm /A Do Q q /G gs q 100 0 0 100 300 600 cm /B Do Q Q \
          q /G gs q 100 0 0 100 10 10 cm /B Do Q Q",
        "",
    );
    let d = doc(b.build());
    let p = &d.pages[0];
    assert_eq!(p.pictures.len(), 2, "{:?}", p.issues.pictures);
    let first = &p.pictures[0];
    assert_eq!(
        (first.x0, first.y0, first.x1, first.y1),
        (72.0, 142.0, 172.0, 192.0)
    );
    assert_eq!(pixel(&d, p.pictures[0].image), 255);
    assert_eq!(pixel(&d, p.pictures[1].image), 255);
    // The third is not where its mask is.
    assert_eq!(p.issues.pictures, ["soft mask is not at the image's place"]);
}

#[test]
fn jpeg_is_kept_a_rotated_picture_is_reported_and_equal_ones_are_stored_once() {
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([200, 10, 10])))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = jpeg.into_inner();
    let mut b = PdfBuilder::new();
    let im = b.stream(
        "/Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 8/ColorSpace/DeviceRGB/Filter/DCTDecode",
        &jpeg,
    );
    // The same data under an ICC profile of three and of four components.
    let mut icc = |n: u8| {
        let profile = b.stream(&format!("/N {n}"), b"");
        b.stream(
            &format!("/Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 8/ColorSpace[/ICCBased {profile} 0 R]/Filter/DCTDecode"),
            &jpeg,
        )
    };
    let (three, four) = (icc(3), icc(4));
    let plain = rgb_image(&mut b, "");
    let twin = rgb_image(&mut b, "");
    let res = format!("/XObject<</J {im} 0 R/P {plain} 0 R/Q {twin} 0 R>>");
    b.page(
        &res,
        b"q 100 0 0 100 72 600 cm /J Do Q q 0 100 -100 0 300 300 cm /J Do Q \
          q 50 0 0 50 10 10 cm /P Do Q q 50 0 0 50 100 10 cm /Q Do Q",
        "/Annots[<</Type/Annot/Subtype/Link/Rect[0 0 1 1]>> <</Type/Annot/Subtype/Text/Rect[0 0 1 1]>>]",
    );
    b.page(&res, b"q 100 0 0 100 72 600 cm /J Do Q", "");
    b.page(
        &format!("/XObject<</T {three} 0 R>>"),
        b"q 100 0 0 100 72 600 cm /T Do Q",
        "",
    );
    b.page(
        &format!("/XObject<</F {four} 0 R>>"),
        b"q 100 0 0 100 72 600 cm /F Do Q",
        "",
    );
    let d = doc(b.build());
    let p = &d.pages[0];
    // J, the plain one, and whatever the four-component image was decoded to.
    assert_eq!(d.images.len(), 2 + d.pages[3].pictures.len());
    assert_eq!(d.images[p.pictures[0].image].format, ImageFormat::Jpeg);
    assert_eq!(d.images[p.pictures[0].image].bytes, jpeg);
    assert_eq!(p.pictures[1].image, p.pictures[2].image);
    assert_eq!(d.pages[1].pictures[0].image, p.pictures[0].image);
    // Three components: the data stands. Four: it is never passed on as it is.
    assert_eq!(d.pages[2].pictures[0].image, p.pictures[0].image);
    assert!(d.pages[3]
        .pictures
        .iter()
        .all(|f| d.images[f.image].format == ImageFormat::Png));
    assert_eq!(p.issues.pictures, ["rotated, mirrored or skewed"]);
    assert_eq!(p.issues.annotations, 1);
    assert!(!d.has_text());
    assert!(p.chars.is_empty());
}

/// An 8 x 8 grey image whose top four rows are `top` and the rest `bottom`.
fn halves(top: u8, bottom: u8) -> Vec<u8> {
    let mut data = vec![top; 32];
    data.extend([bottom; 32]);
    data
}

#[test]
fn a_vertically_flipped_picture_is_stored_as_the_page_shows_it() {
    let grey =
        "/Type/XObject/Subtype/Image/Width 8/Height 8/BitsPerComponent 8/ColorSpace/DeviceGray";
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::GrayImage::from_raw(8, 8, halves(0, 255))
        .unwrap()
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let mut b = PdfBuilder::new();
    let plain = b.stream(grey, &halves(0, 200));
    let jpg = b.stream(&format!("{grey}/Filter/DCTDecode"), &jpeg.into_inner());
    // Clear above, opaque below.
    let mask = b.stream(grey, &halves(0, 255));
    let masked = b.stream(&format!("{grey}/SMask {mask} 0 R"), &[10; 64]);
    let group = b.stream(
        &format!("/Type/XObject/Subtype/Form/BBox[0 0 612 792]/Group<</S/Transparency/CS/DeviceGray>>/Resources<</XObject<</M {mask} 0 R>>>>"),
        b"q 100 0 0 100 300 300 cm /M Do Q",
    );
    b.page(
        &format!("/XObject<</P {plain} 0 R/J {jpg} 0 R/S {masked} 0 R>>/ExtGState<</G<</SMask<</S/Luminosity/G {group} 0 R>>>>>>"),
        b"q 100 0 0 -50 72 650 cm /P Do Q q 100 0 0 -50 200 650 cm /J Do Q \
          q 100 0 0 -50 400 650 cm /S Do Q q 100 0 0 50 72 100 cm /P Do Q \
          q /G gs q 100 0 0 -100 300 400 cm /P Do Q Q q -100 0 0 50 500 100 cm /P Do Q",
        "",
    );
    let d = doc(b.build());
    let p = &d.pages[0];
    assert_eq!(
        p.issues.pictures,
        [
            "soft mask is flipped against the image",
            "rotated, mirrored or skewed"
        ]
    );
    let first = &p.pictures[0];
    assert_eq!(
        (first.x0, first.y0, first.x1, first.y1),
        (72.0, 142.0, 172.0, 192.0)
    );
    // The grey of each picture near its top and its bottom, in page order.
    let ends = |i: usize| {
        let image = &d.images[p.pictures[i].image];
        assert_eq!(image.format, ImageFormat::Png);
        let pixels = image::load_from_memory(&image.bytes).unwrap().to_luma8();
        (pixels[(0, 0)][0], pixels[(0, 7)][0])
    };
    assert_eq!(ends(0), (200, 0));
    let (top, bottom) = ends(1);
    assert!(top > 250 && bottom < 5, "{top} {bottom}");
    assert_eq!(ends(2), (10, 255));
    // The same image the other way up is another picture.
    assert_eq!(ends(3), (0, 200));
    assert_ne!(p.pictures[0].image, p.pictures[3].image);
}

#[test]
fn text_is_counted_as_a_reader_sees_it() {
    let mut b = PdfBuilder::new();
    let font = b.add(HELV);
    let page = rgb_image(&mut b, "");
    let clear = grey_image(&mut b, 0);
    let masked = rgb_image(&mut b, &format!("/SMask {clear} 0 R"));
    let res = format!(
        "/Font<</F1 {font} 0 R>>/XObject<</P {page} 0 R/M {masked} 0 R>>/ExtGState<</X<</BM/Multiply>>/H<</ca 0.5>>>>"
    );
    let text = "BT /F1 12 Tf 72 700 Td (a word) Tj ET ";
    let whole = "q 612 0 0 792 0 0 cm /P Do Q ";
    let seen = TextCount {
        visible: 5,
        hidden: 0,
    };
    let unseen = TextCount {
        visible: 0,
        hidden: 5,
    };
    let cases = [
        (text.to_owned(), seen),
        (format!("3 Tr {text}{whole}"), unseen),
        // Under the picture of the page, or on it.
        (format!("{text}{whole}"), unseen),
        (format!("{whole}{text}"), seen),
        // A picture that is small, cut to a small part, or lets the text show through.
        (format!("{text}q 300 0 0 792 0 0 cm /P Do Q"), seen),
        (format!("{text}q 0 0 90 90 re W n {whole}Q"), seen),
        (format!("{text}/X gs {whole}"), seen),
        (format!("{text}/H gs {whole}"), seen),
        (format!("{text}q 612 0 0 792 0 0 cm /M Do Q"), seen),
    ];
    for (content, _) in &cases {
        b.page(&res, content.as_bytes(), "");
    }
    let pdf = open(b.build()).unwrap();
    let counts = count_text(&pdf, |_| false);
    assert_eq!(counts.len(), cases.len());
    for ((content, want), got) in cases.iter().zip(&counts) {
        assert_eq!(got, want, "{content}");
    }
    assert_eq!(count_text(&pdf, |seen| seen.len() == 2).len(), 2);
}

#[test]
fn a_password_and_a_damaged_file() {
    let mut b = PdfBuilder::new();
    b.page("", b"", "");
    let enc = b.add(
        "<</Filter/Standard/V 1/R 2/P -4/O<92fe0f4454ad4c9644693f33c07cb54f587dce1e2682fe9ecea6107a1ef630dd>/U<902d6c0d6b77adef97ca1c71e49308c613b917b2ad6ef711a0cb410737994360>>>",
    );
    b.trailer = format!(
        "/Encrypt {enc} 0 R/ID[<30313233343536373839616263646566><30313233343536373839616263646566>]"
    );
    assert_eq!(open(b.build()).err(), Some(PdfError::NeedsPassword));
    assert!(matches!(
        open(b"not a PDF".to_vec()),
        Err(PdfError::Unreadable(_))
    ));
    assert!(matches!(
        open(PdfBuilder::new().build()),
        Err(PdfError::Unreadable(_))
    ));
}

#[test]
fn document_strings_in_utf16_and_pdf_doc_encoding() {
    let mut b = PdfBuilder::new();
    b.page("", b"", "");
    let info = b.add("<</Title<FEFF00430061006600E9>/Author(\\215A\\216 \\204 B\\012)>>");
    b.trailer = format!("/Info {info} 0 R");
    let d = doc(b.build());
    assert_eq!(d.title.as_deref(), Some("Caf\u{e9}"));
    assert_eq!(d.author.as_deref(), Some("\u{201c}A\u{201d} \u{2014} B"));
}

#[test]
#[ignore = "reads the PDFs in the folder named by PDF_EPUB_CORPUS"]
fn corpus() {
    let dir = std::env::var("PDF_EPUB_CORPUS").expect("PDF_EPUB_CORPUS");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no PDF in {dir}");
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let d = match open(std::fs::read(&path).unwrap()).map(|p| read(&p)) {
            Ok(d) => d,
            Err(e) => {
                println!("{name}: {e}");
                continue;
            }
        };
        let sum = |f: fn(&pdf_epub::PageIssues) -> u32| -> u32 {
            d.pages.iter().map(|p| f(&p.issues)).sum()
        };
        let mut reasons = std::collections::BTreeMap::new();
        for r in d.pages.iter().flat_map(|p| &p.issues.pictures) {
            *reasons.entry(r.as_str()).or_insert(0) += 1;
        }
        println!(
            "{name}: pages {} chars {} no_font_name {} no_unicode {} conflicting_font {} \
             broken_font_text {} overprinted {} off_page {} annotations {} pictures {} \
             (stored {}) left_out {reasons:?} outline {} unresolved {} cut {}",
            d.pages.len(),
            d.pages.iter().map(|p| p.chars.len()).sum::<usize>(),
            sum(|i| i.no_font_name),
            sum(|i| i.no_unicode),
            sum(|i| i.conflicting_font),
            sum(|i| i.broken_font_text),
            sum(|i| i.overprinted),
            sum(|i| i.off_page),
            sum(|i| i.annotations),
            d.pages.iter().map(|p| p.pictures.len()).sum::<usize>(),
            d.images.len(),
            d.outline.len(),
            d.outline.iter().filter(|e| e.page.is_none()).count(),
            d.outline_cut,
        );
    }
}
