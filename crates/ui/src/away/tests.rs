use super::*;

fn q(t: &str) -> Quote {
    Quote {
        text: t.into(),
        who: "w".into(),
        source: None,
        ..Quote::default()
    }
}

const A: QuoteSize = QuoteSize::A;
const FADE: i32 = STYLE_A.fade;
const SIZES: [QuoteSize; 3] = QuoteSize::ALL;
const ORIENTS: [Orientation; 2] = [Orientation::Portrait, Orientation::Landscape];

#[test]
fn quote_fits_rejects_long_and_accepts_short_in_both_orientations() {
    let f = Fonts::embedded();
    let long = q(&"lorem ipsum dolor ".repeat(84));
    let short = q("Two short lines of a quote that wraps once or twice at most here.");
    for o in ORIENTS {
        for z in SIZES {
            assert!(!quote_fits(&f, o, z, &long), "{o:?} {z:?}");
            assert!(quote_fits(&f, o, z, &short), "{o:?} {z:?}");
            assert!(!quote_fits(&f, o, z, &q("  ")), "blank never fits");
        }
    }
}

/// A quote that wraps to exactly `n` lines at width `tw` and size `z`.
fn quote_of_lines(f: &Fonts, z: QuoteSize, tw: i32, n: usize, src: bool) -> Quote {
    let mut text = String::new();
    let mut got = 0;
    while got < n {
        text.push_str("measure ");
        got = f.wrap(Weight::Medium, text.trim(), z.style().px, tw).len();
    }
    assert_eq!(got, n, "word steps are small enough to land on {n} lines");
    Quote {
        text,
        who: "w".into(),
        source: src.then(|| "Source".into()),
        ..Quote::default()
    }
}

#[test]
fn caps_derive_from_the_box_height_not_a_fixed_count() {
    // The plain screen takes more than the old 10 / 7, and the over-image block fewer than
    // plain; B and C take at least as many as A.
    for o in ORIENTS {
        for src in [false, true] {
            let plain = |z| quote_line_cap(o, &QuoteBox::Plain, z, src).unwrap();
            let img = |z| quote_line_cap(o, &QuoteBox::Implicit, z, src).unwrap();
            let old = if o == Orientation::Portrait { 10 } else { 7 };
            assert!(plain(A) > old, "{o:?} src {src}");
            assert!(img(A) <= plain(A), "{o:?}");
            assert!(plain(QuoteSize::B) >= plain(A) && plain(QuoteSize::C) >= plain(QuoteSize::B));
            eprintln!(
                "caps {o:?} src {src}: plain A/B/C {}/{}/{}, implicit-over-image {}/{}/{}",
                plain(A),
                plain(QuoteSize::B),
                plain(QuoteSize::C),
                img(A),
                img(QuoteSize::B),
                img(QuoteSize::C)
            );
        }
    }
}

/// The exact-fit boundary, with and without a source line: a quote of the capped line count is
/// accepted and drawn whole with its ink inside the envelope, one more line is refused.
#[test]
fn exact_fit_boundary_plain_and_over_image() {
    let f = Fonts::embedded();
    for o in ORIENTS {
        let (w, h) = size(o);
        for z in SIZES {
            for src in [false, true] {
                for (qbox, over) in [(QuoteBox::Plain, false), (QuoteBox::Implicit, true)] {
                    let g = geometry(o, &qbox, z, src).unwrap();
                    let fit = quote_of_lines(&f, z, g.tw, g.lines, src);
                    let over_q = quote_of_lines(&f, z, g.tw, g.lines + 1, src);
                    assert!(
                        quote_fits_in(&f, o, &qbox, z, &fit),
                        "{o:?} {z:?} {src} {over}"
                    );
                    assert!(
                        !quote_fits_in(&f, o, &qbox, z, &over_q),
                        "{o:?} {z:?} {src} {over}"
                    );
                    // Draw it (on a flat grey image when over an image) and measure the ink.
                    let image = over.then(|| {
                        let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
                        img.resize(img.len() + (w * h) as usize, 0x80);
                        img
                    });
                    let c = AwayContent {
                        image,
                        quote: Some(fit.clone()),
                        quote_box: qbox,
                        size: z,
                    };
                    let fr = away_with(&f, o, "14:05", &c);
                    let whole = fonts_lines(&f, z, g.tw, &fit);
                    assert_eq!(whole, g.lines);
                    let bg = if over { 0x80 } else { 0xFF };
                    // The quote column: centred, away from the chip text's rows.
                    let rows: Vec<u32> = (0..h)
                        .filter(|&y| (0..w).any(|x| fr.surface.pixel(x, y) != Some(bg)))
                        .collect();
                    let first = *rows.first().unwrap() as i32;
                    let last_quote_ink = if over {
                        // Over an image the chip sits below the envelope; the fade box
                        // starts above the first ink row.
                        rows.iter()
                            .copied()
                            .filter(|&y| (y as i32) < h as i32 - CHIP_FOOTPRINT)
                            .max()
                            .unwrap() as i32
                    } else {
                        // On the plain frame the "Left at" line is the last ink; the quote
                        // ends before its top (baseline hi - 60, ink rises LEFT_ASC).
                        let cut = h as i32 - 60 - LEFT_ASC;
                        rows.iter()
                            .copied()
                            .filter(|&y| (y as i32) < cut)
                            .max()
                            .unwrap() as i32
                    };
                    if over {
                        assert!(first >= 0);
                        assert!(
                            last_quote_ink <= g.bot_max + z.style().edge(),
                            "{o:?} {z:?} {src}: ink {last_quote_ink} past {}",
                            g.bot_max
                        );
                    } else {
                        assert!(first >= PLAIN_TOP, "{o:?} {z:?} {src}: top ink {first}");
                        assert!(
                            last_quote_ink <= g.bot_max,
                            "{o:?} {z:?} {src}: ink {last_quote_ink} past {}",
                            g.bot_max
                        );
                        assert!(
                            last_quote_ink < h as i32 - 60 - LEFT_ASC - PLAIN_CLEAR + 1,
                            "clear of the Left at line"
                        );
                    }
                }
            }
        }
    }
}

