//! Away screen content on the device: the cached exporter index (`/away/index.json`), the current
//! orientation's gallery images under `cache/away/`, and the per-entry rotation. Fetching runs on the
//! network worker after a refresh; choosing and loading (file reads only) run on the power-key path.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use feeds::cache::Cache;
use feeds::models::{
    away_image_src, valid_item_id, AwayIndex, GalleryEntry, Orientation, QuoteAnchor, QuoteSet,
    Quotiness, Region, SET_321_QUOTES,
};
use ui::{AwayContent, QuoteBox, QuoteSize};

use crate::config::AwayMode;
use crate::lifecycle::beat;
use crate::logf;
use crate::net::Transport;
use crate::state::{QuoteCursor, Rotation};

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Cache key of the away index (merged: see [`merge_index`]).
pub const K_AWAY: &str = "away-index";
/// Cache key of the merged index's `sets` alone (a small JSON array of `QuoteSet`), so Settings
/// never parses the whole index.
pub const K_AWAY_SETS: &str = "away-sets";
/// Cache key of the image rev map `{ "<id>-<orientation>": "<rev the file was fetched at>" }`.
pub const K_AWAY_REVS: &str = "away-revs";
/// Image cache subdirectory of the feed cache: `away/<id>-<orientation>.pgm`.
const AWAY_DIR: &str = "away";

fn file_name(id: &str, o: Orientation) -> String {
    format!("{id}-{}.pgm", o.name())
}

