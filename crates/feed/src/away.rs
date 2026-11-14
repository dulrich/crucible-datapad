//! Away-screen assets: the gallery (host images encoded to panel-sized 16-gray PGMs in both
//! orientations, cached by file stamp) and quotes extracted from the vault's 3-2-1 notes.
//! Built off the request path by [`run_builder`]; served by `http` from an [`AwaySlot`].

use crate::bundle::{encode_pgm_with, item_id, item_rev, EncodeOpts, Fit};
use crate::manifest::DEFAULT_CROP;
pub use crate::manifest::{read_manifest, GALLERY_MANIFEST};
use feeds::models::{AwayIndex, GalleryEntry, Orientation, Quote};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// At most this many gallery images are served (sorted by file name).
pub const MAX_GALLERY: usize = 48;
/// Gallery source files larger than this are skipped (mirrors the reading images' limit).
pub const MAX_GALLERY_BYTES: u64 = 25 * 1024 * 1024;
const GALLERY_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "pgm"];
/// Bounds on the quote walk over `<vault>/daily/day/<date>/`.
const MAX_DAY_DIRS: usize = 10_000;
const MAX_FILES_PER_DAY: usize = 500;
const MAX_QUOTE_NOTE_BYTES: u64 = 2 * 1024 * 1024;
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

type Stamp = (u64, SystemTime);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Gallery source files in `dir`: non-recursive, regular files with an image extension
/// (case-insensitive), at most [`MAX_GALLERY_BYTES`], sorted by file name, capped at
/// [`MAX_GALLERY`]. A missing or unreadable directory is an empty list.
pub fn gallery_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| GALLERY_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        })
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_GALLERY_BYTES))
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files.truncate(MAX_GALLERY);
    files
}

/// P5 header `(w, h, pixel offset)`, whitespace- and comment-tolerant; maxval must be 255.
pub fn pgm_header(b: &[u8]) -> Option<(u32, u32, usize)> {
    let mut i = 2;
    if !b.starts_with(b"P5") {
        return None;
    }
    let mut nums = [0u32; 3];
    for n in &mut nums {
        loop {
            match b.get(i)? {
                c if c.is_ascii_whitespace() => i += 1,
                b'#' => {
                    while *b.get(i)? != b'\n' {
                        i += 1;
                    }
                }
                _ => break,
            }
        }
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        *n = std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?;
    }
    // exactly one whitespace byte separates maxval from the raster
    if nums[2] != 255 || !b.get(i)?.is_ascii_whitespace() {
        return None;
    }
    Some((nums[0], nums[1], i + 1))
}

/// The PGM for orientation `o` from a source file's bytes. A P5 PGM is passed through
/// unchanged only when it is exactly the panel box (there is no PNM decoder); any other image
/// is cover-cropped to the box through the encoder, the crop window at `crop` (0..=1000, 500 =
/// centre) along the overflowing axis.
pub fn encode_for(bytes: &[u8], o: Orientation, crop: u16) -> Option<Vec<u8>> {
    let (bw, bh) = o.size();
    if bytes.starts_with(b"P5") {
        let (w, h, off) = pgm_header(bytes)?;
        let ok = (w, h) == (bw, bh) && bytes.len() == off + (w as usize) * (h as usize);
        return ok.then(|| bytes.to_vec());
    }
    let opts = EncodeOpts {
        box_w: bw,
        box_h: bh,
        fit: Fit::Cover,
        crop,
        ..EncodeOpts::default()
    };
    encode_pgm_with(bytes, &opts).map(|(_, _, pgm)| pgm)
}

/// Rotates a P5 PGM by 90 degrees (`clockwise`) or 270, re-writing the header for the swapped
/// size. `None` for anything that is not a well-formed 8-bit P5 of the exact raster length.
pub fn rotate_pgm(pgm: &[u8], clockwise: bool) -> Option<Vec<u8>> {
    let (w, h, off) = pgm_header(pgm)?;
    let (w, h) = (w as usize, h as usize);
    let raster = pgm.get(off..)?;
    if raster.len() != w * h {
        return None;
    }
    let mut out = format!("P5\n{h} {w}\n255\n").into_bytes();
    out.reserve(w * h);
    // Output is h wide, w tall: out(x, y) reads src column/row per direction.
    for y in 0..w {
        for x in 0..h {
            let (sx, sy) = if clockwise {
                (y, h - 1 - x)
            } else {
                (w - 1 - y, x)
            };
            out.push(raster[sy * w + sx]);
        }
    }
    Some(out)
}

