use super::*;
use crate::away::test_support::{entry, qs, quote, s321, tmp, two_set_index};
use crate::away::K_AWAY_REVS;
use crate::state::MixedShare;
use feeds::models::Quote;
use std::path::PathBuf;
use ui::Fonts;

/// One stateless entry: the first quote of the order, no Mixed history.
fn load(mode: AwayMode, cache: &Cache, o: Orientation, next: u32, f: &Fonts) -> AwayContent {
    load_content(
        mode,
        cache,
        o,
        next,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        f,
    )
    .content
}

/// `n` consecutive entries from `first`, carrying the rotation like `toggle_away`.
fn run(
    mode: AwayMode,
    cache: &Cache,
    o: Orientation,
    first: u32,
    n: u32,
    rot: &mut Rotation,
) -> Vec<AwayContent> {
    let f = Fonts::embedded();
    (first..first + n)
        .map(|next| {
            let s = load_content(mode, cache, o, next, rot, QuoteSize::A, &s321(), &f);
            *rot = s.rotation;
            s.content
        })
        .collect()
}

fn texts(v: &[AwayContent]) -> Vec<String> {
    v.iter()
        .map(|c| c.quote.as_ref().map_or(String::new(), |q| q.text.clone()))
        .collect()
}

fn pgm(o: Orientation) -> Vec<u8> {
    let (w, h) = o.size();
    let mut b = format!("P5\n{w} {h}\n255\n").into_bytes();
    b.resize(b.len() + (w * h) as usize, 0x80);
    b
}
/// Write `idx` and a portrait file per entry whose last byte identifies it (`10 + position`);
/// the stored rev matches the index unless the id is in `stale`.
fn seed(tag: &str, idx: &AwayIndex, stale: &[&str]) -> (PathBuf, Cache) {
    let d = tmp(tag);
    let cache = Cache::new(&d);
    cache
        .write(K_AWAY, &serde_json::to_string(idx).unwrap())
        .unwrap();
    let dir = d.join("away");
    std::fs::create_dir_all(&dir).unwrap();
    let mut revs = HashMap::new();
    for (i, g) in idx.gallery.iter().enumerate() {
        let mut b = pgm(Orientation::Portrait);
        *b.last_mut().unwrap() = 10 + i as u8;
        std::fs::write(dir.join(format!("{}-portrait.pgm", g.id)), b).unwrap();
        let mut bl = pgm(Orientation::Landscape);
        *bl.last_mut().unwrap() = 10 + i as u8;
        std::fs::write(dir.join(format!("{}-landscape.pgm", g.id)), bl).unwrap();
        revs.insert(format!("{}-landscape", g.id), "bbbb".to_string());
        let rev = if stale.contains(&g.id.as_str()) {
            "old"
        } else {
            "aaaa"
        };
        revs.insert(format!("{}-portrait", g.id), rev.to_string());
    }
    cache
        .write(K_AWAY_REVS, &serde_json::to_string(&revs).unwrap())
        .unwrap();
    (d, cache)
}

fn which(c: &AwayContent) -> Option<u8> {
    c.image.as_ref().map(|b| *b.last().unwrap() - 10)
}

const P: Orientation = Orientation::Portrait;
const L: Orientation = Orientation::Landscape;

fn pool_of(cache: &Cache, sets: &[&str], rot: &mut Rotation, n: u32) -> Vec<String> {
    let f = Fonts::embedded();
    let sets: Vec<String> = sets.iter().map(|s| s.to_string()).collect();
    (0..n)
        .map(|i| {
            let s = load_content(AwayMode::Quote, cache, P, i, rot, QuoteSize::A, &sets, &f);
            *rot = s.rotation;
            s.content.quote.map_or(String::new(), |q| q.text)
        })
        .collect()
}

#[test]
fn selection_walks_only_enabled_sets_and_keeps_the_cursor() {
    let (d, cache) = seed("sets", &two_set_index(), &[]);
    let mut rot = Rotation::default();
    let a = pool_of(&cache, &["321-quotes"], &mut rot, 4);
    assert!(a.iter().all(|t| t.starts_with('a')), "{a:?}");
    assert_eq!(a.iter().collect::<HashSet<_>>().len(), 4);
    let cursor = rot.quote_cursor.clone();
    // switching to wisdom keeps the cursor: the next quote is the first of wisdom after it
    let w = pool_of(&cache, &["wisdom"], &mut rot, 4);
    assert!(w.iter().all(|t| t.starts_with('w')), "{w:?}");
    assert_eq!(w.iter().collect::<HashSet<_>>().len(), 4);
    let mut rot2 = Rotation {
        quote_cursor: cursor,
        ..Rotation::default()
    };
    let both = pool_of(&cache, &["321-quotes", "wisdom"], &mut rot2, 8);
    assert_eq!(both.iter().collect::<HashSet<_>>().len(), 8, "{both:?}");
    // an enabled id missing from the index (with the index naming sets) falls back to 321
    let mut rot3 = Rotation::default();
    let g = pool_of(&cache, &["gone"], &mut rot3, 2);
    assert!(g.iter().all(|t| t.starts_with('a')), "{g:?}");
    // an id with no quotes (named in the index) matches nothing
    let mut idx = two_set_index();
    idx.sets.push(qs("empty"));
    let (d2, cache2) = seed("sets-empty", &idx, &[]);
    let none = pool_of(&cache2, &["empty"], &mut Rotation::default(), 1);
    assert_eq!(none, [""]);
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&d2);
}

