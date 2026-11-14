//! Away-screen assets: the gallery (host images encoded to panel-sized 16-gray PGMs in both
//! orientations, cached by file stamp) and quotes extracted from the vault's 3-2-1 notes.
//! Built off the request path by [`run_builder`]; served by `http` from an [`AwaySlot`].

use crate::bundle::{encode_pgm_with, item_id, item_rev, EncodeOpts, Fit};
use feeds::models::{AwayIndex, GalleryEntry, Orientation, Quote};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// At most this many gallery images are served (sorted by file name).
pub const MAX_GALLERY: usize = 24;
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
/// is cover-cropped to the box through the encoder.
pub fn encode_for(bytes: &[u8], o: Orientation) -> Option<Vec<u8>> {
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
        ..EncodeOpts::default()
    };
    encode_pgm_with(bytes, &opts).map(|(_, _, pgm)| pgm)
}

type Encoded = [Option<Arc<Vec<u8>>>; 2];

/// Encoded gallery images kept across rebuilds, keyed by source path, invalidated by stamp.
#[derive(Debug, Default)]
pub struct GalleryCache {
    entries: HashMap<PathBuf, (Stamp, Encoded)>,
    /// Files reused / encoded by the last build.
    pub reused: usize,
    pub encoded: usize,
}

/// The gallery entries and images for `dir`, reusing `cache` for unchanged files (the cache is
/// pruned to this build's files). A file with no image in either orientation is skipped.
pub fn build_gallery(dir: &Path, cache: &mut GalleryCache) -> (Vec<GalleryEntry>, AwayImages) {
    cache.reused = 0;
    cache.encoded = 0;
    let mut keep = HashSet::new();
    let (mut entries, mut images) = (Vec::new(), HashMap::new());
    for path in gallery_files(dir) {
        let Some(st) = stamp(&path) else { continue };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let enc = match cache.entries.get(&path) {
            Some((s, e)) if *s == st => {
                cache.reused += 1;
                e.clone()
            }
            _ => {
                cache.encoded += 1;
                let bytes = std::fs::read(&path).unwrap_or_default();
                let e: Encoded = Orientation::ALL.map(|o| encode_for(&bytes, o).map(Arc::new));
                for (o, img) in Orientation::ALL.iter().zip(&e) {
                    if img.is_none() {
                        eprintln!(
                            "datapad-feed: gallery {name:?}: no {} image (undecodable or a PGM of another size)",
                            o.name()
                        );
                    }
                }
                cache.entries.insert(path.clone(), (st, e.clone()));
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
        .filter(|s| !s.is_empty());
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

/// One full away build: gallery from `gallery_dir`, quotes from `vault` (none without one).
pub fn build(gallery_dir: &Path, vault: Option<&Path>, cache: &mut GalleryCache) -> Away {
    let (gallery, images) = build_gallery(gallery_dir, cache);
    let scan = vault.map(vault_quotes).unwrap_or_default();
    eprintln!(
        "datapad-feed: quotes: {} extracted, {} skipped from {} notes",
        scan.quotes.len(),
        scan.skipped,
        scan.notes
    );
    let index = AwayIndex {
        gallery,
        quotes: scan.quotes,
    };
    let index_json = serde_json::to_string(&index).unwrap_or_else(|_| "{}".into());
    Away {
        index,
        index_json,
        images,
    }
}

/// The away builder loop (its own thread; never returns): rebuilds every `every`, resolving
/// the vault with `vault` (e.g. `--vault`, else the cv daemon's root; `None` = no quotes this
/// round). The gallery half never depends on the daemon.
pub fn run_builder(
    gallery_dir: PathBuf,
    mut vault: impl FnMut() -> Option<PathBuf>,
    slot: AwaySlot,
    every: Duration,
) {
    let mut cache = GalleryCache::default();
    loop {
        let v = vault();
        let a = build(&gallery_dir, v.as_deref(), &mut cache);
        eprintln!(
            "datapad-feed: away rebuilt: {} gallery ({} reused, {} encoded), {} quotes",
            a.index.gallery.len(),
            cache.reused,
            cache.encoded,
            a.index.quotes.len()
        );
        if let Ok(mut s) = slot.lock() {
            *s = Some(Arc::new(a));
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-away-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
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
        for i in 0..30 {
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
}
