//! Made-up pages through the reader, the layout, the writer and the exporter's parser.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/text.rs"]
mod text;

use common::PdfBuilder;
use datapad_feed::books::{parse_book, Parsed};
use feeds::models::BlockKind;
use pdf_epub::report::Verdict;
use pdf_epub::run::{convert, Outcome, Request};
use text::{filler, list, outcome, pdf, request, Setup, Sheet, COLUMNS, LEADING, LEFT};

static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn parsed(o: &Outcome) -> Parsed {
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("pdf-epub-layout-{}-{n}.epub", std::process::id()));
    std::fs::write(&path, o.epub.as_ref().unwrap()).unwrap();
    let parsed = parse_book(&path, "0a", "0b").unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(parsed.stats.errors, Vec::<String>::new());
    assert_eq!(
        (parsed.stats.unresolved_notes, parsed.stats.unresolved_toc),
        (0, 0)
    );
    parsed
}

/// Kind and text of every block of the book.
fn blocks(o: &Outcome) -> Vec<(BlockKind, String)> {
    let p = parsed(o);
    p.sections
        .iter()
        .flat_map(|s| &s.blocks)
        .map(|b| (b.kind, b.text.clone()))
        .collect()
}

fn has(b: &[(BlockKind, String)], kind: BlockKind, text: &str) -> bool {
    b.iter().any(|(k, t)| *k == kind && t == text)
}

/// A title page that opens chapter "One", so that the outline is never the reason for `check`.
fn chapter(title: &str, seed: usize) -> Sheet {
    let mut s = Sheet::new();
    s.title(title).prose(seed, 6);
    s
}

fn one_chapter() -> Setup {
    Setup {
        outline: vec![("One", 0)],
        ..Setup::default()
    }
}

fn no_loss(o: &Outcome) {
    assert_eq!(
        (o.stats.lost, o.stats.added, o.stats.moved),
        (0, 0, 0),
        "{}",
        o.report
    );
}

#[test]
fn headers_and_page_numbers_go_and_a_section_numeral_stays() {
    let sheets: Vec<Sheet> = (0..6)
        .map(|n| {
            let mut s = if n == 0 {
                chapter("One", 0)
            } else {
                Sheet::new()
            };
            s.put("B", 8.0, LEFT, 40.0, "A Made-Up Header");
            s.put("C", 8.0, 300.0, 760.0, &(n + 11).to_string());
            if n == 2 {
                s.y = 60.0;
                s.put("CB", 10.0, 276.0, 60.0, "II");
                s.down(3.0);
            }
            if n > 0 {
                s.prose(1000 * n, 8);
            }
            s
        })
        .collect();
    let o = outcome(&pdf(&sheets, &one_chapter()));
    assert_eq!(o.verdict, Verdict::Clean, "{}", o.report);
    let b = blocks(&o);
    assert!(has(&b, BlockKind::Heading, "II"), "{b:?}");
    assert!(!b
        .iter()
        .any(|(_, t)| t.contains("Header") || t.contains("13")));
    assert_eq!(list(&o.report, "Page numbers left out").len(), 6);
    assert_eq!(
        list(&o.report, "Headers and notices left out"),
        ["A Made-Up Header (pages 1, 2, 3, 4, 5, 6)"]
    );
}

