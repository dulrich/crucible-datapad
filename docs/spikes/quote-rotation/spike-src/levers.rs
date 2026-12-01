// Spike: quote-first rotation, marginal-fit and font/padding lever sweep over the live gallery
// regions and the full vault quote pool. Parametric copy of ui::away box_limits, parity-checked.
use feeds::models::{AwayIndex, Orientation, Quote, Quotiness, Region};
use std::collections::BTreeMap;
use ui::{Fonts, QuoteBox, Weight};

#[derive(Clone, Copy, Debug)]
struct P { px: f32, lh: i32, pad: i32, fade: i32, cap_p: usize, cap_l: usize, side: i32, minw: i32 }
const BASE: P = P { px: 54.0, lh: 70, pad: 40, fade: 48, cap_p: 10, cap_l: 7, side: 220, minw: 300 };

fn size(o: Orientation) -> (i32, i32) { if o == Orientation::Portrait { (1072, 1448) } else { (1448, 1072) } }
fn block_h(p: &P, lines: usize, src: bool) -> i32 {
    let s = p.lh as f32 / 70.0; // scale the who/source lines with the quote size
    lines as i32 * p.lh + ((24.0 + 44.0 + if src { 40.0 } else { 0.0 }) * s) as i32
}
/// (width, max lines) for a box; None = nothing fits.
fn limits(p: &P, o: Orientation, b: Option<&Region>, src: bool) -> Option<(i32, usize)> {
    let (w, h) = size(o);
    let cap = ((w - p.side).min(1000), if h > w { p.cap_p } else { p.cap_l });
    let Some(r) = b else { return Some(cap) };
    if !r.valid() { return None; }
    let (x0, y0, x1, y1) = (r.x0 as i32 * w / 1000, r.y0 as i32 * h / 1000, r.x1 as i32 * w / 1000, r.y1 as i32 * h / 1000);
    let edge = p.pad + p.fade;
    let chip = 40 + 56 + 28 + 8 + edge;
    let rect = |top: i32, bot: i32| ((x0 + p.pad).max(edge), (y0 + p.pad).max(top), (x1 - p.pad).min(w - edge), (y1 - p.pad).min(h - bot));
    let (t, bb) = (rect(chip, edge), rect(edge, chip));
    let u = if t.3 - t.1 > bb.3 - bb.1 { t } else { bb };
    let width = (u.2 - u.0).min(cap.0);
    let room = u.3 - u.1 - block_h(p, 0, src);
    let lines = ((room / p.lh).max(0) as usize).min(cap.1);
    (width >= p.minw && lines >= 1).then_some((width, lines))
}
/// Lines over the box's limit (0 = fits; None = box cannot take any quote).
fn overflow(f: &Fonts, p: &P, o: Orientation, b: Option<&Region>, q: &Quote) -> Option<usize> {
    let src = q.source.as_deref().is_some_and(|s| !s.trim().is_empty());
    let (w, n) = limits(p, o, b, src)?;
    Some(f.wrap(Weight::Medium, q.text.trim(), p.px, w).len().saturating_sub(n))
}