#[test]
fn weighted_order_is_the_old_rotation_for_equal_weights() {
    assert_eq!(weighted_order(&[2, 2, 2]), [0, 1, 2, 0, 1, 2]);
    assert_eq!(weighted_order(&[1, 3]), [0, 1, 1, 1]);
    assert_eq!(weighted_order(&[3, 1, 2]), [0, 1, 2, 0, 2, 0]);
    assert!(weighted_order(&[]).is_empty());
    assert!(weighted_order(&[0]).is_empty());
}

#[test]
fn legacy_anchor_translates_like_the_exporter_and_regions_win() {
    let anchor = |q: Option<QuoteAnchor>| {
        let mut g = entry("a", true, true);
        g.quote = q;
        quoting(&g, Orientation::Portrait)
    };
    assert_eq!(anchor(None), Quoting::Unassessed);
    assert_eq!(anchor(Some(QuoteAnchor::Centre)), Quoting::Unassessed);
    assert_eq!(anchor(Some(QuoteAnchor::Off)), Quoting::Off);
    assert_eq!(
        anchor(Some(QuoteAnchor::Top)),
        Quoting::Regions(vec![TOP_BAND])
    );
    assert_eq!(
        anchor(Some(QuoteAnchor::Bottom)),
        Quoting::Regions(vec![BOTTOM_BAND])
    );
    let mut g = entry("a", true, true);
    g.quote = Some(QuoteAnchor::Off);
    g.portrait_regions = Some(vec![TOP_BAND]);
    assert_eq!(
        quoting(&g, Orientation::Portrait),
        Quoting::Regions(vec![TOP_BAND])
    );
    assert_eq!(
        quoting(&g, Orientation::Landscape),
        Quoting::Off,
        "a legacy anchor only speaks for an orientation without regions"
    );
    g.portrait_regions = Some(vec![]);
    assert_eq!(quoting(&g, Orientation::Portrait), Quoting::Off);
    let bad = Region { x1: 0, ..TOP_BAND };
    g.portrait_regions = Some(vec![bad, BOTTOM_BAND]);
    assert_eq!(
        quoting(&g, Orientation::Portrait),
        Quoting::Regions(vec![BOTTOM_BAND]),
        "invalid regions are ignored"
    );
    g.portrait_regions = Some(vec![bad]);
    assert_eq!(quoting(&g, Orientation::Portrait), Quoting::Off);
}