/// A diary: most dates stand inside the pages, four of them open one, and the same foot note
/// closes four pages.
#[test]
fn text_that_repeats_at_the_page_edges_stays() {
    let sheets: Vec<Sheet> = (0..8)
        .map(|n| {
            let mut s = if n == 0 {
                chapter("One", 0)
            } else {
                Sheet::new()
            };
            s.put("C", 8.0, LEFT, 40.0, "A Made-Up Header");
            s.put("C", 8.0, 300.0, 760.0, &(n + 11).to_string());
            if n >= 4 {
                s.y = 60.0;
                s.put("C", 10.0, 250.0, 60.0, &format!("{n} January 1940"));
                s.down(3.0);
            }
            if n > 0 {
                s.prose(1000 * n, 3).down(1.0);
                s.put("C", 10.0, 250.0, s.y, &format!("{} January 1940", n + 10));
                s.down(2.0).prose(1000 * n + 500, 3);
            }
            if n >= 4 {
                s.put("C", 7.0, LEFT, 735.0, "*This letter was not sent.");
            }
            s
        })
        .collect();
    let o = outcome(&pdf(&sheets, &one_chapter()));
    let b = blocks(&o);
    for n in (4..8).chain(11..18) {
        let date = format!("{n} January 1940");
        assert!(b.iter().any(|(_, t)| *t == date), "{date} {b:?}");
    }
    assert_eq!(
        list(&o.report, "Headers and notices left out"),
        ["A Made-Up Header (pages 1, 2, 3, 4, 5, 6, 7, 8)"]
    );
}

#[test]
fn a_logo_stored_as_a_digit_is_left_out_and_listed() {
    let mut s = Sheet::new();
    s.put("W", 20.0, 200.0, 60.0, "1");
    s.y = 100.0;
    s.title("One").prose(0, 2);
    s.put("B", 20.0, 200.0, s.y + 20.0, "1");
    s.down(5.0).prose(500, 2);
    let setup = Setup {
        more_fonts: "/W<</Type/Font/Subtype/Type1/BaseFont/Courier/FirstChar 49/LastChar 49\
                     /Widths[2800]/Encoding/WinAnsiEncoding>>",
        ..one_chapter()
    };
    let o = outcome(&pdf(&[s], &setup));
    no_loss(&o);
    assert_eq!(
        list(&o.report, "Drawings left out"),
        ["page 1: stored as “1”"]
    );
    let ones = blocks(&o).iter().filter(|(_, t)| t == "1").count();
    assert_eq!(ones, 1, "the real numeral stays:\n{}", o.report);
}

#[test]
fn a_paragraph_runs_over_two_pages() {
    let (mut a, mut b) = (chapter("One", 0), Sheet::new());
    let first = filler(900, COLUMNS - 2, "a");
    a.line(LEFT + 12.0, &first);
    b.line(LEFT, "continues here on the next page and then it ends.")
        .prose(2000, 6);
    let o = outcome(&pdf(&[a, b], &one_chapter()));
    no_loss(&o);
    let want = format!("{first} continues here on the next page and then it ends.");
    assert!(
        has(&blocks(&o), BlockKind::Paragraph, &want),
        "{:?}",
        blocks(&o)
    );
}

#[test]
fn an_inset_block_is_a_quote() {
    let mut s = chapter("One", 0);
    s.down(1.0);
    let lines = [
        filler(700, 60, "a"),
        filler(720, 60, "b").to_lowercase(),
        filler(740, 30, ".").to_lowercase(),
    ];
    lines.iter().for_each(|l| {
        s.line(LEFT + 30.0, l);
    });
    s.down(1.0).prose(3000, 2);
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    assert!(has(&blocks(&o), BlockKind::Quote, &lines.join(" ")));
}

#[test]
fn hyphens_are_joined_kept_or_guessed() {
    let mut s = chapter("One", 0);
    s.para("Here the word well-read stands in the middle of the line of text.");
    for (left, right) in [
        ("organi-", "zation"),
        ("well-", "read"),
        ("blorf-", "quind"),
        ("green-", "house-red"),
        ("pre-", "orphan"),
    ] {
        let end = format!(" {left}");
        s.line(LEFT + 12.0, &filler(800 + left.len(), COLUMNS - 2, &end));
        s.line(LEFT, &format!("{right} goes on and ends."));
    }
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    let all: String = blocks(&o).into_iter().map(|b| b.1 + "\n").collect();
    for want in [
        "organization goes",
        "well-read goes",
        "blorfquind goes",
        "green-house-red goes",
        "pre-orphan goes",
    ] {
        assert!(all.contains(want), "{want}");
    }
    assert_eq!(
        list(&o.report, "Hyphens settled by guess"),
        ["page 1: blorf-quind (joined)", "page 1: pre-orphan (kept)"]
    );
    assert_eq!(
        list(&o.report, "Hyphens kept"),
        ["page 1: well-read", "page 1: green-house-red"]
    );
    assert_eq!(o.verdict, Verdict::Check);
}

