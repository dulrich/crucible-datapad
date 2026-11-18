use super::*;

fn kt(md: &str) -> Vec<(BlockKind, String, Option<u8>)> {
    to_blocks(md)
        .into_iter()
        .map(|b| (b.wire.kind, b.wire.text, b.wire.level))
        .collect()
}

#[test]
fn front_matter_dropped() {
    let md = "---\ntitle: X\nread: false\n---\n# Head\n\nBody line.\n";
    assert_eq!(
        kt(md),
        vec![
            (BlockKind::Heading, "Head".into(), Some(1)),
            (BlockKind::Paragraph, "Body line.".into(), None)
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
            (BlockKind::Heading, "Two".into(), Some(2)),
            (BlockKind::Paragraph, "first line second line".into(), None),
            (BlockKind::ListItem, "apple".into(), None),
            (BlockKind::ListItem, "pear".into(), None),
            (BlockKind::ListItem, "plum".into(), None),
            (BlockKind::ListItem, "one".into(), None),
            (BlockKind::ListItem, "two continued".into(), None),
            (BlockKind::Quote, "quoted more".into(), None),
            (BlockKind::Heading, "Six".into(), Some(6)),
        ]
    );
}

#[test]
fn code_fences_and_rules_dropped() {
    let md = "before\n\n```rust\n# not a heading\n- not a list\n```\n\n---\n\n~~~\nx\n~~~\nafter\n";
    assert_eq!(
        kt(md),
        vec![
            (BlockKind::Paragraph, "before".into(), None),
            (BlockKind::Paragraph, "after".into(), None)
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
fn image_only_paragraph_becomes_image_blocks() {
    let b = to_blocks("![pic](a.png)\n\n![[b.png]]\n");
    assert_eq!(b.len(), 2);
    assert_eq!(
        (b[0].kind, b[0].alt.as_deref()),
        (BlockKind::Image, Some("pic"))
    );
    assert_eq!(
        (b[1].kind, b[1].alt.as_deref()),
        (BlockKind::Image, Some("b"))
    );
}

#[test]
fn linked_image_becomes_image_block() {
    let b = to_blocks("[![](d/_attachments/x_MD5.png)](https://cdn.test/a,b)\n\ntext\n");
    assert_eq!(b.len(), 2);
    assert_eq!(
        (b[0].kind, b[0].alt.as_deref()),
        (BlockKind::Image, Some("x_MD5"))
    );
    assert_eq!(b[0].img.as_ref().unwrap().path, "d/_attachments/x_MD5.png");
    assert_eq!(
        (b[1].kind, b[1].text.as_str()),
        (BlockKind::Paragraph, "text")
    );
}

#[test]
fn comments_inline_and_multiline() {
    assert_eq!(
        kt("keep %% hidden %% this\n\n%% a\nmulti\nline %%\nafter\n"),
        vec![
            (BlockKind::Paragraph, "keep this".into(), None),
            (BlockKind::Paragraph, "after".into(), None)
        ]
    );
    assert_eq!(
        kt("before\n\n%% never closed\nsecret\n"),
        vec![(BlockKind::Paragraph, "before".into(), None)]
    );
}

fn cb(s: &str) -> (String, Vec<(u32, u32)>) {
    clean_inline_bold(s)
}

#[test]
fn bold_ranges_for_pairs() {
    assert_eq!(cb("**a**"), ("a".into(), vec![(0, 1)]));
    assert_eq!(cb("x __ab__ y"), ("x ab y".into(), vec![(2, 4)]));
    assert_eq!(cb("***a*** b"), ("a b".into(), vec![(0, 1)]));
    assert_eq!(cb("*a* _b_"), ("a b".into(), vec![]));
    assert_eq!(cb("**a"), ("**a".into(), vec![]));
    assert_eq!(cb("a **b"), ("a **b".into(), vec![]));
}

#[test]
fn bold_ranges_nested_and_merged() {
    assert_eq!(cb("**a *b* c**"), ("a b c".into(), vec![(0, 5)]));
    assert_eq!(cb("**a __b__ c** d"), ("a b c d".into(), vec![(0, 5)]));
    assert_eq!(cb("**a** **b**"), ("a b".into(), vec![(0, 1), (2, 3)]));
}

#[test]
fn bold_ranges_count_chars_not_bytes() {
    assert_eq!(cb("é😀 **é😀**"), ("é😀 é😀".into(), vec![(3, 5)]));
}

#[test]
fn bold_ranges_survive_later_cleaning() {
    // links, wikilinks, embeds and whitespace collapse all shift offsets
    let (t, r) = cb("  [[P|al]]   ![[e.png]]  [**x  y**](u)\t **z**  ");
    assert_eq!(t, "al x y z");
    assert_eq!(r, vec![(3, 6), (7, 8)]);
    let b = to_blocks("%% c %% a  **b** [[X|yy]] **c**\n");
    assert_eq!(
        (b[0].text.as_str(), b[0].bold.clone()),
        ("a b yy c", vec![(2, 3), (7, 8)])
    );
    let h = to_blocks("# H **b**\n");
    assert_eq!(h[0].bold, vec![(2, 3)]);
}

#[test]
fn italic_ranges_beside_bold() {
    let s = clean_inline_spans;
    assert_eq!(
        s("*a* _b_ c"),
        ("a b c".into(), vec![], vec![(0, 1), (2, 3)])
    );
    assert_eq!(s("***a*** b"), ("a b".into(), vec![(0, 1)], vec![(0, 1)]));
    assert_eq!(
        s("**a *b* c**"),
        ("a b c".into(), vec![(0, 5)], vec![(2, 3)])
    );
    assert_eq!(s("2*3*4 x"), ("2*3*4 x".into(), vec![], vec![]));
    let b = to_blocks("é *é😀* **x**\n");
    assert_eq!(
        (b[0].bold.clone(), b[0].italic.clone()),
        (vec![(5, 6)], vec![(2, 4)])
    );
}

#[test]
fn emphasis_stripped_without_mangling() {
    assert_eq!(
        clean_inline("**bold** __bold2__ *it* _it2_ ***both***"),
        "bold bold2 it it2 both"
    );
    assert_eq!(clean_inline("a **bold *nested* x** b"), "a bold nested x b");
    for keep in [
        "snake_case_words here",
        "2*3*4",
        "a * b",
        "a lone * star",
        "a lone _ under",
        "a * b * c",
        "end_ _start",
    ] {
        assert_eq!(clean_inline(keep), keep, "{keep}");
    }
}

#[test]
fn invisible_characters_stripped() {
    assert_eq!(
        kt("a\u{200B}b\u{FEFF}c\u{2060}d\u{034F}e\u{FE0F}f\u{200F}g\n"),
        vec![(BlockKind::Paragraph, "abcdefg".into(), None)]
    );
    assert_eq!(
        kt("x\u{00A0}y\u{2007}z\n"),
        vec![(BlockKind::Paragraph, "x y z".into(), None)]
    );
}

#[test]
fn callout_with_and_without_title() {
    let b = to_blocks("> [!tip]- Handy trick\n> body line\n> more\n\n> [!WARNING]\n> careful\n");
    assert_eq!(b[0].kind, BlockKind::Callout);
    assert_eq!(b[0].text, "Handy trick");
    assert_eq!(b[0].callout_type.as_deref(), Some("tip"));
    assert_eq!(
        (b[1].kind, b[1].text.as_str(), b[1].quoted),
        (BlockKind::Paragraph, "body line more", true)
    );
    assert_eq!(
        (b[2].text.as_str(), b[2].callout_type.as_deref()),
        ("Warning", Some("warning"))
    );
    assert!(b[3].quoted);
    let v = serde_json::to_value(&b[0].wire).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"kind":"callout","text":"Handy trick","level":null,"calloutType":"tip"})
    );
}

