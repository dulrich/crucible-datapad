//! Away screen content on the device: the cached exporter index (`/away/index.json`), the current
//! orientation's gallery images under `cache/away/`, and the per-entry rotation. Fetching runs on the
//! network worker after a refresh; choosing and loading (file reads only) run on the power-key path.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use feeds::cache::Cache;
use feeds::http::get_with;
use feeds::models::{
    away_image_src, valid_item_id, AwayIndex, GalleryEntry, Orientation as Wire, QuoteAnchor,
    Quotiness, Region,
};
use ui::{AwayContent, QuoteBox};

use crate::config::AwayMode;
use crate::lifecycle::beat;
use crate::logf;

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Cache key of the away index (merged: see [`merge_index`]).
pub const K_AWAY: &str = "away-index";
/// Cache key of the image rev map `{ "<id>-<orientation>": "<rev the file was fetched at>" }`.
pub const K_AWAY_REVS: &str = "away-revs";
/// Image cache subdirectory of the feed cache: `away/<id>-<orientation>.pgm`.
const AWAY_DIR: &str = "away";

/// The wire orientation of the panel orientation (the models type is the exporter's contract).
pub fn wire(o: screen::Orientation) -> Wire {
    match o {
        screen::Orientation::Portrait => Wire::Portrait,
        screen::Orientation::Landscape => Wire::Landscape,
    }
}

fn file_name(id: &str, o: Wire) -> String {
    format!("{id}-{}.pgm", o.name())
}

fn rev_key(id: &str, o: Wire) -> String {
    format!("{id}-{}", o.name())
}

fn regular_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

/// Quote guard: the exporter publishes an empty list for a half it could not read this round (its
/// vault was unreachable). An empty `quotes` or `gallery` in `fresh` keeps the cached one, so one
/// bad round neither blanks the quotes nor evicts the gallery images.
pub fn merge_index(fresh: AwayIndex, cached: Option<AwayIndex>) -> AwayIndex {
    let Some(c) = cached else {
        return fresh;
    };
    AwayIndex {
        gallery: if fresh.gallery.is_empty() {
            c.gallery
        } else {
            fresh.gallery
        },
        quotes: if fresh.quotes.is_empty() {
            c.quotes
        } else {
            fresh.quotes
        },
    }
}

/// Fetch `/away/index.json` into the cache (merged with the cached one). `true` when written.
pub fn fetch_index(cache: &Cache, url: &str, bearer: Option<&str>) -> bool {
    let r = get_with(url, FETCH_TIMEOUT, bearer)
        .map_err(|e| e.to_string())
        .and_then(|resp| resp.text().map(str::to_string).map_err(|e| e.to_string()))
        .and_then(|body| serde_json::from_str::<AwayIndex>(&body).map_err(|e| e.to_string()))
        .and_then(|fresh| {
            let cached = cache
                .read::<AwayIndex>(K_AWAY)
                .ok()
                .flatten()
                .map(|c| c.value);
            let merged = merge_index(fresh, cached);
            let body = serde_json::to_string(&merged).map_err(|e| e.to_string())?;
            cache.write(K_AWAY, &body).map_err(|e| e.to_string())
        });
    beat();
    match r {
        Ok(()) => {
            logf!("fetch {K_AWAY}: ok");
            true
        }
        Err(e) => {
            logf!("fetch {K_AWAY} ({url}): {e}");
            false
        }
    }
}

fn stored_revs(cache: &Cache) -> HashMap<String, String> {
    cache
        .read::<HashMap<String, String>>(K_AWAY_REVS)
        .ok()
        .flatten()
        .map(|c| c.value)
        .unwrap_or_default()
}