#[test]
fn words_are_found_by_position() {
    let mut s = chapter("One", 0);
    // Without space glyphs: every word is placed on its own.
    let text = "These words were set one by one and no space glyph is between them.";
    let mut column = 0;
    for w in text.split(' ') {
        // A narrow gap of a third of a letter.
        s.put("C", 10.0, LEFT + column as f32, s.y, w);
        column += 6 * w.len() + 2;
    }
    s.down(3.0);
    // A heading with wide gaps between its letters and wider ones between its words.
    let mut x = LEFT;
    for c in "WIDE LETTERS HERE NOW".chars() {
        if c == ' ' {
            x += 5.0;
        } else {
            s.put("CB", 14.0, x, s.y, &c.to_string());
            x += 14.0 * 0.6 + 3.0;
        }
    }
    s.down(3.0).prose(2000, 1);
    s.para("Real  spaces, two of them, stay one.");
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    let b = blocks(&o);
    assert!(b.iter().any(|x| x.1 == text), "{b:?}");
    assert!(
        has(&b, BlockKind::Heading, "WIDE LETTERS HERE NOW"),
        "{b:?}"
    );
    assert!(b
        .iter()
        .any(|x| x.1 == "Real spaces, two of them, stay one."));
}

/// Two chapters with references 1 and 2 each, and a notes section at the end.
fn with_end_notes(last_reference: &str) -> Vec<u8> {
    end_notes(last_reference, ["Alpha Beta", "Gamma Delta"], "")
}

fn end_notes(last_reference: &str, groups: [&str; 2], extra: &str) -> Vec<u8> {
    let mut sheets = Vec::new();
    for (n, title) in ["Alpha Beta", "Gamma Delta"].iter().enumerate() {
        let mut s = chapter(title, 1000 * n);
        s.line(LEFT, "This needs a note").mark(17, "1");
        s.down(1.0);
        let last = if n == 1 { last_reference } else { "2" };
        s.line(LEFT, "This needs another").mark(18, last);
        s.prose(5000 + 500 * n, 2);
        sheets.push(s);
    }
    let mut s = Sheet::new();
    s.title("Notes");
    s.content.push_str(extra);
    for title in groups {
        s.put("CB", 10.0, LEFT, s.y, title);
        s.down(2.0);
        s.para(&format!("1. First note of {title}."));
        s.para(&format!(
            "2. Second note of {title}, which is longer than one line so that it has to go on."
        ));
        s.para(&format!("It also has a second paragraph about {title}."));
        s.down(1.0);
    }
    sheets.push(s);
    let setup = Setup {
        outline: vec![("Alpha Beta", 0), ("Gamma Delta", 1), ("Notes", 2)],
        ..Setup::default()
    };
    pdf(&sheets, &setup)
}

#[test]
fn end_notes_are_linked_one_to_one() {
    let o = outcome(&with_end_notes("2"));
    no_loss(&o);
    let p = parsed(&o);
    assert_eq!(
        (p.stats.note_refs, p.book.notes.len(), p.book.toc.len()),
        (4, 4, 2),
        "{}",
        o.report
    );
    let last: Vec<&str> = p.book.notes[3]
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect();
    assert_eq!(last.len(), 2);
    assert!(last[0].starts_with("2. Second note of Gamma Delta"));
}

#[test]
fn notes_that_do_not_match_stay_readable() {
    let o = outcome(&with_end_notes("3"));
    no_loss(&o);
    let p = parsed(&o);
    assert_eq!(
        (p.stats.note_refs, p.book.toc.len()),
        (2, 3),
        "{}",
        o.report
    );
    let b = blocks(&o);
    assert!(b.iter().any(|x| x.1 == "1. First note of Gamma Delta."));
    assert!(b.iter().any(|x| x.1.starts_with("This needs another3")));
    assert!(list(&o.report, "Notes (")[0]
        .contains("references without a note: 3; notes without a reference: 2"));
    assert_eq!(o.verdict, Verdict::Check);
}