fn fonts_lines(f: &Fonts, z: QuoteSize, tw: i32, q: &Quote) -> usize {
    f.wrap(Weight::Medium, q.text.trim(), z.style().px, tw)
        .len()
}

/// Whatever `quote_fits_in` accepts is drawn whole: no ellipsis, at every size and in both
/// orientations, for every box kind.
#[test]
fn accepted_quotes_are_drawn_whole_without_ellipsis() {
    let f = Fonts::embedded();
    let boxes = [
        QuoteBox::Plain,
        QuoteBox::Implicit,
        QuoteBox::Region(BOTTOM_BAND),
        QuoteBox::Region(TOP_BAND),
    ];
    for o in ORIENTS {
        for z in SIZES {
            for b in boxes {
                let Some(cap) = quote_line_cap(o, &b, z, false) else {
                    continue;
                };
                let g = geometry(o, &b, z, false).unwrap();
                let fit = quote_of_lines(&f, z, g.tw, cap, false);
                assert!(quote_fits_in(&f, o, &b, z, &fit), "{o:?} {z:?} {b:?}");
                // The draw wraps to the same line count and never ellipsizes: every wrapped
                // line is within the limit, so no truncation branch runs.
                assert!(fonts_lines(&f, z, g.tw, &fit) <= g.lines);
            }
        }
    }
}

/// The Ashe near-miss (docs/spikes/quote-rotation/font-candidates.md) was refused by the old
/// landscape cap of 7; the plain landscape screen takes it, with its source line, at every size.
#[test]
fn ashe_near_miss_fits_landscape_plain() {
    let f = Fonts::embedded();
    let mut ashe = q("Most people resist change, even when it promises to be for the better. But change will come, and if you acknowledge this simple but indisputable fact of life, and understand that you must adjust to all change, then you will have a head start.");
    ashe.source = Some("Days of Grace: A Memoir".into());
    let o = Orientation::Landscape;
    for z in SIZES {
        let g = geometry(o, &QuoteBox::Plain, z, true).unwrap();
        let n = fonts_lines(&f, z, g.tw, &ashe);
        eprintln!("ashe {z:?}: {n} lines, plain cap {}", g.lines);
        assert!(quote_fits_in(&f, o, &QuoteBox::Plain, z, &ashe), "{z:?}");
    }
    assert!(
        fonts_lines(
            &f,
            A,
            geometry(o, &QuoteBox::Plain, A, true).unwrap().tw,
            &ashe
        ) > 7
    );
}

/// The chip side of a region is chosen from size A's geometry for every size, so a size with
/// smaller pads never flips it (landscape y 38..1000 ties at A and would prefer the top at C).
#[test]
fn chip_side_is_chosen_from_size_a() {
    let r = Region {
        x0: 100,
        y0: 38,
        x1: 900,
        y1: 1000,
        weight: 1,
    };
    let o = Orientation::Landscape;
    let (side_a, rect_a) = region_usable(o, &r, A).unwrap();
    for z in SIZES {
        let (side, rect) = region_usable(o, &r, z).unwrap();
        assert_eq!(side, side_a, "{z:?}");
        assert!(
            rect.1 <= rect_a.1 && rect.3 >= rect_a.3,
            "{z:?} only enlarges"
        );
    }
    // The flip a per-size choice would make: C alone prefers the top here.
    let c = QuoteSize::C.style();
    let band = CHIP_FOOTPRINT + c.edge();
    let (_, h) = size(o);
    let (y0, y1) = (38 * h as i32 / 1000, 1000 * h as i32 / 1000);
    let top = (y1 - c.pad).min(h as i32 - c.edge()) - (y0 + c.pad).max(band);
    let bottom = (y1 - c.pad).min(h as i32 - band) - (y0 + c.pad).max(c.edge());
    assert!(
        top > bottom,
        "the fixture is a real flip case: {top} vs {bottom}"
    );
}

