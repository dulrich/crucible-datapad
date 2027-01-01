//! The text comparison alone: a document against EPUBs that differ from it on purpose.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/text.rs"]
mod text;

use pdf_epub::compare::{compare, Claims, Comparison, Declared};
use pdf_epub::{epub, pdf as reader, Block, Book, Chapter, Document, Span};
use text::{filler, pdf, Setup, Sheet, COLUMNS, LEFT};

/// Ten lines over two pages; the fourth and the eighth are the same.
fn lines() -> Vec<String> {
    (0..10)
        .map(|n| filler(if n == 7 { 120 } else { 40 * n }, COLUMNS, "."))
        .collect()
}

fn document() -> Document {
    let l = lines();
    let sheets: Vec<Sheet> = l
        .chunks(5)
        .map(|c| {
            let mut s = Sheet::new();
            c.iter().for_each(|t| {
                s.line(LEFT, t);
            });
            s
        })
        .collect();
    reader::read(&reader::open(pdf(&sheets, &Setup::default())).unwrap())
}

fn against(paragraphs: &[String], claims: &Claims) -> Comparison {
    let para = |t: &String| {
        Block::Paragraph(vec![Span {
            text: t.clone(),
            ..Span::default()
        }])
    };
    let book = Book {
        title: "T".into(),
        language: "en".into(),
        identifier: "x".into(),
        chapters: vec![Chapter {
            blocks: paragraphs.iter().map(para).collect(),
            ..Chapter::default()
        }],
        ..Book::default()
    };
    compare(&document(), &epub::write(&book).unwrap(), claims).unwrap()
}

fn letters(t: &str) -> usize {
    t.chars().filter(|c| c.is_alphanumeric()).count()
}

fn counts(c: &Comparison) -> (usize, usize, usize) {
    (c.lost.len(), c.added.len(), c.moved.len())
}

#[test]
fn an_untouched_book_has_no_differences() {
    let c = against(&lines(), &Claims::default());
    assert_eq!(counts(&c), (0, 0, 0), "{c:?}");
    assert!(c.marks.is_empty() && c.hidden.is_empty());
}

#[test]
fn a_lost_sentence_is_found() {
    let mut l = lines();
    let gone = l.remove(6);
    let c = against(&l, &Claims::default());
    assert_eq!(counts(&c), (1, 0, 0), "{c:?}");
    assert_eq!((c.lost[0].page, c.lost[0].letters), (1, letters(&gone)));
}

#[test]
fn one_of_two_equal_paragraphs_is_found() {
    for n in [3, 7] {
        let mut l = lines();
        let gone = l.remove(n);
        let c = against(&l, &Claims::default());
        assert_eq!(
            c.lost.iter().map(|s| s.letters).sum::<usize>(),
            letters(&gone),
            "{c:?}"
        );
        assert!(c.added.is_empty());
    }
}

#[test]
fn a_paragraph_converted_twice_is_an_addition() {
    let mut l = lines();
    l.insert(6, l[5].clone());
    let c = against(&l, &Claims::default());
    assert_eq!(counts(&c), (0, 1, 0), "{c:?}");
    assert_eq!(c.added[0].letters, letters(&l[5]));
}

#[test]
fn swapped_paragraphs_are_moved() {
    let mut l = lines();
    l.swap(1, 2);
    let c = against(&l, &Claims::default());
    assert_eq!(counts(&c), (0, 0, 1), "{c:?}");
}

#[test]
fn a_declaration_hides_only_its_own_text() {
    let mut l = lines();
    let gone = l.remove(6);
    let claim = |page: usize, text: &str| Claims {
        removed: vec![Declared {
            first: page,
            last: page,
            text: text.to_owned(),
        }],
        ..Claims::default()
    };
    assert_eq!(counts(&against(&l, &claim(1, &gone))), (0, 0, 0));
    // Wrong page, other text, part of the text.
    assert_eq!(against(&l, &claim(0, &gone)).lost.len(), 1);
    assert_eq!(
        against(&l, &claim(1, "something else")).lost[0].letters,
        letters(&gone)
    );
    let (half, rest) = gone.split_at(30);
    let c = against(&l, &claim(1, half));
    assert_eq!(
        c.lost.iter().map(|s| s.letters).sum::<usize>(),
        letters(rest),
        "{c:?}"
    );
    // Two losses, declared once.
    let mut twice = lines();
    let same = twice.remove(7);
    twice.remove(3);
    let c = against(&twice, &claim(1, &same));
    assert_eq!(
        c.lost.iter().map(|s| s.letters).sum::<usize>(),
        letters(&same),
        "{c:?}"
    );
}

#[test]
fn lost_marks_are_counted() {
    let mut l = lines();
    l[6] = l[6].replace('.', "");
    let c = against(&l, &Claims::default());
    assert_eq!(c.marks, [(1, "sentence marks", 1)]);
}
