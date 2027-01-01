//! Away-screen assets: the gallery (host images encoded to panel-sized 16-gray PGMs in both
//! orientations, cached by file stamp) and quote sets: quotes, ideas and questions extracted from
//! the vault's 3-2-1 notes, plus one set per fortune file.
//! Built off the request path by [`run_builder`]; served by `http` from an [`AwaySlot`].

use crate::bundle::{encode_pgm_with, item_id, item_rev, EncodeOpts, Fit};
use crate::manifest::DEFAULT_CROP;
pub use crate::manifest::{read_manifest, GALLERY_MANIFEST};
use crate::timeutil::{local_day, local_utc_offset};
use crate::util::{stamp, Stamp};
use feeds::models::{
    AwayIndex, GalleryEntry, Orientation, Quote, QuoteSet, SET_321_IDEAS, SET_321_QUESTIONS,
    SET_321_QUOTES,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod fortunes;
mod gallery;
mod quotes;
mod sections;

pub use fortunes::{fortune_id, fortune_sets, parse_fortunes, FortuneScan, FortuneSet};
pub use gallery::{
    build_gallery, encode_for, encode_landscape, gallery_files, pgm_header, rotate_pgm,
    GalleryCache, MAX_GALLERY, MAX_GALLERY_BYTES,
};
pub use quotes::{dedupe_key, quote_window, vault_quotes, QuoteScan, SetPool};
pub use sections::{extract_ideas, extract_question, NEWSLETTER_AUTHOR};

/// Default `--quote-window`: 0 = serve the whole merged pool, so the device's persisted rotation
/// cycles every quote; `--quote-window N` still caps the daily window (the operational fallback if
/// the pool nears the device's body limit).
pub const DEFAULT_QUOTE_WINDOW: usize = 0;

/// How often the away builder rebuilds (gallery stamps + quote notes; cheap when unchanged).
pub const AWAY_POLL: Duration = Duration::from_secs(60);

/// PGM bytes per `(gallery id, orientation)`.
pub type AwayImages = HashMap<(String, Orientation), Arc<Vec<u8>>>;

/// A built away snapshot: the index JSON and the PGM bytes per `(id, orientation)`.
#[derive(Debug, Default)]
pub struct Away {
    pub index: AwayIndex,
    pub index_json: String,
    pub images: AwayImages,
}

impl Away {
    pub fn image(&self, id: &str, o: Orientation) -> Option<&Arc<Vec<u8>>> {
        self.images.get(&(id.to_string(), o))
    }
}

/// The away snapshot requests are answered from (`None` until the first build: 503).
pub type AwaySlot = Arc<Mutex<Option<Arc<Away>>>>;

/// The encoded `/away/index.json` bound: half the device's 8 MiB body limit. Over it, whole
/// fortune sets are dropped (last first); the vault sets are never dropped.
pub const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;

/// One quote set as built this round: its served quotes plus pool and skip counts for the log.
#[derive(Debug, Clone)]
struct BuiltSet {
    id: String,
    label: String,
    quotes: Vec<Quote>,
    pool: usize,
    skipped: usize,
}

/// The vault-derived sets in their fixed order: (id, label).
const VAULT_SETS: [(&str, &str); 3] = [
    (SET_321_QUOTES, "3-2-1 quotes"),
    (SET_321_IDEAS, "3-2-1 ideas"),
    (SET_321_QUESTIONS, "3-2-1 questions"),
];

fn assemble(gallery: Vec<GalleryEntry>, sets: &[BuiltSet], images: AwayImages) -> Away {
    let index = AwayIndex {
        gallery,
        quotes: sets.iter().flat_map(|s| s.quotes.iter().cloned()).collect(),
        sets: sets
            .iter()
            .filter(|s| !s.quotes.is_empty())
            .map(|s| QuoteSet {
                id: s.id.clone(),
                label: s.label.clone(),
                count: u32::try_from(s.quotes.len()).unwrap_or(u32::MAX),
            })
            .collect(),
    };
    let index_json = serde_json::to_string(&index).unwrap_or_else(|e| {
        eprintln!("datapad-feed: away index encode: {e}");
        "{}".into()
    });
    Away {
        index,
        index_json,
        images,
    }
}

/// The builder's inputs from the command line.
pub struct BuilderOpts {
    pub gallery: PathBuf,
    /// The fortunes directory (`--fortunes`); missing = no fortune sets.
    pub fortunes: PathBuf,
    pub quote_window: usize,
}

/// The away build rounds: the gallery is rebuilt every round; the quote sets are the vault's
/// three (3-2-1 quotes, ideas, questions) and one per fortune file. A round with no vault, or a
/// vault scan with zero quotes in all three, keeps the previously published vault sets (logged
/// once on the transition) while the fortune sets are rebuilt on their own. Logs on the first
/// round and whenever the published index changes, not every round.
pub struct AwayBuilder {
    gallery_dir: PathBuf,
    fortunes_dir: Option<PathBuf>,
    cache: GalleryCache,
    prev: Option<Arc<Away>>,
    /// The vault sets served last round with quotes (the last-good retention).
    prev_vault: Vec<BuiltSet>,
    stale: bool,
    quote_window: usize,
    max_index_bytes: usize,
    /// Per set id, the day's window as dedupe keys, pinned at its first pick (in memory only).
    pinned: HashMap<String, (i64, Vec<String>)>,
}

impl AwayBuilder {
    pub fn new(gallery_dir: PathBuf) -> AwayBuilder {
        AwayBuilder {
            gallery_dir,
            fortunes_dir: None,
            cache: GalleryCache::default(),
            prev: None,
            prev_vault: Vec::new(),
            stale: false,
            quote_window: DEFAULT_QUOTE_WINDOW,
            max_index_bytes: MAX_INDEX_BYTES,
            pinned: HashMap::new(),
        }
    }

    /// Serves `n` quotes per day from each set's pool (0 = all).
    pub fn with_quote_window(mut self, n: usize) -> AwayBuilder {
        self.quote_window = n;
        self
    }

    /// Reads fortune sets from `dir` every round.
    pub fn with_fortunes(mut self, dir: PathBuf) -> AwayBuilder {
        self.fortunes_dir = Some(dir);
        self
    }

    /// Overrides the encoded index bound ([`MAX_INDEX_BYTES`]; tests shrink it).
    pub fn with_max_index_bytes(mut self, n: usize) -> AwayBuilder {
        self.max_index_bytes = n;
        self
    }

    /// The window of set `id` served on `day` from `pool`. The first pick of a day
    /// ([`quote_window`]) is pinned by dedupe key, per set; later rounds that day re-resolve those
    /// keys against the new pool, so notes only being added never move it (even a window that
    /// wraps the pool's end). A pinned quote gone from the pool (removed or its text changed)
    /// re-picks; a new day picks anew. Nothing persists: a restart may pick a different window.
    fn window(&mut self, id: &str, pool: &[Quote], day: i64) -> Vec<Quote> {
        let n = self.quote_window;
        if n == 0 || n >= pool.len() {
            self.pinned.remove(id);
            return pool.to_vec();
        }
        if let Some((_, keys)) = self.pinned.get(id).filter(|(d, _)| *d == day) {
            let by_key: HashMap<String, &Quote> =
                pool.iter().map(|q| (dedupe_key(&q.text), q)).collect();
            let kept: Vec<Quote> = keys
                .iter()
                .filter_map(|k| by_key.get(k).map(|q| (*q).clone()))
                .collect();
            if kept.len() == keys.len() {
                return kept;
            }
        }
        let w = quote_window(pool, n, day);
        self.pinned.insert(
            id.to_string(),
            (day, w.iter().map(|q| dedupe_key(&q.text)).collect()),
        );
        w
    }

    /// One round on the host's current local day; returns the snapshot to publish.
    pub fn step(&mut self, vault: Option<&Path>) -> Arc<Away> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.step_on(vault, local_day(now, local_utc_offset(now)))
    }

    /// The vault sets this round: windowed from a non-empty scan, else the previous ones.
    fn vault_sets(
        &mut self,
        vault: Option<&Path>,
        scan: Option<&QuoteScan>,
        day: i64,
    ) -> Vec<BuiltSet> {
        let prev_quotes: usize = self.prev_vault.iter().map(|s| s.quotes.len()).sum();
        let keep = scan.is_none_or(QuoteScan::is_empty) && prev_quotes > 0;
        if keep && !self.stale {
            eprintln!(
                "datapad-feed: quotes: {} this round; keeping the previous {prev_quotes} (3-2-1 sets)",
                if vault.is_none() {
                    "no vault"
                } else {
                    "0 found"
                }
            );
        }
        self.stale = keep;
        if keep {
            return self.prev_vault.clone();
        }
        let Some(s) = scan else {
            return Vec::new();
        };
        let pools = [
            (&s.quotes, s.skipped),
            (&s.ideas.quotes, s.ideas.skipped),
            (&s.questions.quotes, s.questions.skipped),
        ];
        let sets: Vec<BuiltSet> = VAULT_SETS
            .iter()
            .zip(pools)
            .map(|((id, label), (pool, skipped))| BuiltSet {
                id: (*id).to_string(),
                label: (*label).to_string(),
                quotes: self.window(id, pool, day),
                pool: pool.len(),
                skipped,
            })
            .collect();
        self.prev_vault = sets.clone();
        sets
    }

    /// One round for local day number `day` (the quote window's rotation).
    pub fn step_on(&mut self, vault: Option<&Path>, day: i64) -> Arc<Away> {
        let (gallery, images) = build_gallery(&self.gallery_dir, &mut self.cache);
        let scan = vault.map(vault_quotes);
        let mut sets = self.vault_sets(vault, scan.as_ref(), day);
        let vault_len = sets.len();
        let fortunes = self
            .fortunes_dir
            .as_deref()
            .map(fortune_sets)
            .unwrap_or_default();
        for f in &fortunes.sets {
            let quotes = self.window(&f.id, &f.quotes, day);
            sets.push(BuiltSet {
                id: f.id.clone(),
                label: f.label.clone(),
                quotes,
                pool: f.quotes.len(),
                skipped: f.skipped,
            });
        }
        let mut a = assemble(gallery, &sets, images);
        let mut dropped = Vec::new();
        while a.index_json.len() > self.max_index_bytes && sets.len() > vault_len {
            let gone = sets.pop().map(|s| s.id).unwrap_or_default();
            dropped.push(format!(
                "datapad-feed: away index {} bytes over {}: dropped set {gone}",
                a.index_json.len(),
                self.max_index_bytes
            ));
            let (gallery, images) = (a.index.gallery, a.images);
            a = assemble(gallery, &sets, images);
        }
        let changed = self
            .prev
            .as_ref()
            .is_none_or(|p| p.index_json != a.index_json);
        if changed {
            if let Some(s) = scan.as_ref().filter(|_| !self.stale) {
                eprintln!(
                    "datapad-feed: quotes: {} in pool, {} served, {} skipped from {} notes",
                    s.quotes.len(),
                    sets.first().map_or(0, |q| q.quotes.len()),
                    s.skipped,
                    s.notes
                );
            }
            for n in &fortunes.notes {
                eprintln!("datapad-feed: fortunes: {n}");
            }
            for d in &dropped {
                eprintln!("{d}");
            }
            for s in &sets {
                eprintln!(
                    "datapad-feed: set {}: {} in pool, {} served, {} skipped",
                    s.id,
                    s.pool,
                    s.quotes.len(),
                    s.skipped
                );
            }
            eprintln!(
                "datapad-feed: away rebuilt: {} gallery ({} reused, {} encoded), {} quotes in {} sets, {} bytes",
                a.index.gallery.len(),
                self.cache.reused,
                self.cache.encoded,
                a.index.quotes.len(),
                a.index.sets.len(),
                a.index_json.len()
            );
        }
        let a = Arc::new(a);
        self.prev = Some(a.clone());
        a
    }
}