#[test]
fn quote_fits_is_per_orientation() {
    let f = Fonts::embedded();
    let ptw = geometry(Orientation::Portrait, &QuoteBox::Plain, A, false)
        .unwrap()
        .tw;
    let lg = geometry(Orientation::Landscape, &QuoteBox::Plain, A, false).unwrap();
    // One line over the landscape plain cap is refused there; portrait is taller, so it
    // takes at least as many lines.
    let quote = quote_of_lines(&f, A, lg.tw, lg.lines + 1, false);
    assert!(!quote_fits_in(
        &f,
        Orientation::Landscape,
        &QuoteBox::Plain,
        A,
        &quote
    ));
    let pcap = quote_line_cap(Orientation::Portrait, &QuoteBox::Plain, A, false).unwrap();
    assert!(pcap > lg.lines);
    assert_eq!(
        quote_fits_in(&f, Orientation::Portrait, &QuoteBox::Plain, A, &quote),
        f.wrap(Weight::Medium, quote.text.trim(), A.style().px, ptw)
            .len()
            <= pcap
    );
}

const TOP_BAND: Region = Region {
    x0: 0,
    y0: 0,
    x1: 1000,
    y1: 250,
    weight: 1,
};
const BOTTOM_BAND: Region = Region {
    x0: 0,
    y0: 750,
    x1: 1000,
    y1: 1000,
    weight: 1,
};

#[test]
fn regions_are_stricter_than_the_implicit_box_and_uncapped() {
    let f = Fonts::embedded();
    let mid = q("Seven words are plenty for a short quote here.");
    let long = q(&"lorem ipsum dolor ".repeat(20));
    for o in ORIENTS {
        for z in SIZES {
            for qu in [&mid, &long, &q("  ")] {
                assert_eq!(
                    quote_fits_in(&f, o, &QuoteBox::Implicit, z, qu),
                    quote_fits(&f, o, z, qu)
                );
                // The whole-screen block is never tighter than the plain one.
                assert!(
                    !quote_fits_in(&f, o, &QuoteBox::Implicit, z, qu)
                        || quote_fits_in(&f, o, &QuoteBox::Plain, z, qu)
                );
            }
            // A region keeps its usable-rect height: a tall one takes more than the old
            // 10 / 7 cap.
            let old = if o == Orientation::Portrait { 10 } else { 7 };
            let tall = Region {
                x0: 0,
                y0: 0,
                x1: 1000,
                y1: 1000,
                weight: 1,
            };
            let big = quote_line_cap(o, &QuoteBox::Region(tall), z, false).unwrap();
            assert!(big > old, "{o:?} {z:?}: {big}");
            let thin = Region {
                x0: 0,
                y0: 0,
                x1: 100,
                y1: 1000,
                weight: 1,
            };
            assert!(!quote_fits_in(&f, o, &QuoteBox::Region(thin), z, &mid));
            let bad = Region { x1: 0, ..thin };
            assert!(!quote_fits_in(&f, o, &QuoteBox::Region(bad), z, &mid));
            // A source line costs room.
            let no_src = quote_line_cap(o, &QuoteBox::Region(TOP_BAND), z, false);
            let src = quote_line_cap(o, &QuoteBox::Region(TOP_BAND), z, true);
            assert!(src.is_none_or(|n| n <= no_src.unwrap_or(0)));
        }
    }
}