#[test]
fn notes_matched_by_order_alone_are_reported() {
    let o = outcome(&end_notes("2", ["Alpha Beta", "Other words"], ""));
    no_loss(&o);
    assert_eq!(parsed(&o).stats.note_refs, 4);
    let notes = list(&o.report, "Notes (");
    assert!(
        notes.len() == 1 && notes[0].contains("“Other words” and were matched by order"),
        "{notes:?}"
    );
}

#[test]
fn a_picture_among_the_notes_stays_out_of_them() {
    let pixels = "80".repeat(64);
    let picture =
        format!("q 40 0 0 40 72 560 cm BI /W 8 /H 8 /BPC 8 /CS /G /F /AHx ID {pixels}> EI Q\n");
    let o = outcome(&end_notes("2", ["Alpha Beta", "Gamma Delta"], &picture));
    no_loss(&o);
    let p = parsed(&o);
    assert_eq!(
        (p.stats.note_refs, p.book.toc.len()),
        (4, 3),
        "{}",
        o.report
    );
    assert!(blocks(&o).iter().any(|b| b.0 == BlockKind::Image));
}

fn with_foot_note(mark: bool) -> Outcome {
    foot_note_in("One", mark)
}

fn foot_note_in(title: &'static str, mark: bool) -> Outcome {
    let (mut a, mut b) = (chapter(title, 0), Sheet::new());
    a.line(LEFT, "A claim that needs proof");
    if mark {
        a.mark(24, "*");
    }
    a.put(
        "C",
        8.0,
        LEFT,
        700.0,
        if mark {
            "* The proof is at the foot"
        } else {
            "The proof is at the foot"
        },
    );
    a.put("C", 8.0, LEFT, 710.0, "of the page.");
    b.prose(3000, 8);
    let setup = Setup {
        outline: vec![(title, 0)],
        ..Setup::default()
    };
    outcome(&pdf(&[a, b], &setup))
}

#[test]
fn back_matter_is_known_by_whole_words() {
    for (title, refs) in [
        ("Human Resources", 1),
        ("Sources", 0),
        ("Select Bibliography", 0),
    ] {
        let o = foot_note_in(title, true);
        no_loss(&o);
        assert_eq!(parsed(&o).stats.note_refs, refs, "{title}\n{}", o.report);
    }
}

#[test]
fn foot_notes_with_and_without_a_mark() {
    let o = with_foot_note(true);
    no_loss(&o);
    assert_eq!(o.verdict, Verdict::Clean, "{}", o.report);
    let p = parsed(&o);
    assert_eq!(p.stats.note_refs, 1);
    assert_eq!(
        p.book.notes[0].blocks[0].text,
        "* The proof is at the foot of the page."
    );

    let o = with_foot_note(false);
    no_loss(&o);
    assert_eq!(parsed(&o).stats.note_refs, 0);
    let b = blocks(&o);
    let at = b
        .iter()
        .position(|x| x.1 == "The proof is at the foot of the page.")
        .unwrap();
    assert!(b[at - 1].1.ends_with("A claim that needs proof"), "{b:?}");
    assert_eq!(o.verdict, Verdict::Check);
}