#[test]
fn cached_legacy_index_places_and_filters_as_before() {
    let mut off = entry("off", true, true);
    off.quote = Some(QuoteAnchor::Off);
    let mut bottom = entry("bottom", true, true);
    bottom.quote = Some(QuoteAnchor::Bottom);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![off, bottom, entry("plain", true, true)],
        quotes: vec![quote("q")],
    };
    let (d, cache) = seed("legacy", &idx, &[]);
    let f = Fonts::embedded();
    let mut seen = HashSet::new();
    for n in 0..12 {
        let c = load(AwayMode::GalleryQuote, &cache, P, n, &f);
        let img = which(&c).unwrap();
        assert_ne!(img, 0, "a quote: off image is not in the pool");
        assert!(c.quote.is_some());
        let want = if img == 1 {
            QuoteBox::Region(BOTTOM_BAND)
        } else {
            QuoteBox::Implicit
        };
        assert_eq!(c.quote_box, want);
        seen.insert(img);
    }
    assert_eq!(seen, HashSet::from([1, 2]));
    let bare: HashSet<_> = (0..12)
        .map(|n| load(AwayMode::Gallery, &cache, P, n, &f))
        .inspect(|c| assert!(c.quote.is_none()))
        .filter_map(|c| which(&c))
        .collect();
    assert_eq!(bare, HashSet::from([0, 1, 2]), "off shows bare in gallery");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn pool_excludes_no_quote_and_rev_mismatch_under_a_quote_only() {
    let mut none = entry("none", true, true);
    none.portrait_regions = Some(vec![]);
    let mut stale = entry("stale", true, true);
    stale.portrait_regions = Some(vec![BOTTOM_BAND]);
    let mut ok = entry("ok", true, true);
    ok.portrait_regions = Some(vec![TOP_BAND]);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![none, stale, ok, entry("open", true, true)],
        quotes: vec![quote("q")],
    };
    let (d, cache) = seed("pool", &idx, &["stale"]);
    let f = Fonts::embedded();
    let under: HashSet<_> = (0..24)
        .map(|n| load(AwayMode::GalleryQuote, &cache, P, n, &f))
        .inspect(|c| assert!(c.quote.is_some()))
        .filter_map(|c| which(&c))
        .collect();
    assert_eq!(under, HashSet::from([2, 3]), "no-quote and stale excluded");
    let solo: Vec<_> = (0..24)
        .map(|n| load(AwayMode::Gallery, &cache, P, n, &f))
        .collect();
    assert!(solo.iter().all(|c| c.quote.is_none()));
    let solo: HashSet<_> = solo.iter().filter_map(which).collect();
    assert_eq!(solo, HashSet::from([0, 1, 2, 3]), "gallery keeps them all");
    // Every image rev-mismatched: nothing may carry a quote, and gallery+quote never shows a
    // quote without an image, so the frame is a bare image.
    let (d2, stale_all) = seed("pool-stale", &idx, &["none", "stale", "ok", "open"]);
    let c = load(AwayMode::GalleryQuote, &stale_all, P, 0, &f);
    assert!(c.image.is_some() && c.quote.is_none(), "bare gallery pick");
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&d2);
}

