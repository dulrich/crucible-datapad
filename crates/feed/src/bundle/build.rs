//! Bundle building: item ids and revisions, the per-note render cache, `build_with`.

use super::image::{is_failed, process_images, ImageSource, ENCODER_VERSION};
use super::select::day_string;
use super::{resolve_under, stamp, Bundle, Candidate, Item, Stamp, MAX_NOTE_BYTES};
use crate::markdown;
use crate::timeutil::rfc3339_utc;
use feeds::models::{ReadingEntry, ReadingIndex, ReadingItem};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fnv1a(seed: u64, data: &[u8]) -> u64 {
    let mut h = seed;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Stable, URL-safe opaque id: 128-bit FNV-1a (two seeds) of the vault-relative path, hex.
pub fn item_id(path: &str) -> String {
    format!(
        "{:016x}{:016x}",
        fnv1a(0xcbf2_9ce4_8422_2325, path.as_bytes()),
        fnv1a(0x8422_2325_cbf2_9ce4, path.as_bytes())
    )
}

/// Per-item revision: lowercase hex FNV-1a 64 over the doc JSON bytes followed by each image
/// file's bytes in ordinal order (plain concatenation, no separators).
pub fn item_rev(doc: &str, imgs: &[Vec<u8>]) -> String {
    let mut h = fnv1a(0xcbf2_9ce4_8422_2325, doc.as_bytes());
    for i in imgs {
        h = fnv1a(h, i);
    }
    format!("{h:016x}")
}

/// Note revision: lowercase hex FNV-1a 64 over the doc JSON, [`ENCODER_VERSION`], then each
/// image dependency's path and stamp (size, mtime) in order. Images are encoded on request, so
/// their bytes are not hashed; the encoder version stands in for the pipeline.
pub fn note_rev(doc: &str, deps: &[(PathBuf, Option<Stamp>)]) -> String {
    let mut h = fnv1a(0xcbf2_9ce4_8422_2325, doc.as_bytes());
    h = fnv1a(h, b"\0");
    h = fnv1a(h, ENCODER_VERSION.as_bytes());
    for (p, s) in deps {
        h = fnv1a(h, b"\0");
        h = fnv1a(h, p.as_os_str().as_encoded_bytes());
        match s {
            Some((len, mtime)) => {
                let t = mtime
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                h = fnv1a(h, &len.to_le_bytes());
                h = fnv1a(h, &t.to_le_bytes());
            }
            None => h = fnv1a(h, b"-"),
        }
    }
    format!("{h:016x}")
}

fn failed_count(deps: &[(PathBuf, Option<Stamp>)]) -> usize {
    deps.iter()
        .filter(|(p, s)| s.as_ref().is_some_and(|s| is_failed(p, s)))
        .count()
}

/// One note's rendered output and what it was rendered from.
#[derive(Debug)]
struct CachedNote {
    note: Stamp,
    title: String,
    publication: Option<String>,
    /// Every image file the note resolved to, with its stamp then.
    deps: Vec<(PathBuf, Option<Stamp>)>,
    doc: String,
    /// How many of `deps` were known encode failures at render time (a new one re-renders).
    failed: usize,
    /// The note's image sources (no pixel data); shared with every bundle serving the note.
    imgs: Arc<Vec<ImageSource>>,
    /// [`note_rev`] of `doc` + `deps`, computed once at render time.
    rev: String,
    built_at: u64,
}

/// Re-render a cached note at least this often (picks up attachments that appeared later).
pub const NOTE_CACHE_MAX_AGE: u64 = 3600;

/// Rendered notes kept across rebuilds, keyed by vault-relative path. A note is re-rendered
/// when its file, any image file it resolved to, its title or publication changed, or its
/// entry is older than [`NOTE_CACHE_MAX_AGE`].
#[derive(Debug, Default)]
pub struct NoteCache {
    entries: HashMap<String, CachedNote>,
    /// Notes reused / rendered by the last build.
    pub reused: usize,
    pub rendered: usize,
}

impl NoteCache {
    fn fresh(&self, path: &str, note: Stamp, c: &Candidate, now: u64) -> bool {
        self.entries.get(path).is_some_and(|e| {
            e.note == note
                && e.title == c.title
                && e.publication == c.publication
                && now.saturating_sub(e.built_at) < NOTE_CACHE_MAX_AGE
                && e.deps.iter().all(|(p, s)| stamp(p) == *s)
                && failed_count(&e.deps) == e.failed
        })
    }
}

/// [`build`] reusing `cache` for unchanged notes; the cache is pruned to this build's notes.
pub fn build_with(cands: &[Candidate], vault: &Path, now: u64, cache: &mut NoteCache) -> Bundle {
    let fetched = rfc3339_utc(now);
    let mut keep = std::collections::HashSet::new();
    cache.reused = 0;
    cache.rendered = 0;
    let mut entries = Vec::new();
    let mut records: HashMap<String, Item> = HashMap::new();
    let mut skipped = 0;
    for c in cands {
        let id = item_id(&c.path);
        let file = resolve_under(vault, &c.path).filter(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_NOTE_BYTES)
        });
        let Some((file, note)) = file.and_then(|p| stamp(&p).map(|s| (p, s))) else {
            skipped += 1;
            continue;
        };
        if records.contains_key(&id) {
            continue;
        }
        if cache.fresh(&c.path, note, c, now) {
            cache.reused += 1;
        } else {
            let Ok(text) = std::fs::read_to_string(&file) else {
                skipped += 1;
                continue;
            };
            let mut blocks = markdown::to_blocks(&text);
            let mut deps = Vec::new();
            let imgs = process_images(&mut blocks, vault, &c.path, &id, &mut deps);
            let doc = ReadingItem {
                id: id.clone(),
                title: c.title.clone(),
                publication: c.publication.clone(),
                blocks: blocks.into_iter().map(|b| b.wire).collect(),
            };
            let doc = serde_json::to_string(&doc).unwrap_or_default();
            let rev = note_rev(&doc, &deps);
            let entry = CachedNote {
                note,
                title: c.title.clone(),
                publication: c.publication.clone(),
                failed: failed_count(&deps),
                deps,
                doc,
                imgs: Arc::new(imgs),
                rev,
                built_at: now,
            };
            cache.entries.insert(c.path.clone(), entry);
            cache.rendered += 1;
        }
        let e = &cache.entries[&c.path];
        keep.insert(c.path.clone());
        entries.push(ReadingEntry {
            id: id.clone(),
            title: c.title.clone(),
            publication: c.publication.clone(),
            minutes: c.minutes,
            fetched_at: fetched.clone(),
            rev: Some(e.rev.clone()),
            date: c.created_day.map(day_string),
            queue: c.queue.clone(),
            queues: c.queues.clone(),
        });
        records.insert(
            id,
            Item {
                doc: e.doc.clone(),
                images: e.imgs.clone(),
                path: c.path.clone(),
                rev: e.rev.clone(),
            },
        );
    }
    cache.entries.retain(|p, _| keep.contains(p));
    let index_json = serde_json::to_string(&ReadingIndex { items: entries }).unwrap_or_default();
    Bundle {
        built_at: now,
        index_json,
        items: records,
        skipped,
        write_socket: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::testkit::{build, cand, vault_dir};
    use serde_json::json;
    use std::fs;

    #[test]
    fn build_renders_index_and_docs() {
        let d = vault_dir("build");
        fs::write(
            d.join("in/a.md"),
            "---\nread: false\n---\n# Heading\n\nPara with [[X|alias]] and ![[e.png]].\n\n- item\n\n> q\n",
        )
        .unwrap();
        let cands = vec![
            Candidate {
                path: "in/a.md".into(),
                title: "A".into(),
                publication: Some("P".into()),
                minutes: Some(4),
                created_day: None,
                queue: None,
                queues: vec![],
            },
            Candidate {
                path: "in/gone.md".into(),
                title: "G".into(),
                publication: None,
                minutes: None,
                created_day: None,
                queue: None,
                queues: vec![],
            },
            Candidate {
                path: "../escape.md".into(),
                title: "E".into(),
                publication: None,
                minutes: None,
                created_day: None,
                queue: None,
                queues: vec![],
            },
        ];
        let b = build(&cands, &d, 1_000_000_000);
        assert_eq!(b.skipped, 2);
        let idx: serde_json::Value = serde_json::from_str(&b.index_json).unwrap();
        let items = idx["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        let id = items[0]["id"].as_str().unwrap();
        assert_eq!(id, item_id("in/a.md"));
        assert!(id.bytes().all(|c| c.is_ascii_hexdigit()) && !id.contains("a.md"));
        assert_eq!(items[0]["title"], "A");
        assert_eq!(items[0]["publication"], "P");
        assert_eq!(items[0]["minutes"], 4);
        assert_eq!(items[0]["fetchedAt"], "2001-09-09T01:46:40Z");
        let doc: serde_json::Value = serde_json::from_str(&b.items[id].doc).unwrap();
        assert_eq!(doc["id"], id);
        assert_eq!(
            doc["blocks"],
            json!([
                {"kind": "heading", "text": "Heading", "level": 1},
                {"kind": "paragraph", "text": "Para with alias and", "level": null},
                {"kind": "image", "level": null, "src": null, "alt": "e"},
                {"kind": "paragraph", "text": ".", "level": null},
                {"kind": "listItem", "text": "item", "level": null},
                {"kind": "quote", "text": "q", "level": null}
            ])
        );
    }

    #[test]
    fn index_date_present_when_known_and_round_trips() {
        let d = vault_dir("idxdate");
        fs::write(d.join("in/a.md"), "a **b**\n").unwrap();
        fs::write(d.join("in/b.md"), "b\n").unwrap();
        let mut known = cand("in/a.md");
        known.created_day = Some(crate::timeutil::days_from_civil(2026, 11, 13));
        let b = build(&[known, cand("in/b.md")], &d, 1_000_000_000);
        let idx: serde_json::Value = serde_json::from_str(&b.index_json).unwrap();
        assert_eq!(idx["items"][0]["date"], "2026-11-13");
        assert!(
            idx["items"][1].get("date").is_none(),
            "unknown day: omitted"
        );
        let r: feeds::models::ReadingIndex = serde_json::from_str(&b.index_json).unwrap();
        assert_eq!(r.items[0].date.as_deref(), Some("2026-11-13"));
        assert_eq!(r.items[1].date, None);
        let doc: feeds::models::ReadingItem =
            serde_json::from_str(&b.items[&item_id("in/a.md")].doc).unwrap();
        assert_eq!(doc.blocks[0].bold, vec![(2, 3)]);
    }

    #[test]
    fn note_cache_reuses_unchanged_and_rerenders_changed() {
        let d = vault_dir("ncache");
        image::RgbImage::new(4, 4).save(d.join("in/p.png")).unwrap();
        fs::write(d.join("in/a.md"), "one ![p](p.png)\n").unwrap();
        fs::write(d.join("in/b.md"), "two\n").unwrap();
        let cands = vec![cand("in/a.md"), cand("in/b.md")];
        let mut c = NoteCache::default();
        let t = 1_000_000_000;
        let b1 = build_with(&cands, &d, t, &mut c);
        assert_eq!((c.reused, c.rendered), (0, 2));
        let b2 = build_with(&cands, &d, t + 10, &mut c);
        assert_eq!((c.reused, c.rendered), (2, 0));
        assert_eq!(b1.items.len(), b2.items.len());
        for (id, i1) in &b1.items {
            assert_eq!(
                (&i1.doc, &i1.images),
                (&b2.items[id].doc, &b2.items[id].images)
            );
        }
        // a changed note (size differs) and a changed image each force a re-render
        fs::write(d.join("in/b.md"), "two, edited\n").unwrap();
        let b3 = build_with(&cands, &d, t + 20, &mut c);
        assert_eq!((c.reused, c.rendered), (1, 1));
        assert!(b3.items[&item_id("in/b.md")].doc.contains("two, edited"));
        image::RgbImage::new(8, 8).save(d.join("in/p.png")).unwrap();
        build_with(&cands, &d, t + 30, &mut c);
        assert_eq!((c.reused, c.rendered), (1, 1));
        // a title change re-renders; old entries age out; dropped notes are pruned
        let mut renamed = cands.clone();
        renamed[1].title = "New".into();
        build_with(&renamed, &d, t + 40, &mut c);
        assert_eq!((c.reused, c.rendered), (1, 1));
        build_with(&renamed, &d, t + 40 + NOTE_CACHE_MAX_AGE, &mut c);
        assert_eq!((c.reused, c.rendered), (0, 2));
        build_with(&renamed[..1], &d, t + 50 + NOTE_CACHE_MAX_AGE, &mut c);
        assert_eq!(c.entries.len(), 1);
    }

    fn revs(b: &Bundle) -> HashMap<String, String> {
        let v: serde_json::Value = serde_json::from_str(&b.index_json).unwrap();
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["id"].as_str().unwrap().to_string(),
                    i["rev"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn note_rev_tracks_doc_stamps_and_encoder() {
        // invariant (d)
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000);
        let p = PathBuf::from("/v/a.png");
        let deps = vec![(p.clone(), Some((10u64, t)))];
        let r = note_rev("doc", &deps);
        assert_eq!(r, note_rev("doc", &deps), "stable");
        assert_eq!(r.len(), 16);
        assert_ne!(r, note_rev("doc2", &deps));
        assert_ne!(r, note_rev("doc", &[(p.clone(), Some((11, t)))]));
        let t2 = t + std::time::Duration::from_nanos(1);
        assert_ne!(r, note_rev("doc", &[(p.clone(), Some((10, t2)))]));
        assert_ne!(r, note_rev("doc", &[(p.clone(), None)]));
        assert_ne!(
            r,
            note_rev("doc", &[(PathBuf::from("/v/b.png"), Some((10, t)))])
        );
        assert_ne!(r, note_rev("doc", &[]));
        // the encoder version is mixed in: not the plain doc hash
        assert_ne!(note_rev("doc", &[]), item_rev("doc", &[]));
    }

    #[test]
    fn rev_is_stable_and_tracks_doc_and_images() {
        // empty input is the FNV-1a 64 offset basis; images chain onto the doc bytes
        assert_eq!(item_rev("", &[]), "cbf29ce484222325");
        assert_eq!(item_rev("ab", &[vec![1]]), item_rev("ab\u{1}", &[]));
        assert_ne!(item_rev("ab", &[vec![1]]), item_rev("ab", &[vec![2]]));
        let d = vault_dir("rev");
        image::RgbImage::new(4, 4).save(d.join("in/p.png")).unwrap();
        fs::write(d.join("in/a.md"), "one ![p](p.png)\n").unwrap();
        fs::write(d.join("in/b.md"), "two\n").unwrap();
        let cands = vec![cand("in/a.md"), cand("in/b.md")];
        let mut c = NoteCache::default();
        let b1 = build_with(&cands, &d, 100, &mut c);
        // a rebuild with a later fetchedAt keeps every rev; the id -> path map is complete
        let b2 = build_with(&cands, &d, 200, &mut c);
        let (r1, r2) = (revs(&b1), revs(&b2));
        assert_eq!(r1, r2);
        assert_eq!(r1.len(), 2);
        assert!(r1.values().all(|r| r.len() == 16
            && r.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))));
        assert_eq!(b1.items[&item_id("in/a.md")].path, "in/a.md");
        let (ia, ib) = (item_id("in/a.md"), item_id("in/b.md"));
        // an image change alone moves that item's rev only
        image::RgbImage::from_fn(8, 8, |x, _| image::Rgb([x as u8 * 9, 1, 2]))
            .save(d.join("in/p.png"))
            .unwrap();
        let r3 = revs(&build_with(&cands, &d, 300, &mut c));
        assert_ne!(r3[&ia], r1[&ia]);
        assert_eq!(r3[&ib], r1[&ib]);
        // a doc change moves it
        fs::write(d.join("in/b.md"), "two, edited\n").unwrap();
        let r4 = revs(&build_with(&cands, &d, 400, &mut c));
        assert_ne!(r4[&ib], r3[&ib]);
        assert_eq!(r4[&ia], r3[&ia]);
    }
}