/// The landscape PGM: the cover crop at `crop`, or, when `rotate` is `Some(90)` (clockwise) /
/// `Some(270)`, the portrait encoding turned into the landscape box (`crop` ignored). Any other
/// `rotate` value is `None`.
pub fn encode_landscape(bytes: &[u8], crop: u16, rotate: Option<u16>) -> Option<Vec<u8>> {
    match rotate {
        None => encode_for(bytes, Orientation::Landscape, crop),
        Some(d @ (90 | 270)) => {
            let p = encode_for(bytes, Orientation::Portrait, DEFAULT_CROP)?;
            rotate_pgm(&p, d == 90)
        }
        Some(_) => None,
    }
}

type Encoded = [Option<Arc<Vec<u8>>>; 2];

/// What a cached encode depends on: the file stamp, the landscape crop, which orientations are
/// usable ([`ImageMeta::usable`](crate::manifest::ImageMeta::usable), portrait then landscape)
/// and rotate.
type EncodeKey = (Stamp, u16, [bool; 2], Option<u16>);

/// Encoded gallery images kept across rebuilds, keyed by source path, invalidated when the
/// file stamp or its landscape crop / suitability changes.
#[derive(Debug, Default)]
pub struct GalleryCache {
    entries: HashMap<PathBuf, (EncodeKey, Encoded)>,
    /// Files reused / encoded by the last build.
    pub reused: usize,
    pub encoded: usize,
    /// Manifest problems logged by the last build, so an unchanged bad manifest logs once.
    manifest_warned: HashSet<String>,
}

/// The gallery entries and images for `dir`, reusing `cache` for unchanged files (the cache is
/// pruned to this build's files). A file with no image in either orientation is skipped.
pub fn build_gallery(dir: &Path, cache: &mut GalleryCache) -> (Vec<GalleryEntry>, AwayImages) {
    cache.reused = 0;
    cache.encoded = 0;
    let mut keep = HashSet::new();
    let (mut entries, mut images) = (Vec::new(), HashMap::new());
    let paths = gallery_files(dir);
    let names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let (manifest, warns) = read_manifest(dir, &names);
    let now_warned: HashSet<String> = warns.into_iter().collect();
    let mut fresh: Vec<&String> = now_warned.difference(&cache.manifest_warned).collect();
    fresh.sort();
    for w in fresh {
        eprintln!("datapad-feed: gallery {w}");
    }
    cache.manifest_warned = now_warned;
    for path in paths {
        let Some(st) = stamp(&path) else { continue };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = manifest.images.get(&name).cloned().unwrap_or_default();
        let usable = Orientation::ALL.map(|o| meta.usable(o));
        let key: EncodeKey = (st, meta.crop(), usable, meta.rotate());
        let enc = match cache.entries.get(&path) {
            Some((k, e)) if *k == key => {
                cache.reused += 1;
                e.clone()
            }
            _ => {
                cache.encoded += 1;
                let bytes = std::fs::read(&path).unwrap_or_default();
                let (crop, usable, rotate) = (key.1, key.2, key.3);
                let e: Encoded = [0, 1].map(|i| match Orientation::ALL[i] {
                    _ if !usable[i] => None,
                    o @ Orientation::Portrait => encode_for(&bytes, o, 500).map(Arc::new),
                    Orientation::Landscape => encode_landscape(&bytes, crop, rotate).map(Arc::new),
                });
                for (i, img) in e.iter().enumerate() {
                    let o = Orientation::ALL[i];
                    if img.is_none() && usable[i] {
                        eprintln!(
                            "datapad-feed: gallery {name:?}: no {} image (undecodable or a PGM of another size)",
                            o.name()
                        );
                    }
                }
                cache.entries.insert(path.clone(), (key, e.clone()));
                e
            }
        };
        keep.insert(path);
        if enc.iter().all(Option::is_none) {
            continue;
        }
        let id = item_id(&name);
        let rev = |i: usize| {
            enc[i]
                .as_ref()
                .map(|b| item_rev("", std::slice::from_ref(b)))
        };
        entries.push(GalleryEntry {
            id: id.clone(),
            portrait: rev(0),
            landscape: rev(1),
            quote: meta.compat_anchor(),
            portrait_quotiness: meta.quotiness(Orientation::Portrait),
            landscape_quotiness: meta.quotiness(Orientation::Landscape),
            portrait_regions: meta.regions(Orientation::Portrait).map(<[_]>::to_vec),
            landscape_regions: meta.regions(Orientation::Landscape).map(<[_]>::to_vec),
        });
        for (o, img) in Orientation::ALL.into_iter().zip(enc) {
            if let Some(img) = img {
                images.insert((id.clone(), o), img);
            }
        }
    }
    cache.entries.retain(|p, _| keep.contains(p));
    (entries, images)
}