#[test]
fn quotiness_favours_high_under_a_quote_and_low_solo() {
    let mut lo = entry("lo", true, true);
    lo.portrait_quotiness = Some(Quotiness::Low);
    let mut hi = entry("hi", true, true);
    hi.portrait_quotiness = Some(Quotiness::High);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![lo, hi],
        quotes: vec![quote("q")],
    };
    let (d, cache) = seed("quotiness", &idx, &[]);
    let f = Fonts::embedded();
    let count = |m: AwayMode| {
        let mut c = [0usize; 2];
        for n in 0..400 {
            c[which(&load(m, &cache, P, n, &f)).unwrap() as usize] += 1;
        }
        c
    };
    assert_eq!(count(AwayMode::GalleryQuote), [100, 300], "high favoured");
    assert_eq!(count(AwayMode::Gallery), [300, 100], "low favoured solo");
    assert_eq!(quotiness_weight(None, true), quotiness_weight(None, false));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn quotiness_is_per_orientation() {
    // `a`: portrait high / landscape low; `b`: the reverse.
    let mut a = entry("a", true, true);
    a.portrait_quotiness = Some(Quotiness::High);
    a.landscape_quotiness = Some(Quotiness::Low);
    let mut b = entry("b", true, true);
    b.portrait_quotiness = Some(Quotiness::Low);
    b.landscape_quotiness = Some(Quotiness::High);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![a, b],
        quotes: vec![quote("q")],
    };
    let (d, cache) = seed("quotiness-orient", &idx, &[]);
    let f = Fonts::embedded();
    let count = |m: AwayMode, o: Orientation| {
        let mut c = [0usize; 2];
        for n in 0..400 {
            c[which(&load(m, &cache, o, n, &f)).unwrap() as usize] += 1;
        }
        c
    };
    assert_eq!(
        count(AwayMode::GalleryQuote, P),
        [300, 100],
        "a under a quote, portrait"
    );
    assert_eq!(count(AwayMode::Gallery, L), [300, 100], "a solo, landscape");
    assert_eq!(
        count(AwayMode::GalleryQuote, L),
        [100, 300],
        "b under a quote, landscape"
    );
    assert_eq!(count(AwayMode::Gallery, P), [100, 300], "b solo, portrait");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn regions_never_yield_a_non_fitting_quote() {
    let f = Fonts::embedded();
    let mut a = entry("a", true, true);
    a.portrait_regions = Some(vec![TOP_BAND, BOTTOM_BAND]);
    a.landscape_regions = Some(vec![TOP_BAND, BOTTOM_BAND]);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![a],
        quotes: vec![
            long_quote(),
            quote("short one"),
            quote(&"a medium quote that needs a few lines of width ".repeat(3)),
        ],
    };
    let (d, cache) = seed("regionfit", &idx, &[]);
    let mut seen: Vec<QuoteBox> = Vec::new();
    for n in 0..24 {
        let c = load(AwayMode::GalleryQuote, &cache, P, n, &f);
        assert!(c.image.is_some());
        let q = c.quote.expect("a short quote fits a band");
        assert!(matches!(c.quote_box, QuoteBox::Region(_)));
        assert!(ui::quote_fits_in(&f, P, &c.quote_box, c.size, &q), "n={n}");
        if !seen.contains(&c.quote_box) {
            seen.push(c.quote_box);
        }
    }
    assert_eq!(seen.len(), 2, "both regions get used");
    // Only quotes too long for any region: the image shows bare, never a clipped quote.
    let only_long = AwayIndex {
        sets: Vec::new(),
        gallery: idx.gallery.clone(),
        quotes: vec![long_quote()],
    };
    cache
        .write(K_AWAY, &serde_json::to_string(&only_long).unwrap())
        .unwrap();
    let c = load(AwayMode::GalleryQuote, &cache, P, 0, &f);
    assert!(c.image.is_some() && c.quote.is_none());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn mixed_mode_shows_all_three_kinds() {
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![entry("a", true, true), entry("b", true, true)],
        quotes: vec![quote("q")],
    };
    let (d, cache) = seed("mixed", &idx, &[]);
    let f = Fonts::embedded();
    let mut rot = Rotation::default();
    let kinds: HashSet<_> = (0..40)
        .map(|n| {
            let before = rot.clone();
            let s = load_content(
                AwayMode::Mixed,
                &cache,
                P,
                n,
                &rot,
                QuoteSize::A,
                &s321(),
                &f,
            );
            assert_eq!(
                s,
                load_content(
                    AwayMode::Mixed,
                    &cache,
                    P,
                    n,
                    &before,
                    QuoteSize::A,
                    &s321(),
                    &f
                )
            );
            rot = s.rotation;
            (s.content.image.is_some(), s.content.quote.is_some())
        })
        .collect();
    assert_eq!(
        kinds,
        HashSet::from([(true, true), (true, false), (false, true)])
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn load_skips_entries_without_a_cached_file_and_falls_back_to_none() {
    let d = tmp("load");
    let cache = Cache::new(&d);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![
            entry("a", true, true),
            entry("b", true, false),
            entry("c", true, true),
        ],
        quotes: vec![quote("q0"), quote("  "), quote("q1")],
    };
    cache
        .write(K_AWAY, &serde_json::to_string(&idx).unwrap())
        .unwrap();
    let p = Orientation::Portrait;
    // Nothing cached: gallery falls back to none; gallery+quote never shows a quote alone.
    assert_eq!(
        load(AwayMode::Gallery, &cache, p, 0, &Fonts::embedded()),
        AwayContent::default()
    );
    assert_eq!(
        load(AwayMode::GalleryQuote, &cache, p, 1, &Fonts::embedded()),
        AwayContent::default()
    );
    let mut rot = Rotation::default();
    let got = run(AwayMode::Quote, &cache, p, 0, 3, &mut rot);
    let mut t = texts(&got);
    t.sort();
    assert_eq!(
        t,
        ["q0", "q0", "q1"],
        "blank quotes are skipped, two laps visible"
    );
    // Cached: b and c have portrait files, a does not -> [b, c]; next=1 -> c.
    let dir = d.join("away");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("b-portrait.pgm"), pgm(Orientation::Portrait)).unwrap();
    std::fs::write(dir.join("c-portrait.pgm"), b"P5\n1 1\n255\n\x00").unwrap();
    std::fs::write(dir.join("a-landscape.pgm"), pgm(Orientation::Landscape)).unwrap();
    let c = load(AwayMode::Gallery, &cache, p, 0, &Fonts::embedded());
    assert_eq!(c.image.unwrap(), pgm(Orientation::Portrait));
    let c = load(AwayMode::Gallery, &cache, p, 1, &Fonts::embedded());
    assert!(c.image.is_none(), "wrong-size file is refused");
    assert_eq!(
        load(AwayMode::None, &cache, p, 0, &Fonts::embedded()),
        AwayContent::default()
    );
    // No index at all.
    let empty = Cache::new(tmp("load-empty"));
    assert_eq!(
        load(AwayMode::Quote, &empty, p, 0, &Fonts::embedded()),
        AwayContent::default()
    );
    let _ = std::fs::remove_dir_all(&d);
}

fn long_quote() -> Quote {
    quote(&"word ".repeat(300))
}