/// Fetch one image to `path` (tmp + rename), only if it is a P5 of exactly the panel size.
fn fetch_image(url: &str, bearer: Option<&str>, path: &Path, o: Wire) -> bool {
    let r = get_with(url, FETCH_TIMEOUT, bearer)
        .map_err(|e| e.to_string())
        .and_then(|resp| {
            match ui::parse_pgm(&resp.body) {
                Some((w, h, _)) if (w, h) == o.size() => {}
                _ => return Err(format!("not a {:?} P5", o.size())),
            }
            crate::store::write_image_file(path, &resp.body)
        });
    beat();
    match r {
        Ok(()) => {
            logf!("away image {url}: ok");
            true
        }
        Err(e) => {
            logf!("away image {url}: {e}");
            false
        }
    }
}

/// Fetch the images of `index` for orientation `o` whose stored rev differs (or whose file is
/// gone), into `cache/away/`. At most the index's entries; `stop` is honoured between requests.
pub fn fetch_images(
    cache: &Cache,
    base: &str,
    bearer: Option<&str>,
    index: &AwayIndex,
    o: Wire,
    stop: &AtomicBool,
) {
    let dir = cache.dir().join(AWAY_DIR);
    let before = stored_revs(cache);
    let mut revs = before.clone();
    for g in &index.gallery {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if !valid_item_id(&g.id) {
            logf!("away {:?}: refusing id", g.id);
            continue;
        }
        let Some(rev) = g.rev(o) else {
            continue;
        };
        let key = rev_key(&g.id, o);
        let path = dir.join(file_name(&g.id, o));
        if revs.get(&key).map(String::as_str) == Some(rev) && regular_file(&path) {
            continue;
        }
        let url = format!("{base}/away/{}", away_image_src(&g.id, o));
        if fetch_image(&url, bearer, &path, o) {
            revs.insert(key, rev.to_string());
        }
    }
    let live: HashSet<String> = index
        .gallery
        .iter()
        .flat_map(|g| {
            Wire::ALL
                .into_iter()
                .filter(|&w| g.rev(w).is_some())
                .map(|w| rev_key(&g.id, w))
        })
        .collect();
    revs.retain(|k, _| live.contains(k));
    if revs != before {
        let body = serde_json::to_string(&revs).unwrap_or_else(|_| "{}".into());
        if let Err(e) = cache.write(K_AWAY_REVS, &body) {
            logf!("away: rev store: {e}");
        }
    }
}

/// Eviction selection: the file names in `present` that are not in `keep`.
pub fn stale_away_files(present: &[String], keep: &HashSet<String>) -> Vec<String> {
    present
        .iter()
        .filter(|n| !keep.contains(*n))
        .cloned()
        .collect()
}

/// Remove `cache/away/` files no longer in the index. Runs only for a non-empty gallery list (an
/// empty one is a bad round, never a reason to evict); only regular files directly under the
/// directory, never following symlinks.
pub fn evict_away(cache_dir: &Path, index: &AwayIndex) {
    if index.gallery.is_empty() || crate::lifecycle::handed_back() {
        return;
    }
    let root = cache_dir.join(AWAY_DIR);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    let present: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let keep: HashSet<String> = index
        .gallery
        .iter()
        .filter(|g| valid_item_id(&g.id))
        .flat_map(|g| {
            Wire::ALL
                .into_iter()
                .filter(|&w| g.rev(w).is_some())
                .map(|w| file_name(&g.id, w))
        })
        .collect();
    for n in stale_away_files(&present, &keep) {
        match std::fs::remove_file(root.join(&n)) {
            Ok(()) => logf!("evicted away image {n}"),
            Err(e) => logf!("evict away image {n}: {e}"),
        }
    }
}

/// Legacy-anchor bands: the device-side copies of `TOP_BAND` / `BOTTOM_BAND` in
/// `crates/feed/src/manifest.rs` (the exporter's v1 migration), so a cached 0.3.x index (which
/// carries only `quote`) places exactly as before until the first refresh.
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

