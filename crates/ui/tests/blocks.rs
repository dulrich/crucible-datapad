mod common;

use common::{dims, reading_item};
use feeds::models::{Block, BlockKind};
use ui::{parse_pgm, BarNav, Fonts, Gray, ItemLayout, Orientation};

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

/// The device reader keeps its narrow acceptance set on the shared tokenizer: no comments, and a
/// short raster is rejected.
#[test]
fn parse_pgm_shared_tokenizer_verdicts() {
    let mut short = b"P5 2 2 255\n".to_vec();
    short.push(0);
    let cases: [(&[u8], _); 4] = [
        (b"P5\n# c\n2 1\n255\n\x01\x02", None),
        (&short, None),
        (b"P5\x0c2 1 255\n\x01\x02", None),
        (b"P5\n2 1\n255\n\x01\x02", Some((2, 1, 2))),
    ];
    for (b, want) in cases {
        let got = parse_pgm(b).map(|(w, h, px)| (w, h, px.len()));
        assert_eq!(got, want, "{b:?}");
    }
}

/// Rows of the page body whose 600 centred pixels are all `v`.
fn solid_rows(f: &ui::Frame, v: u8, w: u32) -> usize {
    let s = &f.surface;
    let x0 = (s.width() - w) / 2;
    (30..1374)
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
    let sizes = dims(&look);
    let mut moved = false;
    for n in 1..40 {
        let mut it = common::image_item(Some("item-0/img/0.pgm"), 600, 300, "x");
        let para = it.blocks[0].clone();
        for _ in 0..n {
            it.blocks.insert(0, para.clone());
        }
        let pages = ItemLayout::new(&f, &it, P, 1, &sizes)
            .page_frame(&f, 0, &BarNav::default(), None, &look)
            .pages;
        let per_page: Vec<usize> = (0..pages)
            .map(|p| {
                solid_rows(
                    &ItemLayout::new(&f, &it, P, 1, &sizes).page_frame(
                        &f,
                        p,
                        &BarNav::default(),
                        None,
                        &look,
                    ),
                    0x77,
                    600,
                )
            })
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
    let want = reading_item(&f, &it, 0, P).surface.data().to_vec();
    let small = [0x77u8; 10 * 10];
    let wrong = |_: &str| {
        Some(Gray {
            w: 10,
            h: 10,
            data: &small[..],
        })
    };
    let wrong_sizes = dims(&wrong);
    let a = ItemLayout::new(&f, &it, P, 1, &wrong_sizes).page_frame(
        &f,
        0,
        &BarNav::default(),
        None,
        &|_| None,
    );
    assert_eq!(a.surface.data(), &want[..], "wrong size == no buffer");
    let short = [0x77u8; 10];
    let trunc = |_: &str| {
        Some(Gray {
            w: 600,
            h: 300,
            data: &short[..],
        })
    };
    let trunc_sizes = dims(&trunc);
    let b = ItemLayout::new(&f, &it, P, 1, &trunc_sizes).page_frame(
        &f,
        0,
        &BarNav::default(),
        None,
        &|_| None,
    );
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
    let sizes = dims(&look);
    let c = ItemLayout::new(&f, &null, P, 1, &sizes).page_frame(
        &f,
        0,
        &BarNav::default(),
        None,
        &|_| None,
    );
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
    let sizes = dims(&look);
    let it = common::image_item(Some("item-0/img/0.pgm"), 900, 1500, "tall");
    let fr =
        ItemLayout::new(&f, &it, P, 1, &sizes).page_frame(&f, 1, &BarNav::default(), None, &look);
    let pages = fr.pages;
    assert!(pages >= 2);
    assert!(solid_rows(&fr, 0x77, 600) <= 1344, "clipped to the body");
    let mut deep = common::nested_list_item();
    deep.blocks.push(Block {
        kind: BlockKind::ListItem,
        text: "level 200".into(),
        level: Some(200),
        ..Block::default()
    });
    let _ = reading_item(&f, &deep, 0, P);
}

#[test]
fn cached_layout_pages_equal_fresh_renders_both_orientations() {
    let f = Fonts::embedded();
    let it = common::item("long", 30);
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let layout = ItemLayout::new(&f, &it, o, 1, &|_| None);
        let pages = layout.page_count();
        assert!(pages > 1, "{o:?} multi-page");
        for p in 0..pages + 1 {
            let (a, b) = (
                layout.page_frame(&f, p, &BarNav::default(), None, &|_| None),
                reading_item(&f, &it, p, o),
            );
            assert_eq!(a.surface.data(), b.surface.data(), "{o:?} page {p}");
            assert_eq!((a.pages, a.targets), (pages, b.targets), "{o:?} page {p}");
        }
    }
}