#[test]
fn a_glossary_row_is_no_loose_line() {
    let mut s = chapter("One", 0);
    s.down(1.0);
    for (term, meaning) in [
        ("Alpha", "the first"),
        ("Beta and more", "the second,"),
        ("Gamma", "the third"),
        ("Delta", "the last"),
    ] {
        s.put("C", 10.0, LEFT, s.y, term);
        s.line(LEFT + 88.0, meaning);
        if term.starts_with("Beta") {
            s.line(LEFT + 88.0, "and a half");
        }
    }
    s.down(1.0);
    // Loosely spaced: both gaps are as wide as the one after "Beta and more".
    s.put("C", 10.0, LEFT, s.y, "Loose");
    s.put("C", 10.0, LEFT + 40.0, s.y, "words");
    s.put("C", 10.0, LEFT + 80.5, s.y, "stay.");
    s.down(2.0).prose(2000, 2);
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    let b = blocks(&o);
    for want in [
        "Alpha: the first",
        "Beta and more: the second, and a half",
        "Delta: the last",
        "Loose words stay.",
    ] {
        assert!(b.iter().any(|x| x.1 == want), "{want}: {b:?}");
    }
}

#[test]
fn text_behind_the_index_is_reported() {
    let mut about = Sheet::new();
    about.prose(4000, 3);
    let o = outcome(&index_book(Some(about)));
    assert_eq!(
        list(&o.report, "Contents of the PDF"),
        ["page 3 was left out with the index but does not look like one"]
    );
    assert_eq!(o.verdict, Verdict::Check);
}

#[test]
fn a_section_that_is_no_index_is_laid_out_as_prose() {
    let (mut a, mut b) = (Sheet::new(), Sheet::new());
    a.title("Index").prose(1000, 6);
    let first = filler(900, COLUMNS - 2, "a");
    a.line(LEFT + 12.0, &first).mark(70, "*");
    a.put("C", 8.0, LEFT, 700.0, "* The proof is at the foot.");
    b.line(LEFT, "continues here on the next page and then it ends.")
        .prose(2000, 6);
    let setup = Setup {
        outline: vec![("One", 0), ("Index", 1)],
        ..Setup::default()
    };
    let o = outcome(&pdf(&[chapter("One", 0), a, b], &setup));
    no_loss(&o);
    assert_eq!(
        list(&o.report, "Contents of the PDF"),
        ["“Index” (page 2) does not look like an index and was kept"]
    );
    assert_eq!(parsed(&o).stats.note_refs, 1, "{}", o.report);
    let want = format!("{first}* continues here on the next page and then it ends.");
    assert!(
        has(&blocks(&o), BlockKind::Paragraph, &want),
        "{:?}",
        blocks(&o)
    );
}

fn index_book(behind: Option<Sheet>) -> Vec<u8> {
    let mut s = Sheet::new();
    s.title("Index");
    for side in 0..2 {
        for n in 0..12 {
            let y = 140.0 + LEADING * n as f32;
            let entry = format!("{}, {}", filler(100 * side + 10 * n, 14, "e"), 10 + n);
            s.put("C", 10.0, LEFT + 250.0 * side as f32, y, &entry);
        }
    }
    let setup = Setup {
        outline: vec![("One", 0), ("Index", 1), ("A", 1)],
        ..Setup::default()
    };
    let sheets: Vec<Sheet> = [chapter("One", 0), s].into_iter().chain(behind).collect();
    pdf(&sheets, &setup)
}

#[test]
fn the_index_goes_unless_it_is_wanted() {
    let data = index_book(None);
    let o = outcome(&data);
    no_loss(&o);
    assert_eq!(o.verdict, Verdict::Clean, "{}", o.report);
    assert_eq!(parsed(&o).book.toc.len(), 1);
    assert_eq!(
        list(&o.report, "Printed sections left out"),
        ["Index, page 2, 25 lines"]
    );

    let kept = convert(
        &data,
        &Request {
            keep_index: true,
            ..request()
        },
    )
    .unwrap();
    no_loss(&kept);
    assert!(
        kept.reasons
            .iter()
            .any(|r| r.contains("order was not checked, page 2")),
        "{:?}",
        kept.reasons
    );
    let p = parsed(&kept);
    assert_eq!(p.book.toc.len(), 2);
    assert_eq!(
        p.sections.iter().map(|s| s.blocks.len()).sum::<usize>(),
        1 + 6 + 1 + 24
    );
}

