//! Choosing and loading what the away frame shows, from the cache only.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use feeds::cache::Cache;
use feeds::models::{
    valid_item_id, AwayIndex, GalleryEntry, Orientation, QuoteAnchor, Quotiness, Region,
};
use ui::{AwayContent, QuoteBox, QuoteSize};

use super::sets::effective_sets;
use super::{file_name, regular_file, rev_key, stored_revs, AWAY_DIR, K_AWAY};
use crate::config::AwayMode;
use crate::logf;
use crate::state::{QuoteCursor, Rotation};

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
    // The box the quote is fitted against is the box the frame draws: plain unless an image is placed.
    let mut quote_box = QuoteBox::Plain;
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
            // `Some(None)`: the plain box (`quote_box` as it stands); `Some(Some(_))`: over an image.
            let r: Option<Option<Placed>> = if !mixed && eff == AwayMode::Quote {
                w.fits(quote_box, q).then_some(None)
            } else if !mixed {
                w.place_image(q).map(Some)
            } else {
                let plain = w.fits(quote_box, q);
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
mod tests;
