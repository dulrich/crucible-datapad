//! Fetching the away index and the gallery images, and evicting the images the index dropped.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use feeds::cache::Cache;
use feeds::models::{away_image_src, valid_item_id, AwayIndex, Orientation};

use super::sets::write_sets;
use super::{file_name, regular_file, rev_key, stored_revs, AWAY_DIR, K_AWAY, K_AWAY_REVS};
use crate::logf;
use crate::net::Transport;
use crate::store::{fetch_to, write_image_file, Source, What};

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Quote guard: the exporter publishes an empty list for a half it could not read this round (its
/// vault was unreachable). An empty `quotes` or `gallery` in `fresh` keeps the cached one, so one
/// bad round neither blanks the quotes nor evicts the gallery images.
pub fn merge_index(fresh: AwayIndex, cached: Option<AwayIndex>) -> AwayIndex {
    let Some(c) = cached else {
        return fresh;
    };
    let keep_cached = fresh.quotes.is_empty();
    AwayIndex {
        gallery: if fresh.gallery.is_empty() {
            c.gallery
        } else {
            fresh.gallery
        },
        // `sets` describes `quotes`, so it always travels with whichever side is kept
        quotes: if keep_cached { c.quotes } else { fresh.quotes },
        sets: if keep_cached { c.sets } else { fresh.sets },
    }
}

/// Fetch `/away/index.json` into the cache (merged with the cached one). `true` when written.
pub fn fetch_index(
    http: &mut Transport,
    cache: &Cache,
    url: &str,
    bearer: Option<&str>,
    stop: &AtomicBool,
) -> bool {
    let from = Source {
        url,
        bearer,
        timeout: FETCH_TIMEOUT,
    };
    fetch_to(http, from, stop, What::Feed(K_AWAY), |resp| {
        let body = resp.text().map_err(|e| e.to_string())?;
        let fresh = serde_json::from_str(body).map_err(|e| e.to_string())?;
        store_index(cache, &merge_index(fresh, cache.value(K_AWAY)))
    })
}

/// Write the merged index, then its `sets` sidecar. The index is the truth and goes first: a failed sidecar write leaves Settings one fetch behind it, never ahead.
fn store_index(cache: &Cache, merged: &AwayIndex) -> Result<(), String> {
    let body = serde_json::to_string(merged).map_err(|e| e.to_string())?;
    cache.write(K_AWAY, &body).map_err(|e| e.to_string())?;
    write_sets(cache, merged)
}

/// Fetch one image to `path` (tmp + rename), only if it is a P5 of exactly the panel size.
fn fetch_image(
    http: &mut Transport,
    url: &str,
    bearer: Option<&str>,
    path: &Path,
    o: Orientation,
    stop: &AtomicBool,
) -> bool {
    let from = Source {
        url,
        bearer,
        timeout: FETCH_TIMEOUT,
    };
    fetch_to(http, from, stop, What::Image("away image"), |resp| {
        match ui::parse_pgm(&resp.body) {
            Some((w, h, _)) if (w, h) == o.size() => {}
            _ => return Err(format!("not a {:?} P5", o.size())),
        }
        write_image_file(path, &resp.body)
    })
}

/// Fetch the images of `index` for orientation `o` whose stored rev differs (or whose file is
/// gone), into `cache/away/`. At most the index's entries; `stop` is honoured between requests.
pub fn fetch_images(
    http: &mut Transport,
    cache: &Cache,
    base: &str,
    bearer: Option<&str>,
    index: &AwayIndex,
    o: Orientation,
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
        if fetch_image(http, &url, bearer, &path, o, stop) {
            revs.insert(key, rev.to_string());
        }
    }
    let live: HashSet<String> = index
        .gallery
        .iter()
        .flat_map(|g| {
            Orientation::ALL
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
    // Refused (handed back): return early, nothing removed.
    let _ = crate::lifecycle::guarded_remove(|| evict_stale_away(cache_dir, index));
}

fn evict_stale_away(cache_dir: &Path, index: &AwayIndex) {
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
            Orientation::ALL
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::test_support::{entry, qs, quote, tmp};
    use crate::away::{cached_sets, K_AWAY_SETS};

    #[test]
    fn empty_lists_keep_the_cached_ones() {
        let cached = AwayIndex {
            sets: vec![feeds::models::QuoteSet {
                id: "321-quotes".into(),
                label: "3-2-1 quotes".into(),
                count: 1,
            }],
            gallery: vec![entry("a", true, true)],
            quotes: vec![quote("q")],
        };
        let only_gallery = AwayIndex {
            sets: Vec::new(),
            gallery: vec![entry("z", true, false)],
            quotes: vec![],
        };
        let m = merge_index(only_gallery.clone(), Some(cached.clone()));
        assert_eq!(m.gallery, only_gallery.gallery, "fresh gallery wins");
        assert_eq!(m.quotes, cached.quotes, "empty quotes keep the cached");
        assert_eq!(m.sets, cached.sets, "sets travel with the kept quotes");
        let fresh = AwayIndex {
            quotes: vec![quote("f")],
            ..AwayIndex::default()
        };
        let m = merge_index(fresh.clone(), Some(cached.clone()));
        assert_eq!(
            (m.quotes, m.sets),
            (fresh.quotes, fresh.sets),
            "fresh quotes, fresh sets"
        );
        let m = merge_index(AwayIndex::default(), Some(cached.clone()));
        assert_eq!(m, cached);
        assert_eq!(
            merge_index(AwayIndex::default(), None),
            AwayIndex::default()
        );
    }

    #[test]
    fn a_failed_sidecar_write_leaves_the_sets_behind_the_index_never_ahead() {
        let d = tmp("order");
        let cache = Cache::new(&d);
        let index = |id: &str| AwayIndex {
            sets: vec![qs(id)],
            quotes: vec![quote(id)],
            ..AwayIndex::default()
        };
        let stored = || (cache.value::<AwayIndex>(K_AWAY), cached_sets(&cache));
        store_index(&cache, &index("one")).unwrap();
        // A directory in the place of the temporary file fails that file's write alone.
        let block = |key: &str| d.join(format!("{key}.json.tmp"));
        std::fs::create_dir(block(K_AWAY_SETS)).unwrap();
        assert!(store_index(&cache, &index("two")).is_err());
        assert_eq!(stored(), (Some(index("two")), index("one").sets), "behind");
        std::fs::remove_dir(block(K_AWAY_SETS)).unwrap();
        store_index(&cache, &index("two")).unwrap();
        assert_eq!(stored(), (Some(index("two")), index("two").sets), "level");
        std::fs::create_dir(block(K_AWAY)).unwrap();
        assert!(store_index(&cache, &index("three")).is_err());
        assert_eq!(stored(), (Some(index("two")), index("two").sets), "no lead");
        let _ = std::fs::remove_dir_all(&d);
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
                sets: Vec::new(),
                gallery: vec![],
                quotes: vec![quote("q")],
            },
        );
        assert!(
            dir.join("gone-portrait.pgm").exists(),
            "empty gallery evicts nothing"
        );
        let idx = AwayIndex {
            sets: Vec::new(),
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