/// The away builder loop (its own thread; never returns): rebuilds every `every`, resolving
/// the vault with `vault` (e.g. `--vault`, else the cv daemon's root; `None` = no vault quotes
/// this round, the previous ones are kept). The gallery and fortunes never depend on the daemon.
pub fn run_builder(
    opts: BuilderOpts,
    mut vault: impl FnMut() -> Option<PathBuf>,
    slot: AwaySlot,
    every: Duration,
) {
    let mut builder = AwayBuilder::new(opts.gallery)
        .with_quote_window(opts.quote_window)
        .with_fortunes(opts.fortunes);
    loop {
        let v = vault();
        let a = builder.step(v.as_deref());
        if let Ok(mut s) = slot.lock() {
            *s = Some(a);
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod testkit;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use testkit::*;

    #[test]
    fn builder_keeps_last_good_quotes_but_rebuilds_the_gallery() {
        let d = tmp("keep");
        let (g, v) = (d.join("g"), d.join("v"));
        fs::create_dir_all(&g).unwrap();
        fs::create_dir_all(v.join("daily/day/2026-01-01")).unwrap();
        fs::write(v.join("daily/day/2026-01-01/3-2-1 N.md"), NOTE).unwrap();
        let empty = d.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let mut b = AwayBuilder::new(g.clone());
        let first = b.step(Some(&v));
        let ids: Vec<(&str, u32)> = first
            .index
            .sets
            .iter()
            .map(|s| (s.id.as_str(), s.count))
            .collect();
        assert_eq!(
            ids,
            [("321-quotes", 3), ("321-ideas", 1), ("321-questions", 1)]
        );
        fs::write(g.join("a.pgm"), pgm(1072, 1448)).unwrap();
        assess_all(&g, &["a.pgm"]);
        // vault unresolved: quotes kept, gallery rebuilt
        let r = b.step(None);
        assert_eq!(r.index.quotes, first.index.quotes);
        assert_eq!(r.index.gallery.len(), 1);
        // scan yields zero quotes: kept again
        assert_eq!(b.step(Some(&empty)).index.quotes, first.index.quotes);
        // a vault with quotes again replaces them
        fs::write(
            v.join("daily/day/2026-01-01/3-2-1 N.md"),
            "## 2 QUOTES FROM OTHERS\n\nI.\n\n**Z** on z:\n\n“Fresh.”\n",
        )
        .unwrap();
        let r = b.step(Some(&v));
        assert_eq!(r.index.quotes.len(), 1);
        assert_eq!(r.index.quotes[0].who, "Z");
        // the window rotates by day and keeps the previous windowed list when a scan is empty
        let many: String = (0..6)
            .map(|i| format!("I.\n\n**W{i}** on x:\n\n“q{i}”\n\n"))
            .collect();
        fs::write(
            v.join("daily/day/2026-01-01/3-2-1 N.md"),
            format!("## 2 QUOTES FROM OTHERS\n\n{many}"),
        )
        .unwrap();
        let mut w = AwayBuilder::new(g.clone()).with_quote_window(2);
        let whos =
            |a: &Away| -> Vec<String> { a.index.quotes.iter().map(|q| q.who.clone()).collect() };
        assert_eq!(whos(&w.step_on(Some(&v), 0)), ["W0", "W1"]);
        assert_eq!(whos(&w.step_on(Some(&v), 0)), ["W0", "W1"]);
        assert_eq!(whos(&w.step_on(Some(&v), 1)), ["W2", "W3"]);
        assert_eq!(whos(&w.step_on(Some(&empty), 2)), ["W2", "W3"]);
        // never any quotes: stays empty
        assert!(AwayBuilder::new(g).step(None).index.quotes.is_empty());
    }

    fn set_ids(a: &Away) -> Vec<(String, u32)> {
        a.index
            .sets
            .iter()
            .map(|s| (s.id.clone(), s.count))
            .collect()
    }

    fn in_set<'a>(a: &'a Away, id: &str) -> Vec<&'a Quote> {
        a.index.quotes.iter().filter(|q| q.set == id).collect()
    }

    #[test]
    fn synthetic_321_quotes_wire_bytes_unchanged_but_for_set() {
        let d = tmp("bytes");
        let g = d.join("g");
        fs::create_dir_all(&g).unwrap();
        let note = include_str!("../../testdata/quotes/synthetic-3-2-1.md");
        fs::create_dir_all(d.join("v/quotes/3-2-1")).unwrap();
        fs::write(d.join("v/quotes/3-2-1/2031-04-09.md"), note).unwrap();
        let a = AwayBuilder::new(g).step_on(Some(&d.join("v")), 0);
        let quotes: Vec<&Quote> = in_set(&a, SET_321_QUOTES);
        // the 0.18 bytes of these two quotes, each with `,"set":"321-quotes"` appended
        assert_eq!(
            serde_json::to_string(&quotes).unwrap(),
            r#"[{"text":"Every map is a guess about where you will not get lost.\nThe good ones admit it in the margin.","who":"Edda Marlowe","source":"Field Notes on Getting Lost","set":"321-quotes"},{"text":"The harbour never moves. You do.","who":"Tomas Brindle","source":"Logbook of a Small Boat","set":"321-quotes"}]"#
        );
        assert!(
            a.index_json.contains(r#""quotes":[{"text":"Every map"#),
            "3-2-1 quotes lead"
        );
        let ideas = in_set(&a, SET_321_IDEAS);
        assert_eq!(ideas.len(), 3);
        assert_eq!(
            ideas[1].text,
            "When planning, draw the whole map.\nWhen walking, look at the next stone."
        );
        let q = in_set(&a, SET_321_QUESTIONS);
        assert_eq!(
            (q[0].text.as_str(), q[0].who.as_str()),
            (
                "Which small habit would you keep if every other one went away?",
                NEWSLETTER_AUTHOR
            )
        );
    }

    #[test]
    fn vault_sets_retained_independently_of_fortunes() {
        let d = tmp("keep-fortunes");
        let (g, v, f) = (d.join("g"), d.join("v"), d.join("f"));
        fs::create_dir_all(&g).unwrap();
        fs::create_dir_all(&f).unwrap();
        fs::create_dir_all(v.join("daily/day/2026-01-01")).unwrap();
        fs::write(v.join("daily/day/2026-01-01/3-2-1 N.md"), NOTE).unwrap();
        fs::write(f.join("wisdom"), "Be wise.\n%\nBe kind.\n\t-- Anon\n").unwrap();
        let mut b = AwayBuilder::new(g).with_fortunes(f.clone());
        let warm = b.step_on(Some(&v), 0);
        let want = [
            ("321-quotes".to_string(), 3),
            ("321-ideas".to_string(), 1),
            ("321-questions".to_string(), 1),
            ("fortune-wisdom".to_string(), 2),
        ];
        assert_eq!(set_ids(&warm), want);
        // vault unresolved while fortunes are present: the 3-2-1 sets are kept
        let r = b.step_on(None, 0);
        assert_eq!(r.index, warm.index);
        // fortunes change while the vault is still out: fortunes rebuilt, 3-2-1 kept
        fs::write(f.join("tao"), "Flow.\n").unwrap();
        let r = b.step_on(Some(&d.join("empty")), 0);
        assert_eq!(set_ids(&r)[..3], want[..3]);
        assert_eq!(
            set_ids(&r)[3..],
            [
                ("fortune-tao".to_string(), 1),
                ("fortune-wisdom".to_string(), 2)
            ]
        );
        assert_eq!(in_set(&r, SET_321_QUOTES), in_set(&warm, SET_321_QUOTES));
    }

    #[test]
    fn size_guard_drops_fortune_sets_last_first() {
        let d = tmp("guard");
        let (g, v, f) = (d.join("g"), d.join("v"), d.join("f"));
        fs::create_dir_all(&g).unwrap();
        fs::create_dir_all(&f).unwrap();
        fs::create_dir_all(v.join("daily/day/2026-01-01")).unwrap();
        fs::write(v.join("daily/day/2026-01-01/3-2-1 N.md"), NOTE).unwrap();
        let entries = |tag: &str| -> String {
            (0..20)
                .map(|i| format!("{tag} entry {i} with some words.\n"))
                .collect::<Vec<_>>()
                .join("%\n")
        };
        for name in ["a", "b", "c"] {
            fs::write(f.join(name), entries(name)).unwrap();
        }
        let full = AwayBuilder::new(g.clone())
            .with_fortunes(f.clone())
            .step_on(Some(&v), 0);
        assert_eq!(full.index.sets.len(), 6);
        // the bound is exactly the index with only fortune set `a`
        let only_a = d.join("only-a");
        fs::create_dir_all(&only_a).unwrap();
        fs::copy(f.join("a"), only_a.join("a")).unwrap();
        let bound = AwayBuilder::new(g.clone())
            .with_fortunes(only_a)
            .step_on(Some(&v), 0)
            .index_json
            .len();
        let a = AwayBuilder::new(g.clone())
            .with_fortunes(f.clone())
            .with_max_index_bytes(bound)
            .step_on(Some(&v), 0);
        let ids: Vec<String> = set_ids(&a).into_iter().map(|s| s.0).collect();
        assert_eq!(
            ids,
            ["321-quotes", "321-ideas", "321-questions", "fortune-a"]
        );
        assert!(a.index_json.len() <= bound);
        assert!(a
            .index
            .quotes
            .iter()
            .all(|q| q.set != "fortune-b" && q.set != "fortune-c"));
        // vault sets are never dropped, even over the bound
        let tiny = AwayBuilder::new(g)
            .with_fortunes(f)
            .with_max_index_bytes(1)
            .step_on(Some(&v), 0);
        assert_eq!(tiny.index.sets.len(), 3);
    }

    #[test]
    fn window_applies_per_set_with_independent_pins() {
        let d = tmp("per-set");
        let (g, v, f) = (d.join("g"), d.join("v"), d.join("f"));
        fs::create_dir_all(&g).unwrap();
        fs::create_dir_all(&f).unwrap();
        let many: String = (0..4)
            .map(|i| format!("I.\n\n**W{i}** on x:\n\n“q{i}”\n\n"))
            .collect();
        fs::create_dir_all(v.join("daily/day/2026-01-01")).unwrap();
        fs::write(
            v.join("daily/day/2026-01-01/3-2-1 N.md"),
            format!("## 2 QUOTES FROM OTHERS\n\n{many}"),
        )
        .unwrap();
        fs::write(f.join("x"), "f0\n%\nf1\n%\nf2\n").unwrap();
        let mut b = AwayBuilder::new(g)
            .with_fortunes(f.clone())
            .with_quote_window(2);
        let texts = |a: &Away, id: &str| -> Vec<String> {
            in_set(a, id).iter().map(|q| q.text.clone()).collect()
        };
        let a = b.step_on(Some(&v), 1);
        assert_eq!(texts(&a, SET_321_QUOTES), ["q2", "q3"]);
        assert_eq!(texts(&a, "fortune-x"), ["f2", "f0"]);
        assert_eq!(
            set_ids(&a),
            [("321-quotes".to_string(), 2), ("fortune-x".to_string(), 2)],
            "count = served"
        );
        // a fortune added mid-day keeps that set's pinned window; the other set is untouched
        fs::write(f.join("x"), "f0\n%\nf1\n%\nf2\n%\nf3\n").unwrap();
        let a = b.step_on(Some(&v), 1);
        assert_eq!(texts(&a, "fortune-x"), ["f2", "f0"]);
        assert_eq!(texts(&a, SET_321_QUOTES), ["q2", "q3"]);
    }

    /// Read-only measurement against the live vault and a fortunes dir (WP-4 sizing): per-set
    /// counts, five samples per set and the encoded index size.
    #[test]
    #[ignore = "needs DATAPAD_LIVE_VAULT=<vault>; optional DATAPAD_LIVE_FORTUNES=<folder>"]
    fn live_sets_probe() {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let vault = var("DATAPAD_LIVE_VAULT").expect("DATAPAD_LIVE_VAULT");
        let mut b = AwayBuilder::new(tmp("live-gallery"));
        let fortunes = var("DATAPAD_LIVE_FORTUNES");
        if let Some(f) = &fortunes {
            b = b.with_fortunes(f.clone());
        }
        let a = b.step_on(Some(&vault), 0);
        let vault_set = |id: &str| VAULT_SETS.iter().any(|(v, _)| *v == id);
        assert!(
            a.index.sets.iter().any(|s| vault_set(&s.id) && s.count > 0),
            "no quotes from the vault {}",
            vault.display()
        );
        if let Some(f) = &fortunes {
            assert!(
                a.index
                    .sets
                    .iter()
                    .any(|s| !vault_set(&s.id) && s.count > 0),
                "no fortune set from {}",
                f.display()
            );
        }
        println!(
            "index: {} bytes, {} quotes",
            a.index_json.len(),
            a.index.quotes.len()
        );
        for s in &a.index.sets {
            println!("set {} ({}): {}", s.id, s.label, s.count);
            if s.id == SET_321_QUESTIONS {
                let mut w: Vec<&str> = in_set(&a, &s.id).iter().map(|q| q.who.as_str()).collect();
                w.sort();
                w.dedup();
                println!("  question authors: {w:?}");
            }
            for q in in_set(&a, &s.id).iter().take(5) {
                println!(
                    "  who={:?} text={:?}",
                    q.who,
                    q.text.chars().take(160).collect::<String>()
                );
            }
        }
    }

    #[test]
    fn window_holds_through_a_day_as_notes_are_added_then_moves_next_day() {
        let d = tmp("pin");
        let (g, v) = (d.join("g"), d.join("v"));
        fs::create_dir_all(&g).unwrap();
        let note =
            |i: usize| format!("## 2 QUOTES FROM OTHERS\n\nI.\n\n**W{i}** on x:\n\n“q{i}”\n");
        for i in 0..5 {
            let p = v.join(format!("daily/day/2026-01-0{}", i + 1));
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("3-2-1 N.md"), note(i)).unwrap();
        }
        let whos =
            |a: &Away| -> Vec<String> { a.index.quotes.iter().map(|q| q.who.clone()).collect() };
        let mut b = AwayBuilder::new(g).with_quote_window(3);
        // pool newest first: W4 W3 W2 W1 W0; day 1 starts at 3: wraps the end
        let first = whos(&b.step_on(Some(&v), 1));
        assert_eq!(first, ["W1", "W0", "W4"]);
        let p = v.join("daily/day/2026-02-01");
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("3-2-1 N.md"), note(5)).unwrap();
        assert_eq!(
            whos(&b.step_on(Some(&v), 1)),
            first,
            "a newer note keeps the window"
        );
        assert_ne!(whos(&b.step_on(Some(&v), 2)), first, "a new day picks anew");
    }
}
