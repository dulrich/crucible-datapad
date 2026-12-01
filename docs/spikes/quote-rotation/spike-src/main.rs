// Spike: replay the device's away quote pick (crates/datapad/src/away.rs load_content) over the
// live gallery + the full quote pool, daily window 120, and count how often each quote shows.
use feeds::models::{AwayIndex, Orientation, Quotiness};
use std::collections::HashMap;
use ui::QuoteBox;

fn weighted_order(w: &[u32]) -> Vec<usize> {
    let max = w.iter().copied().max().unwrap_or(0);
    (0..max).flat_map(|r| w.iter().enumerate().filter(move |(_, &x)| x > r).map(|(i, _)| i)).collect()
}
fn mix_resolve(next: u32) -> u8 {
    // mirror of config::mix32 is private; approximate Mixed with a fixed 50/30/20 via next%10
    match next % 10 { 0..=4 => 0, 5..=7 => 1, _ => 2 } // 0 gq, 1 gallery, 2 quote
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let idx: AwayIndex = serde_json::from_str(&std::fs::read_to_string(&args[1]).unwrap()).unwrap();
    let vault = std::path::Path::new(&args[2]);
    let o = if args.get(3).map(String::as_str) == Some("landscape") { Orientation::Landscape } else { Orientation::Portrait };
    let mode = args.get(4).cloned().unwrap_or("gq".into());
    let fonts = ui::Fonts::embedded();
    let pool = datapad_feed::away::vault_quotes(vault).quotes;
    let target = pool.iter().position(|q| q.text.contains("all defeat is psychological"));
    println!("pool {} quotes; target index {:?}", pool.len(), target);
    // image pool (assume every cached file rev-matched)
    let cands: Vec<(Vec<QuoteBox>, Vec<u32>, u32)> = idx.gallery.iter().filter(|g| g.rev(o).is_some()).filter_map(|g| {
        let (boxes, bw) = match g.regions(o) {
            Some(rs) => {
                let v: Vec<_> = rs.iter().filter(|r| r.valid()).copied().collect();
                if v.is_empty() { return None; }
                (v.iter().map(|r| QuoteBox::Region(*r)).collect(), v.iter().map(|r| r.weight as u32).collect())
            }
            None => (vec![QuoteBox::Implicit], vec![1]),
        };
        let w = match g.quotiness(o).unwrap_or(Quotiness::Normal) { Quotiness::Low => 1, Quotiness::Normal => 2, Quotiness::High => 3 };
        Some((boxes, bw, w))
    }).collect();
    let order = weighted_order(&cands.iter().map(|c| c.2).collect::<Vec<_>>());
    println!("{} quotable images, order len {}", cands.len(), order.len());
    // per-box fit sizes over the whole pool
    let mut sizes = vec![];
    for c in &cands { for b in &c.0 { sizes.push(pool.iter().filter(|q| ui::quote_fits_in(&fonts, o, b, q)).count()); } }
    sizes.sort();
    println!("region fit counts over full pool (sorted): {:?}", sizes);
    println!("implicit fit: {}", pool.iter().filter(|q| ui::quote_fits_in(&fonts, o, &QuoteBox::Implicit, q)).count());
    let mut shows: HashMap<usize, u32> = HashMap::new();
    let (days, per_day) = (700i64, 12u32);
    let mut slot: u32 = 0;
    let mut total = 0u32;
    for day in 20000..20000 + days {
        let n = 120usize;
        let len = pool.len();
        let off = (day * n as i64).rem_euclid(len as i64) as usize;
        let win: Vec<usize> = (0..n).map(|i| (off + i) % len).collect();
        for _ in 0..per_day {
            let eff = if mode == "mixed" { mix_resolve(slot) } else { 0 };
            let s = slot as usize;
            slot += 1;
            let pick = |b: &QuoteBox| -> Vec<usize> { win.iter().copied().filter(|&i| ui::quote_fits_in(&fonts, o, b, &pool[i])).collect() };
            let q = match eff {
                1 => None,
                2 => { let f = pick(&QuoteBox::Implicit); (!f.is_empty()).then(|| f[s % f.len()]) }
                _ => {
                    let c = &cands[order[s % order.len()]];
                    let border = weighted_order(&c.1);
                    let lap = s / order.len();
                    let first = border[lap % border.len()];
                    let mut tries = vec![first];
                    let mut rest: Vec<usize> = (0..c.0.len()).filter(|&i| i != first).collect();
                    rest.sort_by_key(|&i| std::cmp::Reverse(c.1[i]));
                    tries.extend(rest);
                    tries.into_iter().find_map(|i| { let f = pick(&c.0[i]); (!f.is_empty()).then(|| f[s % f.len()]) })
                }
            };
            if let Some(q) = q { *shows.entry(q).or_default() += 1; total += 1; }
        }
    }
    let mut v: Vec<_> = shows.into_iter().collect();
    v.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
    println!("{total} quote shows over {days} days; {} distinct quotes ever shown; uniform share = 1/{}", v.len(), pool.len());
    for (i, c) in v.iter().take(12) { println!("{:5} ({:.2}%, 1/{:.0}) {:?}", c, 100.0 * *c as f64 / total as f64, total as f64 / *c as f64, pool[*i].text.chars().take(60).collect::<String>()); }
    if let Some(t) = target { let c = v.iter().find(|x| x.0 == t).map_or(0, |x| x.1); println!("TARGET: {c} shows = 1/{:.0}; rank {}", total as f64 / c.max(1) as f64, v.iter().position(|x| x.0 == t).map_or(0, |p| p + 1)); }
}