/// An image's effective quote state for the current orientation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Quoting {
    /// No quote over this image.
    Off,
    /// Unassessed: the implicit centre block.
    Unassessed,
    /// Valid regions, each with its weight.
    Regions(Vec<Region>),
}

/// The effective quote state of `g` for `o`: its regions when the index carries them (an empty list
/// is no-quote; invalid regions are ignored, and a list with none valid left is no-quote), else the
/// legacy `quote` anchor translated as the exporter migrates v1 (audit M3).
fn quoting(g: &GalleryEntry, o: Wire) -> Quoting {
    match g.regions(o) {
        Some(rs) => {
            let v: Vec<Region> = rs.iter().filter(|r| r.valid()).copied().collect();
            if v.is_empty() {
                Quoting::Off
            } else {
                Quoting::Regions(v)
            }
        }
        None => match g.quote {
            Some(QuoteAnchor::Off) => Quoting::Off,
            Some(QuoteAnchor::Top) => Quoting::Regions(vec![TOP_BAND]),
            Some(QuoteAnchor::Bottom) => Quoting::Regions(vec![BOTTOM_BAND]),
            Some(QuoteAnchor::Centre) | None => Quoting::Unassessed,
        },
    }
}

/// Selection weight of an image: how much it wants a quote (`low 1 / normal 2 / high 3`, absent =
/// normal) under a quote, inverted (`3 / 2 / 1`) for an image shown solo.
fn quotiness_weight(q: Option<Quotiness>, under_quote: bool) -> u32 {
    let w = match q.unwrap_or(Quotiness::Normal) {
        Quotiness::Low => 1,
        Quotiness::Normal => 2,
        Quotiness::High => 3,
    };
    if under_quote {
        w
    } else {
        4 - w
    }
}

/// The weighted rotation order: round `r` lists, in index order, every item whose weight exceeds
/// `r`. Equal weights `w` give the plain index order repeated `w` times (so `slot % n` is the
/// old rotation), and a heavier item recurs more often, spread across the rounds.
fn weighted_order(weights: &[u32]) -> Vec<usize> {
    let max = weights.iter().copied().max().unwrap_or(0);
    (0..max)
        .flat_map(|round| {
            weights
                .iter()
                .enumerate()
                .filter(move |(_, &w)| w > round)
                .map(|(i, _)| i)
        })
        .collect()
}

/// A cached image and what is known about quoting over it.
struct Cand<'a> {
    g: &'a GalleryEntry,
    path: std::path::PathBuf,
    quoting: Quoting,
    /// The cached file was fetched at the index's current rev for this orientation (audit M1):
    /// only then do the index's regions describe the file's pixels.
    rev_ok: bool,
}