fn roman(line: &str) -> bool {
    line.strip_suffix('.')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b"IVXLC".contains(&b)))
}

/// `[x](y)` -> `x` (one level, enough for `*Source:* [*Title*](url)`).
fn strip_links(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after
            .find("](")
            .and_then(|j| after[j..].find(')').map(|k| (j, j + k)))
        {
            Some((j, k)) => {
                out.push_str(&after[..j]);
                rest = &after[k + 1..];
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// True when a `*Source:*` line is editorial prose rather than a citation: it runs on past a
/// sentence end (a period after a word of 3+ characters or a `)`, then a space and a capital).
/// Initials ("J. Paul"), a trailing period and a title's `?` are not sentence ends.
fn editorial(source: &str) -> bool {
    let chars: Vec<char> = source.chars().collect();
    (0..chars.len().saturating_sub(2)).any(|i| {
        if chars[i] != '.' || chars[i + 1] != ' ' || !chars[i + 2].is_uppercase() {
            return false;
        }
        let word = chars[..i]
            .iter()
            .rev()
            .take_while(|c| !c.is_whitespace())
            .count();
        word >= 3 || (i > 0 && chars[i - 1] == ')')
    })
}

fn parse_quote(lines: &[&str]) -> Option<Quote> {
    let who_line = lines.iter().find(|l| l.contains("**"))?;
    let after = who_line.split_once("**")?.1;
    let who = after.split_once("**")?.0;
    let who = who.trim().trim_end_matches([',', ':', ';', '.']).trim();
    let start = lines.iter().position(|l| l.trim_start().starts_with('“'))?;
    let end = (start..lines.len()).find(|&i| lines[i].trim_end().ends_with('”'))?;
    let paras: Vec<&str> = lines[start..=end]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let joined = paras.join("\n");
    let text = joined
        .strip_prefix('“')?
        .strip_suffix('”')?
        .trim()
        .to_string();
    if who.is_empty() || text.is_empty() {
        return None;
    }
    let source = lines[end + 1..]
        .iter()
        .map(|l| l.trim())
        .find(|l| l.starts_with("*Source:"))
        .map(|l| {
            let l = l.trim_end_matches('-').trim_end();
            let l = strip_links(l.strip_prefix("*Source:").unwrap_or(l));
            l.replace('*', "").trim().to_string()
        })
        .filter(|s| !s.is_empty() && !editorial(s));
    Some(Quote {
        text,
        who: who.to_string(),
        source,
    })
}

/// Quotes in one 3-2-1 note's `## 2 QUOTES FROM OTHERS` section (ends at the next `## `),
/// in roman-numeral order, plus the count of malformed entries. `None` without the section.
pub fn extract_quotes(note: &str) -> Option<(Vec<Quote>, usize)> {
    let mut lines = note
        .lines()
        .skip_while(|l| l.trim_end() != "## 2 QUOTES FROM OTHERS");
    lines.next()?;
    let section: Vec<&str> = lines.take_while(|l| !l.starts_with("## ")).collect();
    let mut entries: Vec<Vec<&str>> = Vec::new();
    for l in section {
        if roman(l.trim()) {
            entries.push(Vec::new());
        } else if let Some(e) = entries.last_mut() {
            e.push(l);
        }
    }
    let (mut quotes, mut skipped) = (Vec::new(), 0);
    for e in &entries {
        match parse_quote(e) {
            Some(q) => quotes.push(q),
            None => skipped += 1,
        }
    }
    Some((quotes, skipped))
}

/// Outcome of a vault quote scan.
#[derive(Debug, Default)]
pub struct QuoteScan {
    pub quotes: Vec<Quote>,
    pub skipped: usize,
    /// 3-2-1 notes that had the quotes section.
    pub notes: usize,
}

/// Quotes from `<vault>/daily/day/<date>/*3-2-1*.md`, newest day first, then roman order;
/// identical texts are kept once. Bounded walk; unreadable entries are ignored.
pub fn vault_quotes(vault: &Path) -> QuoteScan {
    let mut scan = QuoteScan::default();
    let Ok(rd) = std::fs::read_dir(vault.join("daily/day")) else {
        return scan;
    };
    let mut days: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .take(MAX_DAY_DIRS)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    days.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let mut seen = HashSet::new();
    for day in days {
        let Ok(rd) = std::fs::read_dir(&day) else {
            continue;
        };
        let mut notes: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .take(MAX_FILES_PER_DAY)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("3-2-1") && n.ends_with(".md"))
                    && std::fs::metadata(p)
                        .is_ok_and(|m| m.is_file() && m.len() <= MAX_QUOTE_NOTE_BYTES)
            })
            .collect();
        notes.sort();
        for n in notes {
            let Ok(text) = std::fs::read_to_string(&n) else {
                continue;
            };
            let Some((qs, skipped)) = extract_quotes(&text) else {
                continue;
            };
            scan.notes += 1;
            scan.skipped += skipped;
            for q in qs {
                if seen.insert(q.text.clone()) {
                    scan.quotes.push(q);
                }
            }
        }
    }
    scan
}