fn rev_key(id: &str, o: Orientation) -> String {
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

/// Write the merged index's `sets` under [`K_AWAY_SETS`].
fn write_sets(cache: &Cache, merged: &AwayIndex) -> Result<(), String> {
    let body = serde_json::to_string(&merged.sets).map_err(|e| e.to_string())?;
    cache.write(K_AWAY_SETS, &body).map_err(|e| e.to_string())
}

/// The cached quote sets (empty on a miss or a parse error).
pub fn cached_sets(cache: &Cache) -> Vec<QuoteSet> {
    cache
        .read::<Vec<QuoteSet>>(K_AWAY_SETS)
        .ok()
        .flatten()
        .map(|c| c.value)
        .unwrap_or_default()
}

/// The effective quote-set selection: the saved ids that appear in `sets` (all saved ids when
/// `sets` is empty); when that leaves nothing, `["321-quotes"]` (the saved list is never rewritten).
pub fn effective_sets(saved: &[String], sets: &[QuoteSet]) -> Vec<String> {
    let eff: Vec<String> = saved
        .iter()
        .filter(|id| sets.is_empty() || sets.iter().any(|s| &s.id == *id))
        .cloned()
        .collect();
    if eff.is_empty() {
        vec![SET_321_QUOTES.to_string()]
    } else {
        eff
    }
}

/// The Settings toggle rows `(id, label, on)`, at most [`ui::QUOTE_SET_SLOTS`], in index order; with
/// no cached sets the single row `321-quotes` / "3-2-1 quotes". `on` is membership in the
/// effective selection.
pub fn set_rows(saved: &[String], sets: &[QuoteSet]) -> Vec<(String, String, bool)> {
    let eff = effective_sets(saved, sets);
    if sets.is_empty() {
        let id = SET_321_QUOTES.to_string();
        let on = eff.contains(&id);
        return vec![(id, "3-2-1 quotes".to_string(), on)];
    }
    sets.iter()
        .take(ui::QUOTE_SET_SLOTS)
        .map(|q| (q.id.clone(), q.label.clone(), eff.contains(&q.id)))
        .collect()
}

/// The saved list after toggling set `id`, or `None` when refused: turning on past
/// [`crate::state::QUOTE_SETS_MAX`] ids, or turning off the last effective set. The new list is
/// built from the effective selection (stale ids drop on a change).
pub fn toggled_sets(saved: &[String], sets: &[QuoteSet], id: &str) -> Option<Vec<String>> {
    let mut eff = effective_sets(saved, sets);
    if let Some(i) = eff.iter().position(|e| e == id) {
        if eff.len() == 1 {
            return None;
        }
        eff.remove(i);
    } else {
        if eff.len() >= crate::state::QUOTE_SETS_MAX {
            return None;
        }
        eff.push(id.to_string());
    }
    Some(eff)
}

/// Fetch `/away/index.json` into the cache (merged with the cached one). `true` when written.
pub fn fetch_index(
    http: &mut Transport,
    cache: &Cache,
    url: &str,
    bearer: Option<&str>,
    stop: &AtomicBool,
) -> bool {
    let r = http
        .get(url, FETCH_TIMEOUT, bearer, stop)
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
            cache.write(K_AWAY, &body).map_err(|e| e.to_string())?;
            write_sets(cache, &merged)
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
fn fetch_image(
    http: &mut Transport,
    url: &str,
    bearer: Option<&str>,
    path: &Path,
    o: Orientation,
    stop: &AtomicBool,
) -> bool {
    let r = http
        .get(url, FETCH_TIMEOUT, bearer, stop)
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
fn quoting(g: &GalleryEntry, o: Orientation) -> Quoting {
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

/// A quote's place in the stable rotation order: [`quote_hash`] of its trimmed text, ties (equal
/// hashes of distinct texts) ordered by the text itself. The cursor stores both parts, so it is a
/// total position over distinct quotes whatever the pool does around it.
fn quote_key(q: &feeds::models::Quote) -> (u64, &str) {
    let t = q.text.trim();
    (quote_hash(t), t)
}

/// FNV-1a 64 over the text's bytes.
fn quote_hash(t: &str) -> u64 {
    t.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Where the selection placed the frame, for the diagnostic line.
struct Placed {
    cand: usize,
    qbox: QuoteBox,
    /// Index into the image's valid regions (`None`: the implicit centre block).
    region: Option<usize>,
}

/// A candidate quote box on an image: the box, its weight and its region index (`None`: implicit).
type Boxed = (QuoteBox, u32, Option<usize>);

/// What a selection returns: the frame content and the rotation state to carry (unchanged when no
/// quote was placed, so a pass-over or a rejected image never consumes the cursor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub content: AwayContent,
    pub rotation: Rotation,
    /// Quotes served (distinct, non-blank) and visited by this entry's walk, for the diagnostic
    /// and the pass-length tests (both `0` when the mode wants no quote).
    pub served: usize,
    pub visited: usize,
}

/// The quote/image walk of one entry: the cached images, a memo of their validated bytes and the
/// quote-fit work.
struct Walk<'a> {
    fonts: &'a ui::Fonts,
    o: Orientation,
    size: QuoteSize,
    next: u32,
    cands: Vec<Cand<'a>>,
    /// Validated image bytes per candidate (`None`: missing or not a panel-sized P5); each file is
    /// read at most once per entry.
    loaded: HashMap<usize, Option<Vec<u8>>>,
}

impl Walk<'_> {
    fn fits(&self, qbox: QuoteBox, q: &feeds::models::Quote) -> bool {
        ui::quote_fits_in(self.fonts, self.o, &qbox, self.size, q)
    }

    /// Whether candidate `i`'s file reads and is a P5 of exactly the panel size.
    fn loads(&mut self, i: usize) -> bool {
        if !self.loaded.contains_key(&i) {
            let path = self.cands[i].path.clone();
            let bytes = std::fs::read(&path)
                .ok()
                .and_then(|b| match ui::parse_pgm(&b) {
                    Some((w, h, _)) if (w, h) == self.o.size() => Some(b),
                    _ => {
                        logf!("away: {} is not a {:?} P5", path.display(), self.o.size());
                        None
                    }
                });
            self.loaded.insert(i, bytes);
        }
        self.loaded[&i].is_some()
    }

    fn take(&mut self, i: usize) -> Option<Vec<u8>> {
        self.loaded.remove(&i).flatten()
    }

    /// The gallery-only pick: every cached image, weighted low-quotiness first, indexed by `next`;
    /// `None` when none is cached or the pick does not load.
    fn bare_image(&mut self) -> Option<(usize, Vec<u8>)> {
        let weights: Vec<u32> = self
            .cands
            .iter()
            .map(|c| quotiness_weight(c.g.quotiness(self.o), false))
            .collect();
        let order = weighted_order(&weights);
        let i = *order.get(self.next as usize % order.len().max(1))?;
        self.loads(i).then(|| (i, self.take(i).unwrap_or_default()))
    }

    /// Place `q` over an image: only rev-matched images with a region the quote fits are eligible
    /// (an unassessed image offers the implicit block); among them the quotiness-weighted rotation
    /// picks by `next`, skipping an image that does not load; on it the fitting regions rotate by
    /// weight, one step per image-rotation lap. `None` when no eligible image loads.
    fn place_image(&mut self, q: &feeds::models::Quote) -> Option<Placed> {
        let mut memo: Vec<(QuoteBox, bool)> = Vec::new();
        let mut elig: Vec<(usize, Vec<Boxed>)> = Vec::new();
        for (ci, c) in self.cands.iter().enumerate() {
            if !c.rev_ok {
                continue;
            }
            let boxes: Vec<Boxed> = match &c.quoting {
                Quoting::Off => continue,
                Quoting::Regions(rs) => rs
                    .iter()
                    .enumerate()
                    .map(|(i, r)| (QuoteBox::Region(*r), r.weight as u32, Some(i)))
                    .collect(),
                Quoting::Unassessed => vec![(QuoteBox::Implicit, 1, None)],
            };
            let fit: Vec<_> = boxes
                .into_iter()
                .filter(|b| match memo.iter().find(|m| m.0 == b.0) {
                    Some(m) => m.1,
                    None => {
                        let f = self.fits(b.0, q);
                        memo.push((b.0, f));
                        f
                    }
                })
                .collect();
            if !fit.is_empty() {
                elig.push((ci, fit));
            }
        }
        let weights: Vec<u32> = elig
            .iter()
            .map(|(ci, _)| quotiness_weight(self.cands[*ci].g.quotiness(self.o), true))
            .collect();
        let order = weighted_order(&weights);
        if order.is_empty() {
            return None;
        }
        let slot = self.next as usize;
        let mut tried = HashSet::new();
        for step in 0..order.len() {
            let e = order[(slot + step) % order.len()];
            if !tried.insert(e) || !self.loads(elig[e].0) {
                continue;
            }
            let (ci, fit) = &elig[e];
            let bw: Vec<u32> = fit.iter().map(|b| b.1).collect();
            let border = weighted_order(&bw);
            let lap = slot / order.len();
            let pick = &fit[border.get(lap % border.len().max(1)).copied().unwrap_or(0)];
            return Some(Placed {
                cand: *ci,
                qbox: pick.0,
                region: pick.2,
            });
        }
        None
    }
}

/// What the away frame shows on this entry, from the cache only (no network). `mode` is the
/// effective mode (`Mixed` resolves per entry from `next`).
///
/// Quote-first: the quotes (trimmed, de-duplicated) are ordered by [`quote_key`]; the entry takes
/// the first one after `rot.quote_cursor`, wrapping, that the mode can place right now, and the
/// returned rotation holds it as the new cursor. A quote the mode cannot place is passed over
/// without being consumed. `gallery+quote` places only over an image (rev-matched, with a fitting
/// region, loading as a panel-sized P5) and never shows a quote alone; with nothing placeable it
/// shows the bare image or none. `Mixed` adapts: in a quote-bearing slot a quote that fits no
/// image region shows alone, and one that fits an image also shows alone while the decayed
/// quote-only share of all Mixed entries (`rot.mixed_share`) is below 20 %, so the long-run split
/// is 50 / 30 / 20 with no plain-only quotes and 0 / 30 / 70 when every quote is plain-only.
#[allow(clippy::too_many_arguments)]
pub fn load_content(
    mode: AwayMode,
    cache: &Cache,
    o: Orientation,
    next: u32,
    rot: &Rotation,
    size: QuoteSize,
    saved_sets: &[String],
    fonts: &ui::Fonts,
) -> Selection {
    let t0 = Instant::now();
    let mut out = Selection {
        content: AwayContent::default(),
        rotation: rot.clone(),
        served: 0,
        visited: 0,
    };
    if mode == AwayMode::None {
        return out;
    }
    let eff = mode.resolve(next);
    let mixed = mode == AwayMode::Mixed;
    let Some(index) = cache
        .read::<AwayIndex>(K_AWAY)
        .ok()
        .flatten()
        .map(|c| c.value)
    else {
        logf!("away: {mode:?} mode, no cached index; showing none");
        if mixed {
            out.rotation.mixed_share = Some(rot.share().record(false));
        }
        return out;
    };
    let enabled = effective_sets(saved_sets, &index.sets);
    let revs = stored_revs(cache);
    let dir = cache.dir().join(AWAY_DIR);
    let cands: Vec<Cand> = index
        .gallery
        .iter()
        .filter(|g| valid_item_id(&g.id) && g.rev(o).is_some())
        .map(|g| Cand {
            g,
            path: dir.join(file_name(&g.id, o)),
            quoting: quoting(g, o),
            rev_ok: revs.get(&rev_key(&g.id, o)).map(String::as_str) == g.rev(o),
        })
        .filter(|c| regular_file(&c.path))
        .collect();
    let mut w = Walk {
        fonts,
        o,
        size,
        next,
        cands,
        loaded: HashMap::new(),
    };

    let mut image: Option<Vec<u8>> = None;
    let mut quote = None;
    let mut quote_box = QuoteBox::Implicit;
    let mut outcome = String::from("none");
    if eff.wants_quote() {
        let mut served: Vec<(u64, &str, &feeds::models::Quote)> = index
            .quotes
            .iter()
            .filter(|q| !q.text.trim().is_empty() && enabled.contains(&q.set))
            .map(|q| {
                let (h, t) = quote_key(q);
                (h, t, q)
            })
            .collect();
        served.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        served.dedup_by(|a, b| (a.0, a.1) == (b.0, b.1));
        let n = served.len();
        let start = match &rot.quote_cursor {
            Some(c) => served.partition_point(|s| (s.0, s.1) <= (c.h, c.t.as_str())),
            None => 0,
        };
        let deficit = mixed && rot.share().deficit();
        let mut visited = 0;
        let mut placed = None;
        for v in 0..n {
            let (h, t, q) = served[(start + v) % n];
            visited = v + 1;
            // `Some(None)`: the plain box; `Some(Some(_))`: over an image.
            let r: Option<Option<Placed>> = if !mixed && eff == AwayMode::Quote {
                w.fits(QuoteBox::Plain, q).then_some(None)
            } else if !mixed {
                w.place_image(q).map(Some)
            } else {
                let plain = w.fits(QuoteBox::Plain, q);
                if plain && deficit {
                    Some(None)
                } else if let Some(p) = w.place_image(q) {
                    Some(Some(p))
                } else {
                    plain.then_some(None)
                }
            };
            if let Some(p) = r {
                placed = Some((h, t, q, p));
                break;
            }
        }
        match placed {
            Some((h, t, q, p)) => {
                out.rotation.quote_cursor = Some(QuoteCursor {
                    h,
                    t: t.to_string(),
                });
                quote = Some(q.clone());
                match p {
                    Some(p) => {
                        image = w.take(p.cand);
                        quote_box = p.qbox;
                        outcome = format!(
                            "{} + quote region {}",
                            w.cands[p.cand].g.id,
                            p.region.map_or("implicit".to_string(), |r| r.to_string())
                        );
                    }
                    None => outcome = "quote plain".to_string(),
                }
            }
            None => {
                if eff == AwayMode::GalleryQuote {
                    if let Some((i, b)) = w.bare_image() {
                        outcome = format!("{} bare", w.cands[i].g.id);
                        image = Some(b);
                    }
                }
            }
        }
        out.served = n;
        out.visited = visited;
        logf!(
            "away: {eff:?} {} size {}, sets {}, served {n} quotes, visited {visited}, outcome {outcome}, {} ms",
            o.name(),
            size.name(),
            enabled.len(),
            t0.elapsed().as_millis()
        );
    } else if eff.wants_image() {
        image = w.bare_image().map(|(_, b)| b);
        if image.is_none() {
            logf!(
                "away: {eff:?} mode, no cached image for {}; showing none",
                o.name()
            );
        }
    }
    if mixed {
        out.rotation.mixed_share = Some(rot.share().record(quote.is_some() && image.is_none()));
    }
    out.content = AwayContent {
        image,
        quote,
        quote_box,
        size,
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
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
            ..Quote::default()
        }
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

    /// The default enabled selection.
    fn s321() -> Vec<String> {
        vec!["321-quotes".to_string()]
    }

    fn qs(id: &str) -> QuoteSet {
        QuoteSet {
            id: id.into(),
            label: id.into(),
            count: 1,
        }
    }

    fn quote_in(t: &str, set: &str) -> Quote {
        Quote {
            set: set.into(),
            ..quote(t)
        }
    }

    fn two_set_index() -> AwayIndex {
        AwayIndex {
            sets: vec![qs("321-quotes"), qs("wisdom")],
            gallery: Vec::new(),
            quotes: (0..4)
                .map(|i| quote_in(&format!("a{i}"), "321-quotes"))
                .chain((0..4).map(|i| quote_in(&format!("w{i}"), "wisdom")))
                .collect(),
        }
    }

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
    fn effective_sets_intersects_and_falls_back() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let sets = [qs("321-quotes"), qs("wisdom")];
        assert_eq!(
            effective_sets(&ids(&["wisdom", "x"]), &sets),
            ids(&["wisdom"])
        );
        assert_eq!(effective_sets(&ids(&["x"]), &sets), s321());
        assert_eq!(effective_sets(&ids(&[]), &sets), s321());
        assert_eq!(effective_sets(&ids(&["x", "y"]), &[]), ids(&["x", "y"]));
        assert_eq!(effective_sets(&[], &[]), s321());
    }

    #[test]
    fn toggled_sets_refuses_the_last_and_the_ninth() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let sets = [qs("321-quotes"), qs("wisdom")];
        assert_eq!(toggled_sets(&s321(), &sets, "321-quotes"), None);
        assert_eq!(
            toggled_sets(&s321(), &sets, "wisdom"),
            Some(ids(&["321-quotes", "wisdom"]))
        );
        assert_eq!(
            toggled_sets(&ids(&["321-quotes", "wisdom"]), &sets, "321-quotes"),
            Some(ids(&["wisdom"]))
        );
        let eight: Vec<String> = (0..8).map(|i| format!("s{i}")).collect();
        assert_eq!(toggled_sets(&eight, &[], "new"), None);
    }

    #[test]
    fn sets_sidecar_round_trips_and_misses_empty() {
        let d = tmp("sidecar");
        let cache = Cache::new(&d);
        assert!(cached_sets(&cache).is_empty(), "a miss");
        write_sets(&cache, &two_set_index()).unwrap();
        assert_eq!(cached_sets(&cache), two_set_index().sets);
        cache.write(K_AWAY_SETS, "{\"a\":1}").unwrap();
        assert!(cached_sets(&cache).is_empty(), "a parse error");
        let rows = set_rows(&s321(), &two_set_index().sets);
        assert_eq!(rows.iter().map(|r| r.2).collect::<Vec<_>>(), [true, false]);
        assert_eq!(
            set_rows(&s321(), &[]),
            [("321-quotes".into(), "3-2-1 quotes".into(), true)]
        );
        let _ = std::fs::remove_dir_all(&d);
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