struct Img { regions: Vec<Region>, wt: u32 }
fn images(idx: &AwayIndex, o: Orientation) -> (Vec<Img>, usize, usize) {
    let (mut v, mut off, mut unassessed) = (vec![], 0, 0);
    for g in idx.gallery.iter().filter(|g| g.rev(o).is_some()) {
        let wt = match g.quotiness(o).unwrap_or(Quotiness::Normal) { Quotiness::Low => 1, Quotiness::Normal => 2, Quotiness::High => 3 };
        match g.regions(o) {
            Some(rs) => { let r: Vec<_> = rs.iter().filter(|r| r.valid()).copied().collect(); if r.is_empty() { off += 1 } else { v.push(Img { regions: r, wt }) } }
            None => { unassessed += 1; v.push(Img { regions: vec![], wt }) } // implicit block
        }
    }
    (v, off, unassessed)
}
fn fits_img(f: &Fonts, p: &P, o: Orientation, im: &Img, q: &Quote) -> bool {
    if im.regions.is_empty() { overflow(f, p, o, None, q) == Some(0) } else { im.regions.iter().any(|r| overflow(f, p, o, Some(r), q) == Some(0)) }
}
fn pct(a: usize, b: usize) -> String { format!("{a}/{b} ({:.0}%)", 100.0 * a as f64 / b.max(1) as f64) }

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let idx: AwayIndex = serde_json::from_str(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let pool: Vec<Quote> = datapad_feed::away::vault_quotes(std::path::Path::new(&a[2])).quotes.into_iter().filter(|q| !q.text.trim().is_empty()).collect();
    let f = Fonts::embedded();
    println!("pool {} quotes, gallery {}", pool.len(), idx.gallery.len());
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let (imgs, off, una) = images(&idx, o);
        let regions: Vec<Region> = imgs.iter().flat_map(|i| i.regions.clone()).collect();
        println!("\n===== {o:?}: {} quotable images ({} unassessed=implicit), {} quote-off, {} regions", imgs.len(), una, off, regions.len());
        // parity with the shipped fit
        let mut bad = 0;
        for q in &pool { for r in regions.iter().map(Some).chain([None]) {
            let ours = overflow(&f, &BASE, o, r, q) == Some(0);
            let qb = r.map_or(QuoteBox::Implicit, |r| QuoteBox::Region(*r));
            if ours != ui::quote_fits_in(&f, o, &qb, q) { bad += 1 }
        }}
        println!("parity mismatches vs ui::quote_fits_in: {bad}");

        // ---- Q3 dataset shape: quote length in implicit lines; region capacity
        let mut qlen: BTreeMap<usize, usize> = BTreeMap::new();
        for q in &pool { let (w, _) = limits(&BASE, o, None, false).unwrap(); *qlen.entry(f.wrap(Weight::Medium, q.text.trim(), BASE.px, w).len().min(16)).or_default() += 1; }
        println!("quote length (lines at implicit width, 16=16+): {qlen:?}  [implicit cap {} lines]", if o == Orientation::Portrait { BASE.cap_p } else { BASE.cap_l });
        let mut cap: BTreeMap<String, usize> = BTreeMap::new();
        for r in &regions { let k = match limits(&BASE, o, Some(r), false) { None => "none".into(), Some((w, n)) => format!("{n}L@{}", if w >= 800 { "wide" } else if w >= 550 { "mid" } else { "narrow" }) }; *cap.entry(k).or_default() += 1; }
        println!("region capacity (lines @ width class): {cap:?}");

        // ---- Q2 marginal: best overflow per quote over every box incl. implicit
        let mut best: BTreeMap<usize, usize> = BTreeMap::new();
        let mut best_img: BTreeMap<usize, usize> = BTreeMap::new();
        for q in &pool {
            let b = regions.iter().map(Some).chain([None]).filter_map(|r| overflow(&f, &BASE, o, r, q)).min().unwrap_or(99);
            *best.entry(b.min(6)).or_default() += 1;
            let bi = regions.iter().filter_map(|r| overflow(&f, &BASE, o, Some(r), q)).min().unwrap_or(99);
            *best_img.entry(bi.min(6)).or_default() += 1;
        }
        println!("per-quote best overflow, any box incl. alone (0=fits, 6=6+ lines over): {best:?}");
        println!("per-quote best overflow, image regions only:                         {best_img:?}");
        let mut pairs: BTreeMap<usize, usize> = BTreeMap::new();
        for q in &pool { for r in &regions { if let Some(x) = overflow(&f, &BASE, o, Some(r), q) { *pairs.entry(x.min(6)).or_default() += 1 } } }
        println!("(quote,region) pair overflow histogram: {pairs:?}");

        // ---- Q1 quote-first rotation over the daily window
        for (label, n) in [("window 120", 120usize), ("full pool", 0)] {
            let mut shows = vec![0u32; pool.len()];
            let (mut with_img, mut alone, mut total) = (0u32, 0u32, 0u32);
            let mut img_shows = vec![0u32; imgs.len()];
            let mut slot = 0usize;
            for day in 20000i64..20700 {
                let len = pool.len();
                let win: Vec<usize> = if n == 0 { (0..len).collect() } else { let off = (day * n as i64).rem_euclid(len as i64) as usize; (0..n).map(|i| (off + i) % len).collect() };
                let disp: Vec<usize> = win.iter().copied().filter(|&i| overflow(&f, &BASE, o, None, &pool[i]) == Some(0) || imgs.iter().any(|im| fits_img(&f, &BASE, o, im, &pool[i]))).collect();
                for _ in 0..12 {
                    if disp.is_empty() { break }
                    let qi = disp[slot % disp.len()];
                    let elig: Vec<usize> = (0..imgs.len()).filter(|&k| fits_img(&f, &BASE, o, &imgs[k], &pool[qi])).collect();
                    if elig.is_empty() { alone += 1 } else {
                        let ws: Vec<u32> = elig.iter().map(|&k| imgs[k].wt).collect();
                        let ord: Vec<usize> = (0..3u32).flat_map(|r| (0..elig.len()).filter(|&j| ws[j] > r).map(|j| elig[j]).collect::<Vec<_>>()).collect();
                        let k = ord[(slot / disp.len()) % ord.len()];
                        img_shows[k] += 1; with_img += 1;
                    }
                    shows[qi] += 1; total += 1; slot += 1;
                }
            }
            let shown: Vec<u32> = shows.iter().copied().filter(|&c| c > 0).collect();
            let (mn, mx) = (shown.iter().min().copied().unwrap_or(0), shown.iter().max().copied().unwrap_or(0));
            let mean = total as f64 / shown.len() as f64;
            let mut is: Vec<u32> = img_shows.clone(); is.sort();
            println!("quote-first [{label}]: {} quotes ever shown; per-quote shows min {mn} / mean {mean:.1} / max {mx}; with image {}, quote alone {}; image shows sorted {:?}",
                pct(shown.len(), pool.len()), pct(with_img as usize, total as usize), pct(alone as usize, total as usize), is);
        }

        // ---- Q3 levers
        println!("lever sweep: [implicit fit | fits somewhere incl. alone | fits some image region | median region fit | regions fitting <25 quotes]");
        let lv = |name: &str, p: P| {
            let imp = pool.iter().filter(|q| overflow(&f, &p, o, None, q) == Some(0)).count();
            let any_img = pool.iter().filter(|q| regions.iter().any(|r| overflow(&f, &p, o, Some(r), q) == Some(0))).count();
            let any = pool.iter().filter(|q| overflow(&f, &p, o, None, q) == Some(0) || regions.iter().any(|r| overflow(&f, &p, o, Some(r), q) == Some(0))).count();
            let mut rf: Vec<usize> = regions.iter().map(|r| pool.iter().filter(|q| overflow(&f, &p, o, Some(r), q) == Some(0)).count()).collect();
            rf.sort();
            println!("  {name:34} {:>4} | {:>4} | {:>4} | {:>4} | {}", imp, any, any_img, rf[rf.len() / 2], rf.iter().filter(|&&x| x < 25).count());
        };
        let lh = |px: f32| (px * 70.0 / 54.0).round() as i32;
        lv("baseline 54px/70lh pad40 fade48", BASE);
        for px in [50.0, 46.0, 42.0, 38.0] { lv(&format!("font {px}px (lh {})", lh(px)), P { px, lh: lh(px), ..BASE }); }
        lv("line height 62 (54px)", P { lh: 62, ..BASE });
        lv("pad 24", P { pad: 24, ..BASE });
        lv("pad 24 fade 32", P { pad: 24, fade: 32, ..BASE });
        lv("caps +3 lines (13/10)", P { cap_p: 13, cap_l: 10, ..BASE });
        lv("side margin 140", P { side: 140, ..BASE });
        lv("46px + pad24/fade32", P { px: 46.0, lh: lh(46.0), pad: 24, fade: 32, ..BASE });
        lv("46px + pad24/fade32 + caps+3", P { px: 46.0, lh: lh(46.0), pad: 24, fade: 32, cap_p: 13, cap_l: 10, ..BASE });
        lv("42px + pad24/fade32 + caps+4", P { px: 42.0, lh: lh(42.0), pad: 24, fade: 32, cap_p: 14, cap_l: 11, ..BASE });
    }
}
