// Writes the markdown review list of quotes that do not fit the plain (no-image) layout in at
// least one orientation, at the shipped 54px size, with the vault note each came from.
use feeds::models::{Orientation, Quote};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use ui::QuoteBox;

fn md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { md_files(&p, out) } else if p.extension().is_some_and(|x| x == "md") { out.push(p) }
    }
}
fn lines(f: &ui::Fonts, o: Orientation, q: &Quote) -> usize {
    let w = if o == Orientation::Portrait { 1072 - 220 } else { 1000 };
    f.wrap(ui::Weight::Medium, q.text.trim(), 54.0, w).len()
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let vault = Path::new(&a[1]);
    let f = ui::Fonts::embedded();
    let pool = datapad_feed::away::vault_quotes(vault).quotes;
    let mut files = vec![];
    md_files(&vault.join("quotes"), &mut files);
    md_files(&vault.join("daily/day"), &mut files);
    let docs: Vec<(PathBuf, String)> = files.into_iter().filter(|p| p.to_string_lossy().contains("3-2-1") || p.starts_with(vault.join("quotes")))
        .filter_map(|p| Some((p.clone(), std::fs::read_to_string(&p).ok()?))).collect();
    let fits = |o, q: &Quote| ui::quote_fits_in(&f, o, &QuoteBox::Implicit, q);
    let mut long: Vec<(usize, usize, usize, &Quote)> = pool.iter().filter(|q| !q.text.trim().is_empty())
        .filter(|q| !fits(Orientation::Portrait, q) || !fits(Orientation::Landscape, q))
        .map(|q| { let (p, l) = (lines(&f, Orientation::Portrait, q), lines(&f, Orientation::Landscape, q)); (l.saturating_sub(7).max(p.saturating_sub(10)), p, l, q) })
        .collect();
    long.sort_by_key(|x| (x.0, x.3.text.len()));
    let bands = [(1, 2, "1–2 lines over (near miss: trim a clause)"), (3, 5, "3–5 lines over (cut to the core sentence or two)"), (6, 10, "6–10 lines over (excerpt needed)"), (11, usize::MAX, "11+ lines over (passage: excerpt or drop)")];
    let both = long.iter().filter(|x| !fits(Orientation::Portrait, x.3)).count();
    let mut s = String::new();
    writeln!(s, "# Long quotes: editorial review\n\nGenerated 2026-12-01 from the vault's 3-2-1 quote pool ({} quotes after dedupe) by the quote-rotation spike (`docs/spikes/quote-rotation/spike-src/long_doc.rs`), at the shipped away layout: 54 px text, plain no-image box {} px wide by 10 lines in portrait and 1000 px wide by 7 lines in landscape. Any image region is the same size or smaller, so a quote that misses the plain box never shows over an image either.\n", pool.len(), 1072 - 220).unwrap();
    writeln!(s, "{} quotes miss the plain box in at least one orientation; {} of them miss in portrait too (so never show at all). The rest fit portrait (≤ 10 lines) but not landscape (≤ 7 lines). \"Over\" below is the worse orientation's excess over its line limit; each entry gives the lines needed as portrait/landscape, the character count, and the note it came from.\n", long.len(), both).unwrap();
    for (lo, hi, title) in bands {
        let v: Vec<_> = long.iter().filter(|x| x.0 >= lo && x.0 <= hi).collect();
        writeln!(s, "## {title} — {}\n", v.len()).unwrap();
        for (over, p, l, q) in v {
            let key: String = q.text.trim().chars().take(40).collect();
            let key = key.split('\n').next().unwrap_or("").to_string();
            let src = docs.iter().find(|(_, t)| t.contains(&key)).map(|(p, _)| p.strip_prefix(vault).unwrap().display().to_string()).unwrap_or_else(|| "(note not located)".into());
            writeln!(s, "### {} — {over} over ({p}/{l} lines, {} chars)\n", q.who, q.text.chars().count()).unwrap();
            writeln!(s, "`{src}`{}\n", q.source.as_deref().map(|x| format!(" · *{}*", x.trim())).unwrap_or_default()).unwrap();
            for line in q.text.trim().lines() { writeln!(s, "> {}", line.trim()).unwrap(); }
            writeln!(s).unwrap();
        }
    }
    print!("{s}");
}
