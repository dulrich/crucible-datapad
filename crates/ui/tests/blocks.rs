mod common;

use feeds::models::{Block, BlockKind};
use ui::{parse_pgm, reading_item, reading_item_with, Fonts, Gray, Orientation};

const P: Orientation = Orientation::Portrait;

fn pgm(w: u32, h: u32, maxval: &str, body: usize) -> Vec<u8> {
    let mut v = format!("P5\n{w} {h}\n{maxval}\n").into_bytes();
    v.extend(std::iter::repeat_n(0x11u8, body));
    v
}

#[test]
fn parse_pgm_good_header() {
    let b = pgm(3, 2, "255", 6);
    let (w, h, px) = parse_pgm(&b).unwrap();
    assert_eq!((w, h, px.len()), (3, 2, 6));
    // Trailing bytes beyond w*h are ignored.
    assert_eq!(parse_pgm(&pgm(3, 2, "255", 9)).unwrap().2.len(), 6);
}

#[test]
fn parse_pgm_rejects_bad_input() {
    let mut bad = pgm(3, 2, "255", 6);
    bad[1] = b'6';
    assert_eq!(parse_pgm(&bad), None, "bad magic");
    assert_eq!(parse_pgm(&pgm(3, 2, "255", 5)), None, "short body");
    assert_eq!(parse_pgm(&pgm(3, 2, "65535", 12)), None, "16-bit maxval");
    assert_eq!(parse_pgm(&pgm(0, 2, "255", 0)), None, "zero width");
    assert_eq!(parse_pgm(b""), None);
    assert_eq!(parse_pgm(b"P5\n3 2\n255"), None, "no separator and no body");
}

/// Rows of the page body whose 600 centred pixels are all `v`.
fn solid_rows(f: &ui::Frame, v: u8, w: u32) -> usize {
    let s = &f.surface;
    let x0 = (s.width() - w) / 2;
    (170..1340)
        .filter(|&y| (x0..x0 + w).all(|x| s.pixel(x, y) == Some(v)))
        .count()
}

#[test]
fn image_never_splits_across_pages() {
    let f = Fonts::embedded();
    let buf = vec![0x77u8; 600 * 300];
    let look = |_: &str| {
        Some(Gray {
            w: 600,
            h: 300,
            data: &buf[..],
        })
    };
    let mut moved = false;
    for n in 1..40 {
        let mut it = common::image_item(Some("item-0/img/0.pgm"), 600, 300, "x");
        let para = it.blocks[0].clone();
        for _ in 0..n {
            it.blocks.insert(0, para.clone());
        }
        let (_, pages) = reading_item_with(&f, &it, 0, P, false, &look);
        let per_page: Vec<usize> = (0..pages)
            .map(|p| solid_rows(&reading_item_with(&f, &it, p, P, false, &look).0, 0x77, 600))
            .collect();
        assert!(
            per_page.iter().all(|&r| r == 0 || r == 300),
            "n={n}: split image rows {per_page:?}"
        );
        assert_eq!(
            per_page.iter().sum::<usize>(),
            300,
            "n={n}: image drawn once"
        );
        moved |= per_page[0] == 0;
    }
    assert!(moved, "some fixture must push the image to a later page");
}

#[test]
fn mismatched_or_missing_buffer_draws_placeholder() {
    let f = Fonts::embedded();
    let it = common::image_item(Some("item-0/img/0.pgm"), 600, 300, "alt text");
    let want = reading_item(&f, &it, 0, P).0.surface.data().to_vec();
    let small = [0x77u8; 10 * 10];
    let wrong = |_: &str| {
        Some(Gray {
            w: 10,
            h: 10,
            data: &small[..],
        })
    };
    let a = reading_item_with(&f, &it, 0, P, false, &wrong).0;
    assert_eq!(a.surface.data(), &want[..], "wrong size == no buffer");
    let short = [0x77u8; 10];
    let trunc = |_: &str| {
        Some(Gray {
            w: 600,
            h: 300,
            data: &short[..],
        })
    };
    let b = reading_item_with(&f, &it, 0, P, false, &trunc).0;
    assert_eq!(b.surface.data(), &want[..], "short data == no buffer");
    // src null never consults the lookup.
    let null = common::image_item(None, 600, 300, "alt text");
    let ok = vec![0x77u8; 600 * 300];
    let look = |_: &str| {
        Some(Gray {
            w: 600,
            h: 300,
            data: &ok[..],
        })
    };
    let c = reading_item_with(&f, &null, 0, P, false, &look).0;
    assert_eq!(solid_rows(&c, 0x77, 600), 0);
}

#[test]
fn oversized_image_and_deep_levels_do_not_panic() {
    let f = Fonts::embedded();
    let buf = vec![0x77u8; 900 * 1500];
    let look = |_: &str| {
        Some(Gray {
            w: 900,
            h: 1500,
            data: &buf[..],
        })
    };
    let it = common::image_item(Some("item-0/img/0.pgm"), 900, 1500, "tall");
    let (fr, pages) = reading_item_with(&f, &it, 1, P, false, &look);
    assert!(pages >= 2);
    assert!(solid_rows(&fr, 0x77, 600) <= 1170, "clipped to the body");
    let mut deep = common::nested_list_item();
    deep.blocks.push(Block {
        kind: BlockKind::ListItem,
        text: "level 200".into(),
        level: Some(200),
        ..Block::default()
    });
    let _ = reading_item(&f, &deep, 0, P);
}
