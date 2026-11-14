//! Away screen content on the device: the cached exporter index (`/away/index.json`), the current
//! orientation's gallery images under `cache/away/`, and the per-entry rotation. Fetching runs on the
//! network worker after a refresh; choosing and loading (file reads only) run on the power-key path.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use feeds::cache::{write_atomic, Cache};
use feeds::http::get_with;
use feeds::models::{away_image_src, valid_item_id, AwayIndex, Orientation as Wire, QuoteAnchor};
use ui::AwayContent;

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
            let dir = path.parent().ok_or("no parent")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            write_atomic(path, &resp.body).map_err(|e| e.to_string())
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
    if index.gallery.is_empty() {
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

/// Which gallery image and quote to show (indices into the available lists).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub image: Option<usize>,
    pub quote: Option<usize>,
}

/// Rotation: entry `next` picks `next % n` of each wanted list; a wanted list that is empty gives
/// `None` (the caller falls back to the half that exists, or to `none`).
pub fn select(mode: AwayMode, next: u32, n_images: usize, n_quotes: usize) -> Selection {
    let pick = |wanted: bool, n: usize| (wanted && n > 0).then(|| next as usize % n);
    Selection {
        image: pick(mode.wants_image(), n_images),
        quote: pick(mode.wants_quote(), n_quotes),
    }
}

/// What the away frame shows on this entry, from the cache only (no network). A missing asset for
/// the mode falls back (the other half, or `none`) and logs why.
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
    let dir = cache.dir().join(AWAY_DIR);
    let paths: Vec<_> = index
        .gallery
        .iter()
        .filter(|g| valid_item_id(&g.id) && g.rev(wo).is_some())
        .map(|g| (g, dir.join(file_name(&g.id, wo))))
        .filter(|(_, p)| regular_file(p))
        .collect();
    let all_quotes = index
        .quotes
        .iter()
        .filter(|q| !q.text.trim().is_empty())
        .count();
    let quotes: Vec<_> = index
        .quotes
        .iter()
        .filter(|q| ui::quote_fits(fonts, o, q))
        .collect();
    let too_long = all_quotes - quotes.len();
    if too_long > 0 {
        logf!(
            "away: skipped {too_long} of {all_quotes} quotes as too long for {}",
            wo.name()
        );
    }
    let sel = select(mode, next, paths.len(), quotes.len());
    let picked = sel.image.map(|i| &paths[i]);
    let image = picked.and_then(|(_, path)| {
        let bytes = std::fs::read(path).ok()?;
        match ui::parse_pgm(&bytes) {
            Some((w, h, _)) if (w, h) == wo.size() => Some(bytes),
            _ => {
                logf!("away: {} is not a {:?} P5", path.display(), wo.size());
                None
            }
        }
    });
    let anchor = match (&image, picked) {
        (Some(_), Some((g, _))) => g.quote.unwrap_or(QuoteAnchor::Centre),
        _ => QuoteAnchor::Centre,
    };
    let mut quote = sel.quote.map(|i| quotes[i].clone());
    if anchor == QuoteAnchor::Off && quote.is_some() {
        logf!("away: image is marked quote off; showing the image only");
        quote = None;
    }
    if mode.wants_image() && image.is_none() {
        logf!(
            "away: {mode:?} mode, no cached image for {}; showing {}",
            wo.name(),
            if quote.is_some() {
                "the quote only"
            } else {
                "none"
            }
        );
    }
    if mode.wants_quote() && quote.is_none() {
        logf!(
            "away: {mode:?} mode, no cached quote; showing {}",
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
        anchor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::{GalleryEntry, Quote};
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

    #[test]
    fn rotation_wraps_and_falls_back() {
        let m = AwayMode::GalleryQuote;
        assert_eq!(
            select(m, 0, 3, 2),
            Selection {
                image: Some(0),
                quote: Some(0)
            }
        );
        assert_eq!(
            select(m, 4, 3, 2),
            Selection {
                image: Some(1),
                quote: Some(0)
            }
        );
        assert_eq!(
            select(m, u32::MAX, 3, 2).image,
            Some((u32::MAX as usize) % 3)
        );
        assert_eq!(
            select(m, 5, 0, 2),
            Selection {
                image: None,
                quote: Some(1)
            }
        );
        assert_eq!(
            select(m, 5, 3, 0),
            Selection {
                image: Some(2),
                quote: None
            }
        );
        assert_eq!(
            select(AwayMode::Gallery, 5, 3, 2).quote,
            None,
            "unwanted half"
        );
        assert_eq!(
            select(AwayMode::Quote, 5, 3, 2).image,
            None,
            "unwanted half"
        );
        assert_eq!(
            select(AwayMode::None, 5, 3, 2),
            Selection {
                image: None,
                quote: None
            }
        );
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
    fn load_carries_the_anchor_and_off_drops_the_quote() {
        let d = tmp("anchor");
        let cache = Cache::new(&d);
        let mut a = entry("a", true, true);
        a.quote = Some(QuoteAnchor::Bottom);
        let mut b = entry("b", true, true);
        b.quote = Some(QuoteAnchor::Off);
        let idx = AwayIndex {
            gallery: vec![a, b, entry("c", true, true)],
            quotes: vec![quote("q")],
        };
        cache
            .write(K_AWAY, &serde_json::to_string(&idx).unwrap())
            .unwrap();
        let dir = d.join("away");
        std::fs::create_dir_all(&dir).unwrap();
        for id in ["a", "b", "c"] {
            std::fs::write(dir.join(format!("{id}-portrait.pgm")), pgm(Wire::Portrait)).unwrap();
        }
        let p = screen::Orientation::Portrait;
        let f = Fonts::embedded();
        let c = load_content(AwayMode::GalleryQuote, &cache, p, 0, &f);
        assert_eq!(c.anchor, QuoteAnchor::Bottom);
        assert_eq!(c.quote.unwrap().text, "q");
        let c = load_content(AwayMode::GalleryQuote, &cache, p, 1, &f);
        assert_eq!(c.anchor, QuoteAnchor::Off);
        assert!(
            c.image.is_some() && c.quote.is_none(),
            "off shows the image bare"
        );
        let c = load_content(AwayMode::GalleryQuote, &cache, p, 2, &f);
        assert_eq!(
            c.anchor,
            QuoteAnchor::Centre,
            "no entry anchor means centre"
        );
        assert!(c.quote.is_some());
        let c = load_content(AwayMode::Quote, &cache, p, 0, &f);
        assert!(c.image.is_none());
        assert_eq!(c.anchor, QuoteAnchor::Centre, "no image, centre");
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