/// What the away frame shows on this entry, from the cache only (no network). `mode` is the
/// effective mode (`Mixed` resolves per entry from `next`). A missing asset for the mode falls back
/// (the other half, or `none`) and logs why; a quote that does not fit its box is never shown.
pub fn load_content(
    mode: AwayMode,
    cache: &Cache,
    o: screen::Orientation,
    next: u32,
    fonts: &ui::Fonts,
) -> AwayContent {
    if mode == AwayMode::None {
        return AwayContent::default();
    }
    let eff = mode.resolve(next);
    let wo = wire(o);
    let Some(index) = cache
        .read::<AwayIndex>(K_AWAY)
        .ok()
        .flatten()
        .map(|c| c.value)
    else {
        logf!("away: {mode:?} mode, no cached index; showing none");
        return AwayContent::default();
    };
    let revs = stored_revs(cache);
    let dir = cache.dir().join(AWAY_DIR);
    let cands: Vec<Cand> = index
        .gallery
        .iter()
        .filter(|g| valid_item_id(&g.id) && g.rev(wo).is_some())
        .map(|g| Cand {
            g,
            path: dir.join(file_name(&g.id, wo)),
            quoting: quoting(g, wo),
            rev_ok: revs.get(&rev_key(&g.id, wo)).map(String::as_str) == g.rev(wo),
        })
        .filter(|c| regular_file(&c.path))
        .collect();
    // Image pool: under a quote only rev-matched images with room for one (explicit or implicit
    // region); solo, every cached image (a stale file may still show bare).
    let pool: Vec<&Cand> = match eff {
        AwayMode::GalleryQuote => cands
            .iter()
            .filter(|c| c.rev_ok && c.quoting != Quoting::Off)
            .collect(),
        AwayMode::Gallery => cands.iter().collect(),
        _ => Vec::new(),
    };
    let weights: Vec<u32> = pool
        .iter()
        .map(|c| quotiness_weight(c.g.quotiness(wo), eff == AwayMode::GalleryQuote))
        .collect();
    let order = weighted_order(&weights);
    let slot = next as usize;
    let picked = (!order.is_empty()).then(|| pool[order[slot % order.len()]]);
    let image = picked.and_then(|c| {
        let bytes = std::fs::read(&c.path).ok()?;
        match ui::parse_pgm(&bytes) {
            Some((w, h, _)) if (w, h) == wo.size() => Some(bytes),
            _ => {
                logf!("away: {} is not a {:?} P5", c.path.display(), wo.size());
                None
            }
        }
    });

    let all_quotes = index
        .quotes
        .iter()
        .filter(|q| !q.text.trim().is_empty())
        .count();
    let fitting = |b: &QuoteBox| -> Vec<&feeds::models::Quote> {
        index
            .quotes
            .iter()
            .filter(|q| ui::quote_fits_in(fonts, o, b, q))
            .collect()
    };
    let implicit = if eff.wants_quote() {
        fitting(&QuoteBox::Implicit)
    } else {
        Vec::new()
    };
    let too_long = all_quotes - implicit.len();
    if eff.wants_quote() && too_long > 0 {
        logf!(
            "away: skipped {too_long} of {all_quotes} quotes as too long for {}",
            wo.name()
        );
    }
    let mut quote = None;
    let mut quote_box = QuoteBox::Implicit;
    if eff.wants_quote() {
        match (&image, picked) {
            (Some(_), Some(c)) => {
                // The image's boxes by weight: the rotation's pick first, then the rest by weight.
                let boxes: Vec<(QuoteBox, u32)> = match &c.quoting {
                    Quoting::Regions(rs) => rs
                        .iter()
                        .map(|r| (QuoteBox::Region(*r), r.weight as u32))
                        .collect(),
                    _ => vec![(QuoteBox::Implicit, 1)],
                };
                let bw: Vec<u32> = boxes.iter().map(|b| b.1).collect();
                let border = weighted_order(&bw);
                // One pass over the image rotation advances the region pick (`lap`).
                let lap = slot / order.len().max(1);
                let first = border[lap % border.len()];
                let mut tries = vec![first];
                let mut rest: Vec<usize> = (0..boxes.len()).filter(|&i| i != first).collect();
                rest.sort_by_key(|&i| std::cmp::Reverse(boxes[i].1));
                tries.extend(rest);
                for i in tries {
                    let b = boxes[i].0;
                    let fit = if b == QuoteBox::Implicit {
                        implicit.clone()
                    } else {
                        fitting(&b)
                    };
                    if !fit.is_empty() {
                        quote = Some(fit[slot % fit.len()].clone());
                        quote_box = b;
                        break;
                    }
                }
                if quote.is_none() && all_quotes > 0 {
                    logf!("away: no quote fits any region of the image; showing the image only");
                }
            }
            _ => {
                if !implicit.is_empty() {
                    quote = Some(implicit[slot % implicit.len()].clone());
                }
            }
        }
    }
    if eff.wants_image() && image.is_none() {
        logf!(
            "away: {eff:?} mode, no cached image for {}; showing {}",
            wo.name(),
            if quote.is_some() {
                "the quote only"
            } else {
                "none"
            }
        );
    }
    if eff.wants_quote() && quote.is_none() {
        logf!(
            "away: {eff:?} mode, no cached quote; showing {}",
            if image.is_some() {
                "the image only"
            } else {
                "none"
            }
        );
    }
    AwayContent {
        image,
        quote,
        quote_box,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::Quote;
    use std::path::PathBuf;
    use ui::Fonts;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-away-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn entry(id: &str, p: bool, l: bool) -> GalleryEntry {
        GalleryEntry {
            id: id.into(),
            portrait: p.then(|| "aaaa".into()),
            landscape: l.then(|| "bbbb".into()),
            ..GalleryEntry::default()
        }
    }

    fn quote(t: &str) -> Quote {
        Quote {
            text: t.into(),
            who: "w".into(),
            source: None,
        }
    }

    fn pgm(o: Wire) -> Vec<u8> {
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
            let mut b = pgm(Wire::Portrait);
            *b.last_mut().unwrap() = 10 + i as u8;
            std::fs::write(dir.join(format!("{}-portrait.pgm", g.id)), b).unwrap();
            let mut bl = pgm(Wire::Landscape);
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

    const P: screen::Orientation = screen::Orientation::Portrait;
    const L: screen::Orientation = screen::Orientation::Landscape;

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
            quoting(&g, Wire::Portrait)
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
            quoting(&g, Wire::Portrait),
            Quoting::Regions(vec![TOP_BAND])
        );
        assert_eq!(
            quoting(&g, Wire::Landscape),
            Quoting::Off,
            "a legacy anchor only speaks for an orientation without regions"
        );
        g.portrait_regions = Some(vec![]);
        assert_eq!(quoting(&g, Wire::Portrait), Quoting::Off);
        let bad = Region { x1: 0, ..TOP_BAND };
        g.portrait_regions = Some(vec![bad, BOTTOM_BAND]);
        assert_eq!(
            quoting(&g, Wire::Portrait),
            Quoting::Regions(vec![BOTTOM_BAND]),
            "invalid regions are ignored"
        );
        g.portrait_regions = Some(vec![bad]);
        assert_eq!(quoting(&g, Wire::Portrait), Quoting::Off);
    }

    #[test]
    fn cached_legacy_index_places_and_filters_as_before() {
        let mut off = entry("off", true, true);
        off.quote = Some(QuoteAnchor::Off);
        let mut bottom = entry("bottom", true, true);
        bottom.quote = Some(QuoteAnchor::Bottom);
        let idx = AwayIndex {
            gallery: vec![off, bottom, entry("plain", true, true)],
            quotes: vec![quote("q")],
        };
        let (d, cache) = seed("legacy", &idx, &[]);
        let f = Fonts::embedded();
        let mut seen = HashSet::new();
        for n in 0..12 {
            let c = load_content(AwayMode::GalleryQuote, &cache, P, n, &f);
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
            .map(|n| load_content(AwayMode::Gallery, &cache, P, n, &f))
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
            gallery: vec![none, stale, ok, entry("open", true, true)],
            quotes: vec![quote("q")],
        };
        let (d, cache) = seed("pool", &idx, &["stale"]);
        let f = Fonts::embedded();
        let under: HashSet<_> = (0..24)
            .map(|n| load_content(AwayMode::GalleryQuote, &cache, P, n, &f))
            .inspect(|c| assert!(c.quote.is_some()))
            .filter_map(|c| which(&c))
            .collect();
        assert_eq!(under, HashSet::from([2, 3]), "no-quote and stale excluded");
        let solo: Vec<_> = (0..24)
            .map(|n| load_content(AwayMode::Gallery, &cache, P, n, &f))
            .collect();
        assert!(solo.iter().all(|c| c.quote.is_none()));
        let solo: HashSet<_> = solo.iter().filter_map(which).collect();
        assert_eq!(solo, HashSet::from([0, 1, 2, 3]), "gallery keeps them all");
        // Every image rev-mismatched: nothing may carry a quote, so the quote shows alone.
        let (d2, stale_all) = seed("pool-stale", &idx, &["none", "stale", "ok", "open"]);
        let c = load_content(AwayMode::GalleryQuote, &stale_all, P, 0, &f);
        assert!(c.image.is_none() && c.quote.is_some());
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
            gallery: vec![lo, hi],
            quotes: vec![quote("q")],
        };
        let (d, cache) = seed("quotiness", &idx, &[]);
        let f = Fonts::embedded();
        let count = |m: AwayMode| {
            let mut c = [0usize; 2];
            for n in 0..400 {
                c[which(&load_content(m, &cache, P, n, &f)).unwrap() as usize] += 1;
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
            gallery: vec![a, b],
            quotes: vec![quote("q")],
        };
        let (d, cache) = seed("quotiness-orient", &idx, &[]);
        let f = Fonts::embedded();
        let count = |m: AwayMode, o: screen::Orientation| {
            let mut c = [0usize; 2];
            for n in 0..400 {
                c[which(&load_content(m, &cache, o, n, &f)).unwrap() as usize] += 1;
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
            let c = load_content(AwayMode::GalleryQuote, &cache, P, n, &f);
            assert!(c.image.is_some());
            let q = c.quote.expect("a short quote fits a band");
            assert!(matches!(c.quote_box, QuoteBox::Region(_)));
            assert!(ui::quote_fits_in(&f, P, &c.quote_box, &q), "n={n}");
            if !seen.contains(&c.quote_box) {
                seen.push(c.quote_box);
            }
        }
        assert_eq!(seen.len(), 2, "both regions get used");
        // Only quotes too long for any region: the image shows bare, never a clipped quote.
        let only_long = AwayIndex {
            gallery: idx.gallery.clone(),
            quotes: vec![long_quote()],
        };
        cache
            .write(K_AWAY, &serde_json::to_string(&only_long).unwrap())
            .unwrap();
        let c = load_content(AwayMode::GalleryQuote, &cache, P, 0, &f);
        assert!(c.image.is_some() && c.quote.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mixed_mode_shows_all_three_kinds() {
        let idx = AwayIndex {
            gallery: vec![entry("a", true, true), entry("b", true, true)],
            quotes: vec![quote("q")],
        };
        let (d, cache) = seed("mixed", &idx, &[]);
        let f = Fonts::embedded();
        let kinds: HashSet<_> = (0..40)
            .map(|n| {
                let c = load_content(AwayMode::Mixed, &cache, P, n, &f);
                assert_eq!(c, load_content(AwayMode::Mixed, &cache, P, n, &f));
                (c.image.is_some(), c.quote.is_some())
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
        let p = screen::Orientation::Portrait;
        // Nothing cached: gallery falls back to none, gallery+quote to the quote.
        assert_eq!(
            load_content(AwayMode::Gallery, &cache, p, 0, &Fonts::embedded()),
            AwayContent::default()
        );
        let c = load_content(AwayMode::GalleryQuote, &cache, p, 1, &Fonts::embedded());
        assert!(c.image.is_none());
        assert_eq!(c.quote.unwrap().text, "q1", "blank quotes are skipped");
        // Cached: b and c have portrait files, a does not -> [b, c]; next=1 -> c.
        let dir = d.join("away");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b-portrait.pgm"), pgm(Wire::Portrait)).unwrap();
        std::fs::write(dir.join("c-portrait.pgm"), b"P5\n1 1\n255\n\x00").unwrap();
        std::fs::write(dir.join("a-landscape.pgm"), pgm(Wire::Landscape)).unwrap();
        let c = load_content(AwayMode::Gallery, &cache, p, 0, &Fonts::embedded());
        assert_eq!(c.image.unwrap(), pgm(Wire::Portrait));
        let c = load_content(AwayMode::Gallery, &cache, p, 1, &Fonts::embedded());
        assert!(c.image.is_none(), "wrong-size file is refused");
        assert_eq!(
            load_content(AwayMode::None, &cache, p, 0, &Fonts::embedded()),
            AwayContent::default()
        );
        // No index at all.
        let empty = Cache::new(tmp("load-empty"));
        assert_eq!(
            load_content(AwayMode::Quote, &empty, p, 0, &Fonts::embedded()),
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
        for o in [
            screen::Orientation::Portrait,
            screen::Orientation::Landscape,
        ] {
            let seen: Vec<String> = (0..4)
                .map(|n| {
                    let c = load_content(AwayMode::Quote, &cache, o, n, &f);
                    let q = c.quote.expect("a fitting quote exists");
                    assert!(ui::quote_fits(&f, o, &q));
                    q.text
                })
                .collect();
            assert_eq!(seen, ["short one", "short two", "short one", "short two"]);
        }
        // Only non-fitting quotes: none is shown.
        let only = AwayIndex {
            gallery: vec![],
            quotes: vec![long_quote()],
        };
        cache
            .write(K_AWAY, &serde_json::to_string(&only).unwrap())
            .unwrap();
        let c = load_content(
            AwayMode::Quote,
            &cache,
            screen::Orientation::Portrait,
            0,
            &f,
        );
        assert!(c.quote.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_lists_keep_the_cached_ones() {
        let cached = AwayIndex {
            gallery: vec![entry("a", true, true)],
            quotes: vec![quote("q")],
        };
        let only_gallery = AwayIndex {
            gallery: vec![entry("z", true, false)],
            quotes: vec![],
        };
        let m = merge_index(only_gallery.clone(), Some(cached.clone()));
        assert_eq!(m.gallery, only_gallery.gallery, "fresh gallery wins");
        assert_eq!(m.quotes, cached.quotes, "empty quotes keep the cached");
        let m = merge_index(AwayIndex::default(), Some(cached.clone()));
        assert_eq!(m, cached);
        assert_eq!(
            merge_index(AwayIndex::default(), None),
            AwayIndex::default()
        );
    }

    #[test]
    fn eviction_keeps_indexed_files_and_ignores_empty_gallery() {
        let d = tmp("evict");
        let dir = d.join("away");
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a-portrait.pgm", "a-landscape.pgm", "gone-portrait.pgm"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        std::fs::create_dir_all(dir.join("sub-portrait.pgm")).unwrap();
        std::fs::write(d.join("reading-index.json"), b"{}").unwrap();
        evict_away(
            &d,
            &AwayIndex {
                gallery: vec![],
                quotes: vec![quote("q")],
            },
        );
        assert!(
            dir.join("gone-portrait.pgm").exists(),
            "empty gallery evicts nothing"
        );
        let idx = AwayIndex {
            gallery: vec![entry("a", true, false)],
            quotes: vec![],
        };
        // Storage handed back to USB: no eviction at all.
        let marker = d.join("usb-marker");
        crate::lifecycle::test_marker(&marker);
        crate::lifecycle::mark_handback().unwrap();
        evict_away(&d, &idx);
        assert!(
            dir.join("gone-portrait.pgm").exists(),
            "marker: no eviction"
        );
        crate::lifecycle::clear_stale_marker();
        evict_away(&d, &idx);
        assert!(dir.join("a-portrait.pgm").exists());
        assert!(!dir.join("gone-portrait.pgm").exists());
        assert!(
            !dir.join("a-landscape.pgm").exists(),
            "orientation without a rev"
        );
        assert!(
            dir.join("sub-portrait.pgm").is_dir(),
            "directories are never removed"
        );
        assert!(d.join("reading-index.json").exists());
        let keep: HashSet<String> = ["x".to_string()].into();
        assert_eq!(stale_away_files(&["x".into(), "y".into()], &keep), ["y"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
