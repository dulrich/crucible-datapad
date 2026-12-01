// Renders the away frame for fixed scenes with whichever (patched) `ui` it was built against, and
// prints the variant's exact fit counts from that ui's own quote_fits_in.
use feeds::models::{AwayIndex, Orientation, Quote, Region};
use std::process::Command;
use ui::{AwayContent, QuoteBox};

fn area(r: &Region) -> u32 { (r.x1 - r.x0) as u32 * (r.y1 - r.y0) as u32 }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (idx_path, vault, out, token) = (&a[1], &a[2], std::path::PathBuf::from(&a[3]), std::fs::read_to_string(&a[4]).unwrap());
    let idx: AwayIndex = serde_json::from_str(&std::fs::read_to_string(idx_path).unwrap()).unwrap();
    let pool: Vec<Quote> = datapad_feed::away::vault_quotes(std::path::Path::new(vault)).quotes.into_iter().filter(|q| !q.text.trim().is_empty()).collect();
    let f = ui::Fonts::embedded();
    std::fs::create_dir_all(&out).unwrap();
    let find = |s: &str| pool.iter().find(|q| q.text.contains(s)).unwrap().clone();
    let short = find("all defeat is psychological");
    let near = find("Most people resist change");
    let medium = pool.iter().find(|q| (110..=140).contains(&q.text.chars().count()) && !q.text.contains('\n')).unwrap().clone();
    for o in [Orientation::Portrait, Orientation::Landscape] {
        let on = if o == Orientation::Portrait { "portrait" } else { "landscape" };
        // regions ranked by area over images that carry this orientation
        let mut rs: Vec<(&str, Region)> = idx.gallery.iter().filter(|g| g.rev(o).is_some())
            .flat_map(|g| g.regions(o).unwrap_or(&[]).iter().filter(|r| r.valid()).map(move |r| (g.id.as_str(), *r))).collect();
        rs.sort_by_key(|(_, r)| area(r));
        let n = rs.len();
        let scenes = [("large", rs[n - 1], &near), ("mid", rs[n / 2], &medium), ("small", rs[0], &short)];
        let regions: Vec<Region> = rs.iter().map(|x| x.1).collect();
        let imp = pool.iter().filter(|q| ui::quote_fits_in(&f, o, &QuoteBox::Implicit, q)).count();
        let img = pool.iter().filter(|q| regions.iter().any(|r| ui::quote_fits_in(&f, o, &QuoteBox::Region(*r), q))).count();
        let mut rf: Vec<usize> = regions.iter().map(|r| pool.iter().filter(|q| ui::quote_fits_in(&f, o, &QuoteBox::Region(*r), q)).count()).collect();
        rf.sort();
        println!("FIT {on} plain={imp} image={img} pool={} region_fit_min={} median={} tiny(<25)={}", pool.len(), rf[0], rf[rf.len() / 2], rf.iter().filter(|&&x| x < 25).count());
        for (name, (id, r), q) in scenes {
            let pgm = Command::new("curl").args(["-sf", "-H", &format!("Authorization: Bearer {}", token.trim()), &format!("http://127.0.0.1:4791/away/{id}/{on}.pgm")]).output().unwrap().stdout;
            let qb = QuoteBox::Region(r);
            let fits = ui::quote_fits_in(&f, o, &qb, q);
            let c = AwayContent { image: Some(pgm), quote: fits.then(|| q.clone()), quote_box: qb };
            ui::away_with(&f, o, "14:05", &c).surface.write_pgm(&out.join(format!("{on}-{name}.pgm"))).unwrap();
            println!("SCENE {on}-{name} fits={fits} region={:?} quote={:?}", (r.x0, r.y0, r.x1, r.y1), q.text.chars().take(50).collect::<String>());
        }
        let fits = ui::quote_fits_in(&f, o, &QuoteBox::Implicit, &near);
        let c = AwayContent { image: None, quote: fits.then(|| near.clone()), quote_box: QuoteBox::Implicit };
        ui::away_with(&f, o, "14:05", &c).surface.write_pgm(&out.join(format!("{on}-plain.pgm"))).unwrap();
        println!("SCENE {on}-plain fits={fits}");
    }
}