/// Four chapters and a contents page under `heading`; no outline.
fn with_contents(heading: &str) -> (Outcome, [&'static str; 4]) {
    let titles = [
        "A plain start",
        "The long middle",
        "More of the same",
        "How it ends",
    ];
    let mut c = Sheet::new();
    c.line(LEFT, heading).down(1.0);
    for (n, t) in titles.iter().enumerate() {
        c.put("C", 10.0, LEFT, c.y, t);
        c.line(480.0, &(n + 2).to_string());
    }
    c.down(2.0).prose(9000, 3);
    let mut sheets = vec![c];
    for (n, t) in titles.iter().enumerate() {
        let mut s = Sheet::new();
        // No larger than the text, and in the same font.
        s.line(LEFT, t).down(1.0).prose(1000 * n, 6);
        sheets.push(s);
    }
    let o = outcome(&pdf(&sheets, &Setup::default()));
    no_loss(&o);
    (o, titles)
}

#[test]
fn printed_contents_give_the_chapters() {
    let (o, titles) = with_contents("Contents");
    let toc: Vec<String> = parsed(&o)
        .book
        .toc
        .iter()
        .map(|t| t.title.clone())
        .collect();
    assert_eq!(toc, titles);
    assert_eq!(
        list(&o.report, "Printed sections left out"),
        ["Contents, page 1, 9 lines"]
    );
    assert!(list(&o.report, "Contents of the PDF").is_empty());

    let (o, _) = with_contents("What is in here");
    assert!(
        list(&o.report, "Contents of the PDF")[0].contains("without a heading (page 1)"),
        "{}",
        o.report
    );
}

#[test]
fn numbered_lists_keep_their_numbers() {
    let mut s = chapter("One", 0);
    s.down(1.0);
    let long = filler(600, 60, "a");
    s.line(LEFT, &format!("1. {long}"))
        .line(LEFT + 18.0, "and its second line.");
    s.line(LEFT, "2. Second entry.")
        .line(LEFT, "3. Third entry.");
    s.down(1.0)
        .para("7. is a number that starts no list.")
        .prose(2000, 2);
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    let b = blocks(&o);
    let items: Vec<&str> = b
        .iter()
        .filter(|x| x.0 == BlockKind::ListItem)
        .map(|x| x.1.as_str())
        .collect();
    assert_eq!(
        items,
        [
            format!("1. {long} and its second line.").as_str(),
            "2. Second entry.",
            "3. Third entry."
        ]
    );
    assert!(has(
        &b,
        BlockKind::Paragraph,
        "7. is a number that starts no list."
    ));
}

#[test]
fn headings_no_larger_than_the_text() {
    let mut s = chapter("One", 0);
    s.down(1.0);
    s.put("CB", 10.0, LEFT, s.y, "A bold heading");
    s.down(2.0).prose(2000, 2).down(1.0);
    s.line(LEFT, "IN CAPITALS").down(1.0).prose(3000, 2);
    let o = outcome(&pdf(&[s], &one_chapter()));
    no_loss(&o);
    let b = blocks(&o);
    assert!(
        has(&b, BlockKind::Heading, "A bold heading") && has(&b, BlockKind::Heading, "IN CAPITALS"),
        "{b:?}"
    );
}

#[test]
fn a_contents_title_that_is_not_printed_is_reported() {
    let setup = Setup {
        outline: vec![("Another name", 0)],
        ..Setup::default()
    };
    let o = outcome(&pdf(&[chapter("One", 0)], &setup));
    no_loss(&o);
    assert!(has(&blocks(&o), BlockKind::Heading, "One"));
    assert_eq!(
        list(&o.report, "Contents titles that are not printed"),
        ["page 1: “Another name”, printed: One"]
    );
}

#[test]
fn scans_and_passwords_are_refused() {
    let empty = vec![Sheet::new(), Sheet::new()];
    let o = outcome(&pdf(&empty, &Setup::default()));
    assert!(o.verdict == Verdict::Refused && o.epub.is_none());
    assert!(
        o.reasons[0].contains("OCR is not supported"),
        "{}",
        o.reasons[0]
    );

    // A scan with a text layer: the same pages are a book once their text is visible.
    let mut pages = vec![chapter("One", 0), chapter("Two", 500)];
    let visible = outcome(&pdf(&pages, &one_chapter()));
    assert_ne!(visible.verdict, Verdict::Refused, "{}", visible.report);
    for p in &mut pages {
        p.content.insert_str(0, "3 Tr\n");
    }
    let o = outcome(&pdf(&pages, &one_chapter()));
    assert!(o.verdict == Verdict::Refused && o.epub.is_none());
    assert!(
        o.reasons[0].contains(" 0 characters per page, 2 of 2 pages without text.")
            && o.reasons[0].contains("The invisible text layer behind the page pictures"),
        "{}",
        o.reasons[0]
    );

    let mut b = PdfBuilder::new();
    b.page("", b"", "");
    let enc = b.add("<</Filter/Standard/V 1/R 2/P -4/O<92fe0f4454ad4c9644693f33c07cb54f587dce1e2682fe9ecea6107a1ef630dd>/U<902d6c0d6b77adef97ca1c71e49308c613b917b2ad6ef711a0cb410737994360>>>");
    b.trailer = format!("/Encrypt {enc} 0 R/ID[<30313233343536373839616263646566><30313233343536373839616263646566>]");
    let o = outcome(&b.build());
    assert_eq!(o.verdict, Verdict::Refused);
    assert!(o.reasons[0].contains("password"), "{}", o.reasons[0]);
}

#[test]
fn a_broken_font_is_never_clean() {
    let clean = outcome(&pdf(&[chapter("One", 0)], &one_chapter()));
    assert_eq!(clean.verdict, Verdict::Clean, "{}", clean.report);
    let mut s = chapter("One", 0);
    s.put("Gone", 10.0, LEFT, 700.0, "This is never drawn");
    let o = outcome(&pdf(&[s], &one_chapter()));
    assert_eq!(o.verdict, Verdict::Check);
    assert!(
        o.reasons[0].contains("may be missing") && o.reasons[0].contains("page 1"),
        "{}",
        o.report
    );
}

#[test]
fn a_missing_title_and_author_need_a_look() {
    let setup = Setup {
        untitled: true,
        ..one_chapter()
    };
    let data = pdf(&[chapter("One", 0)], &setup);
    let o = outcome(&data);
    assert_eq!(
        o.reasons,
        [
            "The PDF names no title; the file name is used.",
            "The PDF names no author."
        ]
    );
    assert_eq!(parsed(&o).book.title, "book");
    let given = Request {
        title: Some("Given"),
        author: Some("Giver"),
        ..request()
    };
    let o = convert(&data, &given).unwrap();
    assert_eq!(o.verdict, Verdict::Clean);
    assert_eq!(parsed(&o).book.author.as_deref(), Some("Giver"));
}

/// One line per PDF under `PDF_EPUB_CORPUS`.
#[test]
#[ignore = "needs PDF_EPUB_CORPUS=<folder with PDFs>"]
fn corpus() {
    let dir = std::env::var("PDF_EPUB_CORPUS").expect("PDF_EPUB_CORPUS");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.retain(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")));
    files.sort();
    assert!(!files.is_empty(), "no PDF in PDF_EPUB_CORPUS");
    let words = std::fs::read_to_string("/usr/share/dict/words").ok();
    for f in files {
        let start = std::time::Instant::now();
        let given = Request {
            word_list: words.as_deref(),
            ..request()
        };
        let o = convert(&std::fs::read(&f).unwrap(), &given).unwrap();
        let s = o.stats;
        println!(
            "{}: {} chapters {} refs {} notes {} lost {} added {} moved {} guessed {} lower {} open {} {:.1} s",
            f.file_name().unwrap().to_string_lossy(),
            o.verdict, s.chapters, s.note_refs, s.notes, s.lost, s.added, s.moved, s.guessed, s.lower_starts, s.open_ends,
            start.elapsed().as_secs_f32()
        );
    }
}
