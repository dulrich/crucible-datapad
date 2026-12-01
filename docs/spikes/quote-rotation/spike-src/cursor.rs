// Spike: quote-first with a persisted hash cursor (next quote = smallest text-hash > cursor among
// the served quotes that fit some image, wrapping), gallery+quote mode, 12 entries/day, 700 days.
use feeds::models::{AwayIndex, Orientation, Quote};
use std::time::Instant;
use ui::QuoteBox;
fn fnv(s: &str) -> u64 { s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)) }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let idx: AwayIndex = serde_json::from_str(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let pool: Vec<Quote> = datapad_feed::away::vault_quotes(std::path::Path::new(&a[2])).quotes.into_iter().filter(|q| !q.text.trim().is_empty()).collect();
    let f = ui::Fonts::embedded();
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let boxes: Vec<QuoteBox> = idx.gallery.iter().filter(|g| g.rev(o).is_some()).flat_map(|g| g.regions(o).unwrap_or(&[]).iter().filter(|r| r.valid()).map(|r| QuoteBox::Region(*r)).collect::<Vec<_>>()).collect();
        // cost: one fresh Fonts (no memo) checking all 120 window quotes against every region
        let f2 = ui::Fonts::embedded();
        let t = Instant::now();
        let n = pool.iter().take(120).filter(|q| boxes.iter().any(|b| ui::quote_fits_in(&f2, o, b, q))).count();
        let full = t.elapsed();
        let t = Instant::now();
        let first = pool.iter().take(120).position(|q| boxes.iter().any(|b| ui::quote_fits_in(&f2, o, b, q)));
        let one = t.elapsed();
        println!("{o:?}: {} regions; fit-check 120 quotes x all regions (cold) {:?} [{n} fit]; first-fitting quote (memo warm) {:?} {first:?}", boxes.len(), full, one);
        let fits: Vec<bool> = pool.iter().map(|q| boxes.iter().any(|b| ui::quote_fits_in(&f, o, b, q))).collect();
        let hs: Vec<u64> = pool.iter().map(|q| fnv(q.text.trim())).collect();
        for win in [120usize, 0] {
            let mut cursor = 0u64; let mut shows = vec![0u32; pool.len()]; let mut last = vec![-1i64; pool.len()]; let mut min_gap = i64::MAX;
            let mut gaps: Vec<i64> = vec![];
            for day in 20000i64..20700 {
                let len = pool.len();
                let served: Vec<usize> = if win == 0 { (0..len).collect() } else { let off = (day * win as i64).rem_euclid(len as i64) as usize; (0..win).map(|i| (off + i) % len).collect() };
                let elig: Vec<usize> = served.into_iter().filter(|&i| fits[i]).collect();
                for _ in 0..12 {
                    let pick = elig.iter().copied().filter(|&i| hs[i] > cursor).min_by_key(|&i| hs[i]).or_else(|| elig.iter().copied().min_by_key(|&i| hs[i])).unwrap();
                    cursor = hs[pick]; shows[pick] += 1;
                    if last[pick] >= 0 { let g = day - last[pick]; min_gap = min_gap.min(g); gaps.push(g) }
                    last[pick] = day;
                }
            }
            let s: Vec<u32> = shows.iter().zip(&fits).filter(|(_, &f)| f).map(|(&c, _)| c).collect();
            gaps.sort();
            println!("  window {}: eligible {} quotes; shows min {} max {} never {}; repeat gap days min {} p10 {} median {}", if win == 0 { "full".into() } else { win.to_string() }, s.len(), s.iter().min().unwrap(), s.iter().max().unwrap(), s.iter().filter(|&&c| c == 0).count(), min_gap, gaps[gaps.len() / 10], gaps[gaps.len() / 2]);
        }
    }
}