#[test]
fn load_never_returns_a_non_fitting_quote() {
    let d = tmp("fit");
    let cache = Cache::new(&d);
    let idx = AwayIndex {
        sets: Vec::new(),
        gallery: vec![],
        quotes: vec![
            long_quote(),
            quote("short one"),
            long_quote(),
            quote("short two"),
        ],
    };
    cache
        .write(K_AWAY, &serde_json::to_string(&idx).unwrap())
        .unwrap();
    let f = Fonts::embedded();
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let mut rot = Rotation::default();
        let got = run(AwayMode::Quote, &cache, o, 0, 4, &mut rot);
        let seen = texts(&got);
        for c in &got {
            let q = c.quote.as_ref().expect("a fitting quote exists");
            assert!(ui::quote_fits(&f, o, QuoteSize::A, q));
        }
        assert_ne!(seen[0], seen[1], "the two fitting quotes alternate");
        assert_eq!((&seen[0], &seen[1]), (&seen[2], &seen[3]));
        assert!(seen.iter().all(|t| t.starts_with("short")));
    }
    // Only non-fitting quotes: none is shown.
    let only = AwayIndex {
        sets: Vec::new(),
        gallery: vec![],
        quotes: vec![long_quote()],
    };
    cache
        .write(K_AWAY, &serde_json::to_string(&only).unwrap())
        .unwrap();
    let c = load(AwayMode::Quote, &cache, Orientation::Portrait, 0, &f);
    assert!(c.quote.is_none());
    let _ = std::fs::remove_dir_all(&d);
}

// ---- quote-first rotation ----

fn pool(n: usize) -> Vec<Quote> {
    (0..n)
        .map(|i| quote(&format!("quote number {i}")))
        .collect()
}

fn one_image(quotes: Vec<Quote>, regions: Option<Vec<Region>>) -> AwayIndex {
    let mut g = entry("img", true, true);
    g.portrait_regions = regions.clone();
    g.landscape_regions = regions;
    AwayIndex {
        sets: Vec::new(),
        gallery: vec![g],
        quotes,
    }
}

const BIG: Region = Region {
    x0: 0,
    y0: 0,
    x1: 1000,
    y1: 1000,
    weight: 1,
};
const TINY: Region = Region {
    x0: 300,
    y0: 400,
    x1: 700,
    y1: 600,
    weight: 1,
};

/// A quote text (variant `k` of a filler length `j`) that satisfies `want` for the portrait fonts.
fn find_quote(want: impl Fn(&Quote) -> bool, key_below: Option<(u64, String)>) -> Quote {
    for j in 1..40 {
        for k in 0..300 {
            let q = quote(&format!("{k} {}", "a medium quote needs width ".repeat(j)));
            let (h, t) = quote_key(&q);
            let ok_pos = key_below
                .as_ref()
                .is_none_or(|(ch, ct)| (h, t) < (*ch, ct.as_str()));
            if ok_pos && want(&q) {
                return q;
            }
        }
    }
    panic!("no quote variant found");
}

fn fits_in(f: &Fonts, b: QuoteBox, q: &Quote) -> bool {
    ui::quote_fits_in(f, P, &b, QuoteSize::A, q)
}