#[test]
fn callout_body_keeps_lists_and_nested_quotes() {
    let b = to_blocks("> [!note] Title\n> - one\n>   - two\n> > deep\n");
    let got: Vec<_> = b
        .iter()
        .map(|b| (b.kind, b.text.as_str(), b.level, b.quoted))
        .collect();
    assert_eq!(
        got,
        vec![
            (BlockKind::Callout, "Title", None, false),
            (BlockKind::ListItem, "one", None, true),
            (BlockKind::ListItem, "two", Some(1), true),
            (BlockKind::Quote, "deep", None, true),
        ]
    );
}

#[test]
fn plain_quote_is_not_a_callout() {
    assert_eq!(
        kt("> [not a callout] x\n"),
        vec![(BlockKind::Quote, "[not a callout] x".into(), None)]
    );
}

#[test]
fn nested_list_levels() {
    let md = "- a\n  - b\n    - c\n      - d\n        - e\n  - b2\n- a2\n\t- tab\n";
    let got: Vec<_> = to_blocks(md)
        .iter()
        .map(|b| (b.text.clone(), b.level))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a".into(), None),
            ("b".into(), Some(1)),
            ("c".into(), Some(2)),
            ("d".into(), Some(3)),
            ("e".into(), Some(3)),
            ("b2".into(), Some(1)),
            ("a2".into(), None),
            ("tab".into(), Some(1)),
        ]
    );
}

#[test]
fn image_splits_paragraph_both_syntaxes() {
    let b = to_blocks(
        "before ![the *alt*](pics/a%20b.png \"title\") mid ![[c.JPG|cap]] after ![[d.png|300]]\n",
    );
    let got: Vec<_> = b
        .iter()
        .map(|b| (b.kind, b.text.as_str(), b.alt.as_deref()))
        .collect();
    assert_eq!(
        got,
        vec![
            (BlockKind::Paragraph, "before", None),
            (BlockKind::Image, "", Some("the alt")),
            (BlockKind::Paragraph, "mid", None),
            (BlockKind::Image, "", Some("cap")),
            (BlockKind::Paragraph, "after", None),
            (BlockKind::Image, "", Some("d")),
        ]
    );
    assert_eq!(
        b[1].img,
        Some(ImgRef {
            path: "pics/a b.png".into(),
            wiki: false
        })
    );
    assert_eq!(
        b[3].img,
        Some(ImgRef {
            path: "c.JPG".into(),
            wiki: true
        })
    );
    let v = serde_json::to_value(&b[1].wire).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"kind":"image","level":null,"src":null,"alt":"the alt"})
    );
}

#[test]
fn remote_and_non_image_embeds() {
    let b = to_blocks(
        "![r](https://x.test/p.png)\n\nsee ![[note]] and [l](a.png) and ![x](doc.pdf) end\n",
    );
    assert_eq!(b[0].kind, BlockKind::Image);
    assert_eq!(b[0].src, None);
    assert_eq!(b[0].img, None);
    assert_eq!(b.len(), 2);
    assert_eq!(b[1].text, "see and l and end");
}

#[test]
fn hash_without_space_is_paragraph() {
    assert_eq!(
        kt("#tag line\n"),
        vec![(BlockKind::Paragraph, "#tag line".into(), None)]
    );
}