/// Rows (inclusive span) holding pixels that differ from the flat 0x80 image, restricted to
/// columns `xs`, over rows `ys`.
fn ink_span(fr: &Frame, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> Option<(u32, u32)> {
    let rows: Vec<u32> = ys
        .filter(|&y| xs.clone().any(|x| fr.surface.pixel(x, y) != Some(0x80)))
        .collect();
    Some((*rows.first()?, *rows.last()?))
}

#[test]
fn region_quote_ink_stays_in_its_region_and_the_chip_moves_away() {
    let f = Fonts::embedded();
    let reg = |y0, y1| Region {
        x0: 100,
        y0,
        x1: 900,
        y1,
        weight: 1,
    };
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let (w, h) = size(o);
        let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
        img.resize(img.len() + (w * h) as usize, 0x80);
        // (region, expected chip side)
        let cases = [
            (reg(0, 250), ChipSide::Bottom),
            (reg(375, 625), ChipSide::Bottom),
            (reg(750, 1000), ChipSide::Top),
        ];
        for (z, (r, side)) in SIZES.into_iter().flat_map(|z| cases.map(|c| (z, c))) {
            let c = AwayContent {
                image: Some(img.clone()),
                quote: Some(q("A quote.")),
                quote_box: QuoteBox::Region(r),
                size: z,
            };
            assert!(quote_fits_in(
                &f,
                o,
                &c.quote_box,
                c.size,
                c.quote.as_ref().unwrap()
            ));
            let (s, _) = region_usable(o, &r, z).unwrap();
            assert_eq!(s, side, "{o:?} {z:?} {r:?}");
            let fr = away_with(&f, o, "14:05", &c);
            let (_, y0, _, y1) = region_px(o, &r).unwrap();
            // The chip band on its side, plus the opposite side's pad band, hold no quote
            // ink or fade: look only between the chip's fade edge and the far screen pad.
            let (lo, hi) = match side {
                ChipSide::Top => (CHIP_FOOTPRINT as u32, h),
                ChipSide::Bottom => (0, h - CHIP_FOOTPRINT as u32),
            };
            let (a, b) = ink_span(&fr, w / 2 - 100..w / 2 + 100, lo..hi).unwrap();
            assert!(
                a as i32 >= y0 - FADE && b as i32 <= y1 + FADE,
                "{o:?} {r:?}: ink {a}..{b} outside region {y0}..{y1}"
            );
            // The chip's opaque corner is on its own edge (white on the grey image).
            let corner = match side {
                ChipSide::Top => 40 + 28,
                ChipSide::Bottom => h - 40 - 56 + 28,
            };
            let cw = f.measure(Weight::Regular, "Left at 14:05", 32.0) + 48;
            let cx = (w as i32 - cw) / 2;
            assert_eq!(
                fr.surface.pixel(cx as u32 + 10, corner),
                Some(255),
                "{o:?} {r:?}: chip on its side"
            );
        }
    }
}

#[test]
fn column_quote_stays_in_its_column_and_a_thin_region_drops_it() {
    let f = Fonts::embedded();
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let (w, h) = size(o);
        let mut img = format!("P5\n{w} {h}\n255\n").into_bytes();
        img.resize(img.len() + (w * h) as usize, 0x80);
        let col = Region {
            x0: 0,
            y0: 300,
            x1: 400,
            y1: 700,
            weight: 1,
        };
        let c = AwayContent {
            image: Some(img.clone()),
            quote: Some(q("A quote.")),
            quote_box: QuoteBox::Region(col),
            ..AwayContent::default()
        };
        let fr = away_with(&f, o, "14:05", &c);
        let (_, _, rx1, _) = region_px(o, &col).unwrap();
        let right_clean = (rx1 as u32 + FADE as u32..w).all(|x| {
            (CHIP_BAND as u32..h - CHIP_BAND as u32).all(|y| fr.surface.pixel(x, y) == Some(0x80))
        });
        assert!(right_clean, "{o:?}: column ink stays in the column");
        // A quote that fits no line of its box is dropped, not drawn.
        let thin = Region { x1: 100, ..col };
        let c = AwayContent {
            quote_box: QuoteBox::Region(thin),
            ..c
        };
        let plain = away_with(
            &f,
            o,
            "14:05",
            &AwayContent {
                quote: None,
                ..c.clone()
            },
        );
        assert_eq!(
            away_with(&f, o, "14:05", &c).surface.data(),
            plain.surface.data()
        );
    }
}

/// An image that is missing, unreadable or the wrong size leaves the quote on the plain frame, or the plain frame alone.
#[test]
fn an_invalid_image_falls_back_to_the_plain_box() {
    let f = Fonts::embedded();
    for o in ORIENTS {
        let draw = |image: Option<&[u8]>, quote: Option<Quote>, quote_box| {
            let c = AwayContent {
                image: image.map(<[u8]>::to_vec),
                quote,
                quote_box,
                size: A,
            };
            away_with(&f, o, "14:05", &c).surface.data().to_vec()
        };
        let plain = draw(None, Some(q("A quote.")), QuoteBox::Plain);
        let none = away(&f, o, "14:05").surface.data().to_vec();
        assert_ne!(plain, none);
        for image in [None, Some(&b"junk"[..]), Some(&b"P5\n1 1\n255\n\0"[..])] {
            assert!(draw(image, Some(q("A quote.")), QuoteBox::Implicit) == plain);
            assert!(draw(image, None, QuoteBox::Implicit) == none);
        }
    }
}

#[test]
fn fade_ramps_from_edge_to_opaque() {
    let v = fade_box(10, 10, 4);
    assert!(v[0] < 100, "corner is nearly clear");
    assert!(v[4 * 10 + 4] == 255, "inside the band is opaque");
    assert!(v[5] < v[10 + 5] && v[10 + 5] < v[2 * 10 + 5]);
}