#[test]
fn a_lap_shows_every_quote_once_and_the_next_lap_repeats() {
    let f = Fonts::embedded();
    let n = 6;
    for mode in [AwayMode::Quote, AwayMode::GalleryQuote] {
        let (d, cache) = seed("lap", &one_image(pool(n), None), &[]);
        let mut rot = Rotation::default();
        let got = run(mode, &cache, P, 0, n as u32 + 1, &mut rot);
        let t = texts(&got);
        let lap: HashSet<_> = t[..n].iter().collect();
        assert_eq!(lap.len(), n, "{mode:?}: N entries show N distinct quotes");
        assert_eq!(t[n], t[0], "{mode:?}: entry N+1 repeats the first");
        let s = load_content(mode, &cache, P, 99, &rot, QuoteSize::A, &s321(), &f);
        assert_eq!(
            (s.served, s.visited),
            (n, 1),
            "an all-placeable pool visits one quote"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn quotes_ahead_of_the_cursor_join_the_lap_and_those_behind_wait() {
    let mut quotes = pool(6);
    let (d, cache) = seed("insert", &one_image(quotes.clone(), None), &[]);
    let mut rot = Rotation::default();
    let first = texts(&run(AwayMode::Quote, &cache, P, 0, 3, &mut rot));
    let c = rot.quote_cursor.clone().unwrap();
    let before = |t: &str| quote_key(&quote(t)) < (c.h, c.t.as_str());
    let mk = |ahead: bool| {
        (0..200)
            .map(|i| format!("inserted {i}"))
            .find(|t| before(t) != ahead)
            .unwrap()
    };
    let (ahead, behind) = (mk(true), mk(false));
    quotes.push(quote(&ahead));
    quotes.push(quote(&behind));
    cache
        .write(
            K_AWAY,
            &serde_json::to_string(&one_image(quotes, None)).unwrap(),
        )
        .unwrap();
    // The rest of the lap: the 3 old quotes still ahead plus the inserted-ahead one.
    let rest = texts(&run(AwayMode::Quote, &cache, P, 3, 4, &mut rot));
    assert!(rest.contains(&ahead), "ahead of the cursor: this lap");
    assert!(!rest.contains(&behind), "behind the cursor: next lap");
    assert!(
        rest.iter().all(|t| !first.contains(t)),
        "no repeat in the lap"
    );
    // The next lap shows everything once, the late one included.
    let lap2 = texts(&run(AwayMode::Quote, &cache, P, 7, 8, &mut rot));
    let set: HashSet<_> = lap2.iter().collect();
    assert_eq!(set.len(), 8);
    assert!(set.contains(&behind));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_quote_that_becomes_placeable_behind_the_cursor_waits_for_the_next_lap() {
    let f = Fonts::embedded();
    let top = QuoteBox::Region(TOP_BAND);
    let (short, rest) = (pool(5), 3);
    // First lap pass: the image only has the top band, which the medium quote does not fit.
    let (d, cache) = seed("late", &one_image(short.clone(), Some(vec![TOP_BAND])), &[]);
    let mut rot = Rotation::default();
    let first = texts(&run(AwayMode::GalleryQuote, &cache, P, 0, 2, &mut rot));
    let c = rot.quote_cursor.clone().unwrap();
    let m = find_quote(
        |q| fits_in(&f, QuoteBox::Region(BIG), q) && !fits_in(&f, top, q),
        Some((c.h, c.t.clone())),
    );
    let mut quotes = short;
    quotes.push(m.clone());
    cache
        .write(
            K_AWAY,
            &serde_json::to_string(&one_image(quotes.clone(), Some(vec![TOP_BAND]))).unwrap(),
        )
        .unwrap();
    let mid = texts(&run(AwayMode::GalleryQuote, &cache, P, 2, 1, &mut rot));
    // Now a region it fits appears: it is behind the cursor, so it waits.
    cache
        .write(
            K_AWAY,
            &serde_json::to_string(&one_image(quotes, Some(vec![TOP_BAND, BIG]))).unwrap(),
        )
        .unwrap();
    let tail = texts(&run(
        AwayMode::GalleryQuote,
        &cache,
        P,
        3,
        rest - 1,
        &mut rot,
    ));
    let lap: Vec<String> = first.iter().chain(&mid).chain(&tail).cloned().collect();
    assert_eq!(lap.len(), 5);
    assert_eq!(
        lap.iter().collect::<HashSet<_>>().len(),
        5,
        "no repeat in the lap"
    );
    assert!(!lap.contains(&m.text), "the late-placeable quote waits");
    let next = texts(&run(AwayMode::GalleryQuote, &cache, P, 5, 6, &mut rot));
    assert!(next.contains(&m.text), "and shows in the next lap");
    assert_eq!(next.iter().collect::<HashSet<_>>().len(), 6);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn gallery_quote_never_shows_a_quote_without_an_image() {
    let f = Fonts::embedded();
    // A quote that fits no region is passed over, never shown alone; the cursor skips it.
    let mut quotes = pool(3);
    quotes.push(long_quote());
    let (d, cache) = seed("noimg", &one_image(quotes, Some(vec![TOP_BAND])), &[]);
    let mut rot = Rotation::default();
    for c in run(AwayMode::GalleryQuote, &cache, P, 0, 9, &mut rot) {
        assert!(c.image.is_some() && c.quote.is_some_and(|q| q.text != long_quote().text));
    }
    // A stale image: bare image, cursor untouched.
    let (d2, stale) = seed("noimg-stale", &one_image(pool(3), None), &["img"]);
    let s = load_content(
        AwayMode::GalleryQuote,
        &stale,
        P,
        0,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert!(s.content.image.is_some() && s.content.quote.is_none());
    assert_eq!(
        s.rotation,
        Rotation::default(),
        "the cursor is not consumed"
    );
    // An undecodable image: none, cursor untouched.
    let (d3, bad) = seed("noimg-bad", &one_image(pool(3), None), &[]);
    std::fs::write(d3.join("away/img-portrait.pgm"), b"P5\n1 1\n255\n\x00").unwrap();
    let s = load_content(
        AwayMode::GalleryQuote,
        &bad,
        P,
        0,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert_eq!(s.content, AwayContent::default());
    assert_eq!(s.rotation, Rotation::default());
    // A missing file: the image is not a candidate at all.
    std::fs::remove_file(d3.join("away/img-portrait.pgm")).unwrap();
    let s = load_content(
        AwayMode::GalleryQuote,
        &bad,
        P,
        0,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert_eq!(
        (s.content, s.rotation),
        (AwayContent::default(), Rotation::default())
    );
    // Two images, one undecodable: the quote goes over the good one.
    let two = AwayIndex {
        sets: Vec::new(),
        gallery: vec![entry("a", true, true), entry("b", true, true)],
        quotes: pool(3),
    };
    let (d4, c4) = seed("noimg-two", &two, &[]);
    std::fs::write(d4.join("away/a-portrait.pgm"), b"junk").unwrap();
    let mut rot = Rotation::default();
    for c in run(AwayMode::GalleryQuote, &c4, P, 0, 8, &mut rot) {
        assert_eq!((which(&c), c.quote.is_some()), (Some(1), true));
    }
    for d in [d, d2, d3, d4] {
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn an_all_too_long_pool_exhausts_one_pass_and_shows_a_bare_image() {
    let f = Fonts::embedded();
    let longs: Vec<Quote> = (0..4)
        .map(|i| quote(&format!("{i} {}", "word ".repeat(300))))
        .collect();
    let (d, cache) = seed("toolong", &one_image(longs, Some(vec![TOP_BAND])), &[]);
    let s = load_content(
        AwayMode::GalleryQuote,
        &cache,
        P,
        0,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert_eq!((s.served, s.visited), (4, 4), "one pass, no more");
    assert!(s.content.image.is_some() && s.content.quote.is_none());
    assert_eq!(s.rotation, Rotation::default());
    let q = load_content(
        AwayMode::Quote,
        &cache,
        P,
        0,
        &Rotation::default(),
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert_eq!((q.served, q.visited, q.content.quote), (4, 4, None));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_short_quote_uses_a_tiny_region_and_a_long_one_never_a_small_one() {
    let f = Fonts::embedded();
    let tiny = QuoteBox::Region(TINY);
    let short = quote("hi");
    assert!(
        fits_in(&f, tiny, &short),
        "premise: a short quote fits the tiny region"
    );
    let m = find_quote(
        |q| fits_in(&f, QuoteBox::Region(BIG), q) && !fits_in(&f, tiny, q),
        None,
    );
    let (d, cache) = seed(
        "tiny",
        &one_image(vec![short.clone(), m.clone()], Some(vec![TINY])),
        &[],
    );
    let mut rot = Rotation::default();
    let got = run(AwayMode::GalleryQuote, &cache, P, 0, 6, &mut rot);
    for c in &got {
        let q = c.quote.as_ref().unwrap();
        assert_eq!((q.text.as_str(), c.quote_box), ("hi", tiny));
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The (gallery+quote, gallery, quote-only) counts, in percent, over the last `n` of `total`
/// Mixed entries.
fn mixed_split(cache: &Cache, total: u32, n: u32) -> (u32, u32, u32) {
    let mut rot = Rotation::default();
    let got = run(AwayMode::Mixed, cache, P, 0, total, &mut rot);
    let mut c = (0, 0, 0);
    for g in &got[(total - n) as usize..] {
        match (g.image.is_some(), g.quote.is_some()) {
            (true, true) => c.0 += 1,
            (true, false) => c.1 += 1,
            (false, true) => c.2 += 1,
            _ => panic!("a Mixed entry is never empty here"),
        }
    }
    (c.0 * 100 / n, c.1 * 100 / n, c.2 * 100 / n)
}

fn near(got: (u32, u32, u32), want: (u32, u32, u32)) {
    let ok = |a: u32, b: u32| a.abs_diff(b) <= 4;
    assert!(
        ok(got.0, want.0) && ok(got.1, want.1) && ok(got.2, want.2),
        "got {got:?}, want about {want:?}"
    );
}

/// The plain check uses the no-image geometry and the image placement the image geometry: a
/// quote between the two caps shows plain but is not placed over an unassessed image at A,
/// and the chosen size travels in the content (a smaller size takes it over the image).
#[test]
fn plain_and_image_envelopes_differ_and_the_size_travels() {
    let f = Fonts::embedded();
    let plain_cap = ui::quote_line_cap(P, &QuoteBox::Plain, QuoteSize::A, false).unwrap();
    let img_cap = ui::quote_line_cap(P, &QuoteBox::Implicit, QuoteSize::A, false).unwrap();
    assert!(plain_cap > img_cap, "premise: {plain_cap} > {img_cap}");
    let mut text = String::new();
    while f.wrap(ui::Weight::Medium, text.trim(), 54.0, 852).len() < plain_cap {
        text.push_str("measure ");
    }
    let q = quote(&text);
    assert!(fits_in(&f, QuoteBox::Plain, &q) && !fits_in(&f, QuoteBox::Implicit, &q));
    let (d, cache) = seed("envelopes", &one_image(vec![q.clone()], None), &[]);
    let rot = Rotation::default();
    let quote_mode = load_content(
        AwayMode::Quote,
        &cache,
        P,
        0,
        &rot,
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert_eq!(quote_mode.content.quote.as_ref(), Some(&q));
    assert!(quote_mode.content.image.is_none());
    assert_eq!(quote_mode.content.size, QuoteSize::A);
    let gq = load_content(
        AwayMode::GalleryQuote,
        &cache,
        P,
        0,
        &rot,
        QuoteSize::A,
        &s321(),
        &f,
    );
    assert!(gq.content.quote.is_none(), "not placed over the image at A");
    // Size C's smaller lines make the same quote fit over the image, and the size is carried.
    let gq = load_content(
        AwayMode::GalleryQuote,
        &cache,
        P,
        0,
        &rot,
        QuoteSize::C,
        &s321(),
        &f,
    );
    assert_eq!(gq.content.quote.as_ref(), Some(&q));
    assert!(gq.content.image.is_some());
    assert_eq!(gq.content.size, QuoteSize::C);
    let _ = std::fs::remove_dir_all(&d);
}

/// The content ships the box the quote was fitted against: plain alone, the centre block over an unassessed image.
#[test]
fn the_content_carries_the_box_the_quote_was_fitted_against() {
    let f = Fonts::embedded();
    let (d, cache) = seed("shipped-box", &one_image(vec![quote("hi")], None), &[]);
    for (mode, image, want) in [
        (AwayMode::Quote, false, QuoteBox::Plain),
        (AwayMode::GalleryQuote, true, QuoteBox::Implicit),
    ] {
        let c = load(mode, &cache, P, 0, &f);
        assert!(c.quote.is_some(), "{mode:?}");
        assert_eq!((c.image.is_some(), c.quote_box), (image, want), "{mode:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn mixed_with_no_plain_only_quotes_splits_50_30_20() {
    let (d, cache) = seed("mix-none", &one_image(pool(40), None), &[]);
    near(mixed_split(&cache, 3000, 2000), (50, 30, 20));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn mixed_with_every_quote_plain_only_splits_0_30_70() {
    // Every image has no quote room (`regions: []`), so every quote is plain-only.
    let (d, cache) = seed("mix-all", &one_image(pool(40), Some(vec![])), &[]);
    near(mixed_split(&cache, 3000, 2000), (0, 30, 70));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn mixed_with_some_plain_only_quotes_lands_at_the_larger_of_20_and_f() {
    let f = Fonts::embedded();
    let top = QuoteBox::Region(TOP_BAND);
    // Plain-only: fits the plain box but not the one region the image has.
    let plain_only: Vec<Quote> = (0..60)
        .map(|k| quote(&format!("{k} {}", "a medium quote needs width ".repeat(8))))
        .filter(|q| fits_in(&f, QuoteBox::Plain, q) && !fits_in(&f, top, q))
        .take(20)
        .collect();
    assert_eq!(plain_only.len(), 20, "premise: 20 plain-only variants");
    // 20 of 40 plain-only: f = 70 % x 1/2 = 35 % > 20 %.
    let mut quotes = pool(20);
    quotes.extend(plain_only.iter().cloned());
    let (d, cache) = seed("mix-half", &one_image(quotes, Some(vec![TOP_BAND])), &[]);
    let g = mixed_split(&cache, 3000, 2000);
    near(g, (35, 30, 35));
    let _ = std::fs::remove_dir_all(&d);
    // 2 of 40 plain-only: f = 3.5 % < 20 %, so the quote-only share is held at 20 %.
    let mut quotes = pool(38);
    quotes.extend(plain_only.iter().take(2).cloned());
    let (d, cache) = seed("mix-few", &one_image(quotes, Some(vec![TOP_BAND])), &[]);
    near(mixed_split(&cache, 3000, 2000), (50, 30, 20));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_mixed_estimator_decays_and_detects_a_deficit() {
    assert!(
        !MixedShare::default().deficit(),
        "no history: no forced quote-only"
    );
    let mut m = MixedShare::default();
    for _ in 0..1000 {
        m = m.record(false);
    }
    assert!(m.n <= MixedShare::WINDOW && m.deficit());
    for _ in 0..1000 {
        m = m.record(true);
    }
    assert!(m.q <= m.n && !m.deficit());
}