fn assemble(gallery: Vec<GalleryEntry>, quotes: Vec<Quote>, images: AwayImages) -> Away {
    let index = AwayIndex { gallery, quotes };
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

/// One full away build: gallery from `gallery_dir`, quotes from `vault` (none without one).
/// Silent; [`AwayBuilder`] owns the logging and the keep-last-good-quotes policy.
pub fn build(gallery_dir: &Path, vault: Option<&Path>, cache: &mut GalleryCache) -> Away {
    let (gallery, images) = build_gallery(gallery_dir, cache);
    let scan = vault.map(vault_quotes).unwrap_or_default();
    assemble(gallery, scan.quotes, images)
}

/// The away build rounds: the gallery is rebuilt every round; the quotes are the vault's, except
/// that a round with no vault, or a scan with zero quotes, keeps the previously published quotes
/// (logged once on the transition). Logs a line on the first round and whenever the published
/// index changes, not every round.
pub struct AwayBuilder {
    gallery_dir: PathBuf,
    cache: GalleryCache,
    prev: Option<Arc<Away>>,
    stale: bool,
}

impl AwayBuilder {
    pub fn new(gallery_dir: PathBuf) -> AwayBuilder {
        AwayBuilder {
            gallery_dir,
            cache: GalleryCache::default(),
            prev: None,
            stale: false,
        }
    }

    /// One round; returns the snapshot to publish.
    pub fn step(&mut self, vault: Option<&Path>) -> Arc<Away> {
        let (gallery, images) = build_gallery(&self.gallery_dir, &mut self.cache);
        let scan = vault.map(vault_quotes);
        let prev_quotes = self.prev.as_ref().map_or(0, |p| p.index.quotes.len());
        let scan_empty = scan.as_ref().is_none_or(|s| s.quotes.is_empty());
        let keep = scan_empty && prev_quotes > 0;
        if keep && !self.stale {
            eprintln!(
                "datapad-feed: quotes: {} this round; keeping the previous {prev_quotes}",
                if vault.is_none() {
                    "no vault"
                } else {
                    "0 found"
                }
            );
        }
        self.stale = keep;
        let quotes = match (&scan, keep, &self.prev) {
            (_, true, Some(p)) => p.index.quotes.clone(),
            (Some(s), ..) => s.quotes.clone(),
            _ => Vec::new(),
        };
        let a = assemble(gallery, quotes, images);
        let changed = self
            .prev
            .as_ref()
            .is_none_or(|p| p.index_json != a.index_json);
        if changed {
            if let Some(s) = scan.as_ref().filter(|_| !keep) {
                eprintln!(
                    "datapad-feed: quotes: {} extracted, {} skipped from {} notes",
                    s.quotes.len(),
                    s.skipped,
                    s.notes
                );
            }
            eprintln!(
                "datapad-feed: away rebuilt: {} gallery ({} reused, {} encoded), {} quotes",
                a.index.gallery.len(),
                self.cache.reused,
                self.cache.encoded,
                a.index.quotes.len()
            );
        }
        let a = Arc::new(a);
        self.prev = Some(a.clone());
        a
    }
}

/// The away builder loop (its own thread; never returns): rebuilds every `every`, resolving
/// the vault with `vault` (e.g. `--vault`, else the cv daemon's root; `None` = no quotes this
/// round, the previous ones are kept). The gallery half never depends on the daemon.
pub fn run_builder(
    gallery_dir: PathBuf,
    mut vault: impl FnMut() -> Option<PathBuf>,
    slot: AwaySlot,
    every: Duration,
) {
    let mut builder = AwayBuilder::new(gallery_dir);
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
mod tests {
    use super::*;
    use feeds::models::QuoteAnchor;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-away-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes a v2 manifest marking every one of `names` assessed (no-quote) in both orientations.
    fn assess_all(dir: &Path, names: &[&str]) {
        let body: Vec<String> = names
            .iter()
            .map(|n| {
                format!(r#""{n}":{{"portrait":{{"regions":[]}},"landscape":{{"regions":[]}}}}"#)
            })
            .collect();
        let m = format!(r#"{{"version":2,"images":{{{}}}}}"#, body.join(","));
        fs::write(dir.join(GALLERY_MANIFEST), m).unwrap();
    }

    const NOTE: &str = "# 3-2-1\n\n## 3 IDEAS FROM ME\n\nI.\n\nnot a quote\n\n## 2 QUOTES FROM OTHERS\n\nI.\n\nJournalist and author **Hunter S. Thompson** on going for it:\n\n“Who is the happier man, he who has braved the storm of life and lived?”\n\n*Source: Security (1955)*---\n\nII.\n\n**Mike Deegan,** head coach, on success:\n\n“Show up every day.\n\nDo it with joy.”\n\n*Source:* [*The Denisonian*](https://example.com/x)\n\nIII.\n\nNobody in bold on this one:\n\n“Orphan text.”\n\nIV.\n\nWriter **Roger Ebert** on life:\n\n“We must try.”\n\n## 1 QUESTION FOR YOU\n\nII.\n\n**Not** “a quote”\n";

    #[test]
    fn quote_extractor_real_shape() {
        let (qs, skipped) = extract_quotes(NOTE).unwrap();
        assert_eq!(skipped, 1, "the entry without a bold name");
        assert_eq!(qs.len(), 3);
        assert_eq!(qs[0].who, "Hunter S. Thompson");
        assert_eq!(
            qs[0].text,
            "Who is the happier man, he who has braved the storm of life and lived?"
        );
        assert_eq!(
            qs[0].source.as_deref(),
            Some("Security (1955)"),
            "glued --- stripped"
        );
        assert_eq!(qs[1].who, "Mike Deegan");
        assert_eq!(qs[1].text, "Show up every day.\nDo it with joy.");
        assert_eq!(qs[1].source.as_deref(), Some("The Denisonian"));
        assert_eq!(qs[2].who, "Roger Ebert");
        assert_eq!(qs[2].source, None);
        assert_eq!(extract_quotes("# x\n\n## 3 IDEAS FROM ME\n\nI.\n"), None);
    }

    #[test]
    fn editorial_source_table() {
        let dropped = [
            "This quote is unconfirmed and has probably been modified over the years. Engels wrote in German and the more common phrasing translates to something like, “Every step of real movement is more important than a dozen programs.”",
            "The first quote is unsourced. The second is from the USC Gould School of Law Commencement Address (May 13, 2007)",
            "“The Center of Why?” (November 11, 2004). Later in the talk, Kay says, “You can't learn to see until you realize you are blind.”",
        ];
        let kept = [
            "The Alchemist",
            "WIRED Interview (March 2009)",
            "The Testament of a Furniture Dealer (1976).",
            "The Denisonian (April 22, 2026), paraphrased",
            "Who Am I? And If So, How Many?",
        ];
        for s in dropped {
            let note = format!(
                "## 2 QUOTES FROM OTHERS\n\nI.\n\n**A** on b:\n\n“Text.”\n\n*Source: {s}*\n"
            );
            assert_eq!(extract_quotes(&note).unwrap().0[0].source, None, "{s}");
        }
        for s in kept {
            let note = format!(
                "## 2 QUOTES FROM OTHERS\n\nI.\n\n**A** on b:\n\n“Text.”\n\n*Source: {s}*\n"
            );
            let got = extract_quotes(&note).unwrap().0[0].source.clone();
            assert_eq!(got.as_deref(), Some(s.trim_end_matches('-')), "{s}");
        }
    }

    #[test]
    fn vault_quotes_newest_first_and_deduped() {
        let v = tmp("vault");
        for (day, name) in [
            ("2026-01-01", "3-2-1 Old.md"),
            ("2026-02-01", "3-2-1 New.md"),
        ] {
            fs::create_dir_all(v.join("daily/day").join(day)).unwrap();
            fs::write(v.join("daily/day").join(day).join(name), NOTE).unwrap();
        }
        let other = "## 2 QUOTES FROM OTHERS\n\nI.\n\n**Z** on z:\n\n“Fresh.”\n";
        fs::write(v.join("daily/day/2026-02-01/3-2-1 A.md"), other).unwrap();
        fs::write(v.join("daily/day/2026-02-01/no-match.md"), other).unwrap();
        fs::write(v.join("daily/day/2026-02-01/3-2-1 none.md"), "# nothing").unwrap();
        let s = vault_quotes(&v);
        assert_eq!(s.notes, 3);
        assert_eq!(s.skipped, 2, "one malformed entry per copy of NOTE");
        let whos: Vec<&str> = s.quotes.iter().map(|q| q.who.as_str()).collect();
        assert_eq!(
            whos,
            ["Z", "Hunter S. Thompson", "Mike Deegan", "Roger Ebert"]
        );
        assert!(vault_quotes(&v.join("missing")).quotes.is_empty());
    }

    #[test]
    fn gallery_listing_filter_cap_missing() {
        let d = tmp("list");
        assert!(gallery_files(&d.join("missing")).is_empty());
        for i in 0..MAX_GALLERY + 6 {
            fs::write(d.join(format!("img{i:02}.PNG")), b"x").unwrap();
        }
        fs::write(d.join("a.txt"), b"x").unwrap();
        fs::write(d.join("a.jpeg"), b"x").unwrap();
        fs::create_dir_all(d.join("sub.png")).unwrap();
        let f = gallery_files(&d);
        assert_eq!(f.len(), MAX_GALLERY);
        assert_eq!(f[0].file_name().unwrap(), "a.jpeg");
        assert_eq!(f[1].file_name().unwrap(), "img00.PNG");
        assert!(f.iter().all(|p| p.is_file()));
    }

    /// Read-only measurement against the live vault (WP-4 gate 3).
    #[test]
    #[ignore]
    fn live_vault_quote_count() {
        let s = vault_quotes(Path::new("~/vault"));
        println!(
            "live quotes: {} extracted, {} skipped from {} notes",
            s.quotes.len(),
            s.skipped,
            s.notes
        );
        for q in s.quotes.iter().take(3) {
            println!(
                "  {:?} / {:?} / {:?}",
                q.who,
                q.source,
                q.text.chars().take(60).collect::<String>()
            );
        }
    }

    fn pgm(w: u32, h: u32) -> Vec<u8> {
        let mut b = format!("P5\n# trial\n{w} {h}\n255\n").into_bytes();
        b.extend((0..w * h).map(|i| (i % 16 * 17) as u8));
        b
    }

    #[test]
    fn pgm_passthrough_and_cache() {
        let d = tmp("pgm");
        let sheet = pgm(1072, 1448);
        fs::write(d.join("sheet.pgm"), &sheet).unwrap();
        fs::write(d.join("small.pgm"), pgm(4, 4)).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::new_luma8(40, 20)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        fs::write(d.join("photo.png"), &png).unwrap();
        assess_all(&d, &["sheet.pgm", "small.pgm", "photo.png"]);
        let mut cache = GalleryCache::default();
        let (entries, images) = build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 3);
        assert_eq!(entries.len(), 2, "wrong-size PGM skipped entirely");
        let sheet_e = entries
            .iter()
            .find(|e| e.id == item_id("sheet.pgm"))
            .unwrap();
        assert!(sheet_e.portrait.is_some() && sheet_e.landscape.is_none());
        let got = images
            .get(&(sheet_e.id.clone(), Orientation::Portrait))
            .unwrap();
        assert_eq!(
            got.as_slice(),
            sheet.as_slice(),
            "byte-identical passthrough"
        );
        let photo = entries
            .iter()
            .find(|e| e.id == item_id("photo.png"))
            .unwrap();
        for o in Orientation::ALL {
            let b = images.get(&(photo.id.clone(), o)).unwrap();
            let (w, h, off) = pgm_header(b).unwrap();
            assert_eq!((w, h), o.size());
            assert_eq!(b.len(), off + (w * h) as usize);
        }
        let _ = build_gallery(&d, &mut cache);
        assert_eq!(
            (cache.reused, cache.encoded),
            (3, 0),
            "unchanged files not re-encoded"
        );
    }

    #[test]
    fn manifest_sets_anchors_and_bad_parts_are_ignored() {
        let d = tmp("manifest");
        fs::write(d.join("a.pgm"), pgm(1072, 1448)).unwrap();
        fs::write(d.join("b.pgm"), pgm(1072, 1448)).unwrap();
        // missing manifest: silent, no anchors
        let (e, _) = build_gallery(&d, &mut GalleryCache::default());
        assert!(e.iter().all(|e| e.quote.is_none()));
        let files = ["a.pgm".to_string(), "b.pgm".to_string()];
        let (m, w) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && w.is_empty());
        fs::write(
            d.join(GALLERY_MANIFEST),
            r#"{"a.pgm":{"quote":"bottom"},"b.pgm":{"quote":"sideways"},"gone.png":{"quote":"top"}}"#,
        )
        .unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert_eq!(
            m.images["a.pgm"].regions(Orientation::Portrait),
            Some(&[crate::manifest::BOTTOM_BAND][..])
        );
        assert_eq!(m.images["b.pgm"], crate::manifest::ImageMeta::default());
        assert_eq!(warns.len(), 2, "{warns:?}");
        let mut cache = GalleryCache::default();
        let (e, _) = build_gallery(&d, &mut cache);
        let by = |n: &str| e.iter().find(|e| e.id == item_id(n)).cloned();
        let a = by("a.pgm").unwrap();
        assert_eq!(a.quote, None, "bottom is not off on the wire");
        assert_eq!(
            a.regions(Orientation::Landscape),
            Some(&[crate::manifest::BOTTOM_BAND][..])
        );
        assert!(by("b.pgm").is_none(), "b unassessed: not served");
        assert_eq!(cache.manifest_warned.len(), 2);
        // unparsable and oversized manifests are ignored whole
        fs::write(d.join(GALLERY_MANIFEST), "{nope").unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && warns.len() == 1);
        fs::write(
            d.join(GALLERY_MANIFEST),
            vec![b' '; crate::manifest::MAX_MANIFEST_BYTES as usize + 1],
        )
        .unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && warns.len() == 1);
        // .json is not a gallery image
        assert!(gallery_files(&d)
            .iter()
            .all(|p| p.extension().unwrap() == "pgm"));
    }

    fn gradient_png(w: u32, h: u32) -> Vec<u8> {
        let img =
            image::GrayImage::from_fn(w, h, |x, y| image::Luma([((x * 7 + y * 3) % 256) as u8]));
        let mut png = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn landscape_crop_positions_and_centre_is_today() {
        let src = gradient_png(60, 120);
        let l = Orientation::Landscape;
        let centre = encode_for(&src, l, 500).unwrap();
        let today = encode_pgm_with(
            &src,
            &EncodeOpts {
                box_w: 1448,
                box_h: 1072,
                fit: Fit::Cover,
                ..EncodeOpts::default()
            },
        )
        .unwrap()
        .2;
        assert_eq!(centre, today);
        let (top, bottom) = (
            encode_for(&src, l, 0).unwrap(),
            encode_for(&src, l, 1000).unwrap(),
        );
        assert!(top != centre && bottom != centre && top != bottom);
        assert_eq!(top.len(), centre.len());
    }

    #[test]
    fn manifest_v2_drives_landscape_and_wire() {
        let d = tmp("v2");
        fs::write(d.join("a.png"), gradient_png(60, 120)).unwrap();
        fs::write(d.join("b.png"), gradient_png(60, 120)).unwrap();
        let mut cache = GalleryCache::default();
        assess_all(&d, &["a.png", "b.png"]);
        let (_, before) = build_gallery(&d, &mut cache);
        let ida = item_id("a.png");
        let manifest = |crop: u16| {
            format!(
                r#"{{"version":2,"images":{{
                "a.png":{{"portrait":{{"regions":[]}},"landscape":{{"crop":{crop},"regions":[]}}}},
                "b.png":{{"portrait":{{"quotiness":"high","regions":[]}},"landscape":{{"ok":false,"quotiness":"low"}}}}}}}}"#
            )
        };
        fs::write(d.join(GALLERY_MANIFEST), manifest(500)).unwrap();
        let (e, imgs) = build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 1, "only b (ok changed) re-encodes");
        let by = |n: &str| e.iter().find(|x| x.id == item_id(n)).unwrap().clone();
        let (a, b) = (by("a.png"), by("b.png"));
        assert_eq!(
            a.quote,
            Some(QuoteAnchor::Off),
            "both orientations no-quote"
        );
        assert_eq!(b.quote, None, "landscape unassessed");
        assert_eq!(b.portrait_quotiness, Some(feeds::models::Quotiness::High));
        assert_eq!(b.landscape_quotiness, Some(feeds::models::Quotiness::Low));
        assert!(b.landscape.is_none() && b.portrait.is_some());
        assert!(!imgs.contains_key(&(b.id.clone(), Orientation::Landscape)));
        assert_eq!(
            imgs[&(ida.clone(), Orientation::Landscape)],
            before[&(ida.clone(), Orientation::Landscape)],
            "crop 500 is the default-crop bytes"
        );
        fs::write(d.join(GALLERY_MANIFEST), manifest(0)).unwrap();
        let (e2, imgs2) = build_gallery(&d, &mut cache);
        assert_eq!(
            (cache.encoded, cache.reused),
            (1, 1),
            "crop-only change re-encodes a"
        );
        assert_ne!(
            imgs2[&(ida.clone(), Orientation::Landscape)],
            imgs[&(ida.clone(), Orientation::Landscape)]
        );
        assert_eq!(
            imgs2[&(ida.clone(), Orientation::Portrait)],
            imgs[&(ida, Orientation::Portrait)]
        );
        assert_ne!(
            e2.iter().find(|x| x.id == a.id).unwrap().landscape,
            a.landscape
        );
    }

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
        assert_eq!(first.index.quotes.len(), 3);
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
        // never any quotes: stays empty
        assert!(AwayBuilder::new(g).step(None).index.quotes.is_empty());
    }

    fn pgm_of(w: usize, h: usize, px: &[u8]) -> Vec<u8> {
        let mut v = format!("P5\n{w} {h}\n255\n").into_bytes();
        v.extend_from_slice(px);
        v
    }

    #[test]
    fn rotate_pgm_turns_both_ways_and_round_trips() {
        // 2 wide x 3 tall:  1 2 / 3 4 / 5 6
        let src = pgm_of(2, 3, &[1, 2, 3, 4, 5, 6]);
        let cw = rotate_pgm(&src, true).unwrap();
        assert_eq!(cw, pgm_of(3, 2, &[5, 3, 1, 6, 4, 2]));
        let ccw = rotate_pgm(&src, false).unwrap();
        assert_eq!(ccw, pgm_of(3, 2, &[2, 4, 6, 1, 3, 5]));
        assert_eq!(rotate_pgm(&cw, false).unwrap(), src);
        assert_eq!(rotate_pgm(&ccw, true).unwrap(), src);
        assert!(rotate_pgm(b"P5\n2 3\n255\n\x01", true).is_none());
        assert!(rotate_pgm(b"junk", true).is_none());
    }

    #[test]
    fn landscape_rotate_is_the_portrait_frame_turned_and_changes_the_rev() {
        let src = gradient_png(60, 120);
        let portrait = encode_for(&src, Orientation::Portrait, 500).unwrap();
        let cw = encode_landscape(&src, 0, Some(90)).unwrap();
        let ccw = encode_landscape(&src, 1000, Some(270)).unwrap();
        assert_eq!(cw, rotate_pgm(&portrait, true).unwrap());
        assert_eq!(ccw, rotate_pgm(&portrait, false).unwrap());
        assert_eq!(pgm_header(&cw).map(|(w, h, _)| (w, h)), Some((1448, 1072)));
        assert_eq!(
            encode_landscape(&src, 0, None),
            encode_for(&src, Orientation::Landscape, 0),
            "absent rotate is the crop"
        );
        assert!(encode_landscape(&src, 0, Some(45)).is_none());

        let d = tmp("rotate");
        fs::write(d.join("a.png"), &src).unwrap();
        let rev_with = |rot: &str| {
            let m = format!(
                r#"{{"version":2,"images":{{"a.png":{{"landscape":{{"crop":0,"regions":[]{rot}}}}}}}}}"#
            );
            fs::write(d.join(GALLERY_MANIFEST), m).unwrap();
            let (e, imgs) = build_gallery(&d, &mut GalleryCache::default());
            let img = imgs[&(item_id("a.png"), Orientation::Landscape)].clone();
            (e[0].landscape.clone().unwrap(), img)
        };
        let (r0, i0) = rev_with("");
        let (r90, i90) = rev_with(r#","rotate":90"#);
        let (r270, i270) = rev_with(r#","rotate":270"#);
        assert!(
            r0 != r90 && r0 != r270 && r90 != r270,
            "three distinct revs"
        );
        assert_eq!(*i90, cw, "crop ignored when rotated");
        assert_eq!(*i270, rotate_pgm(&portrait, false).unwrap());
        assert_eq!(*i0, encode_for(&src, Orientation::Landscape, 0).unwrap());
        // changing only rotate re-encodes through the cache
        let mut cache = GalleryCache::default();
        build_gallery(&d, &mut cache);
        fs::write(
            d.join(GALLERY_MANIFEST),
            r#"{"version":2,"images":{"a.png":{"landscape":{"crop":0,"regions":[]}}}}"#,
        )
        .unwrap();
        build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 1, "rotate change re-encodes");
        build_gallery(&d, &mut cache);
        assert_eq!((cache.encoded, cache.reused), (0, 1));
        let _ = fs::remove_dir_all(&d);
    }
}
