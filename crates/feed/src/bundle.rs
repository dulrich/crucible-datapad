//! Selection of unread Reading List rows from a `ViewResult`, vault path safety, and the
//! pre-rendered JSON bundle served over HTTP.

use crate::cv::{Cell, ViewResult};
use crate::markdown;
use crate::timeutil::{parse_day, rfc3339_utc};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Per-day sources cover the day notes of the last this-many days.
pub const WINDOW_DAYS: i64 = 30;
/// Upper bound on exported items.
pub const MAX_ITEMS: usize = 1000;
/// Notes larger than this are skipped.
const MAX_NOTE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub path: String,
    pub title: String,
    pub publication: Option<String>,
    pub minutes: Option<u32>,
    pub created_day: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexItem<'a> {
    id: &'a str,
    title: &'a str,
    publication: Option<&'a str>,
    minutes: Option<u32>,
    fetched_at: &'a str,
    rev: String,
    /// `YYYY-MM-DD` from `created_day`; omitted when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
}

#[derive(Serialize)]
struct Doc<'a> {
    id: &'a str,
    title: &'a str,
    publication: Option<&'a str>,
    blocks: &'a [markdown::Block],
}

/// A rendered snapshot: the index JSON and one JSON document per item id.
#[derive(Debug, Default)]
pub struct Bundle {
    pub built_at: u64,
    pub index_json: String,
    pub docs: HashMap<String, String>,
    /// PGM P5 bytes per item id, indexed by the `n` of `<id>/img/<n>.pgm`.
    pub images: HashMap<String, Arc<Vec<Vec<u8>>>>,
    pub skipped: usize,
    /// Vault-relative note path per served item id (the only source of write targets).
    pub paths: HashMap<String, String>,
    /// The cv socket to write read-state to; `Some` only when the export root is the daemon's
    /// root (set by `fetch_bundle`), so a served document and a mutated file are the same file.
    pub write_socket: Option<std::path::PathBuf>,
}

/// Images are scaled to fit this box (never upscaled).
pub const MAX_IMG_W: u32 = 992;
pub const MAX_IMG_H: u32 = 800;
/// At most this many images are rendered per item; the rest become placeholders.
pub const MAX_IMAGES_PER_ITEM: usize = 24;
/// Source image files larger than this are not decoded.
const MAX_IMG_BYTES: u64 = 25 * 1024 * 1024;
/// Bound on directory entries visited by the `_attachments/` lookup.
const ATTACH_SCAN_LIMIT: usize = 2000;
const ATTACH_SCAN_DEPTH: usize = 4;

/// Floyd-Steinberg dither of 8-bit luma to 16 levels (multiples of 17), in place.
pub fn dither16(px: &mut [u8], w: usize, h: usize) {
    let mut err = vec![0i32; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let want = (i32::from(px[i]) + err[i]).clamp(0, 255);
            let q = ((want + 8) / 17) * 17;
            px[i] = q as u8;
            let e = want - q;
            if x + 1 < w {
                err[i + 1] += e * 7 / 16;
            }
            if y + 1 < h {
                if x > 0 {
                    err[i + w - 1] += e * 3 / 16;
                }
                err[i + w] += e * 5 / 16;
                if x + 1 < w {
                    err[i + w + 1] += e / 16;
                }
            }
        }
    }
}

/// Decodes `bytes`, scales to fit 992x800 (no upscale), composites alpha over white,
/// dithers to 16 grays and returns `(w, h, PGM P5 bytes)`.
pub fn encode_pgm(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use image::ImageReader;
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut img = reader.decode().ok()?;
    if img.width() > MAX_IMG_W || img.height() > MAX_IMG_H {
        img = img.resize(MAX_IMG_W, MAX_IMG_H, image::imageops::FilterType::Triangle);
    }
    let la = img.to_luma_alpha8();
    let (w, h) = (la.width(), la.height());
    if w == 0 || h == 0 {
        return None;
    }
    let mut px: Vec<u8> = la
        .pixels()
        .map(|p| {
            let (l, a) = (u32::from(p.0[0]), u32::from(p.0[1]));
            ((l * a + 255 * (255 - a) + 127) / 255) as u8
        })
        .collect();
    dither16(&mut px, w as usize, h as usize);
    let mut out = format!("P5\n{w} {h}\n255\n").into_bytes();
    out.extend_from_slice(&px);
    Some((w, h, out))
}

fn join_rel(dir: &str, p: &str) -> String {
    if dir.is_empty() {
        p.to_string()
    } else {
        format!("{dir}/{p}")
    }
}

/// Bounded search of `<dir>/_attachments/` for a file named `name`.
fn find_attachment(vault: &Path, dir: &str, name: &str) -> Option<PathBuf> {
    let base = join_rel(dir, "_attachments");
    let mut queue = vec![(base, 0usize)];
    let mut visited = 0usize;
    while let Some((rel, depth)) = queue.pop() {
        let Some(dir_path) = resolve_under(vault, &rel) else {
            continue;
        };
        let Ok(rd) = std::fs::read_dir(dir_path) else {
            continue;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > ATTACH_SCAN_LIMIT {
                return None;
            }
            let fname = e.file_name().to_string_lossy().into_owned();
            let child = format!("{rel}/{fname}");
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && depth < ATTACH_SCAN_DEPTH {
                queue.push((child, depth + 1));
            } else if fname == name {
                if let Some(p) = resolve_under(vault, &child) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Finds the image file: note-relative, then vault-relative, then (wikilink embeds only)
/// under the note directory's `_attachments/` subtree. Always through [`resolve_under`].
fn locate_image(vault: &Path, note_path: &str, r: &markdown::ImgRef) -> Option<PathBuf> {
    let dir = note_path.rsplit_once('/').map_or("", |(d, _)| d);
    let p = r.path.trim_start_matches("./");
    resolve_under(vault, &join_rel(dir, p))
        .or_else(|| resolve_under(vault, p))
        .or_else(|| {
            (r.wiki && !p.contains('/'))
                .then(|| find_attachment(vault, dir, p))
                .flatten()
        })
}

/// Fills `src`/`w`/`h` of the image blocks; returns the PGM bytes in `n` order.
fn process_images(
    blocks: &mut [markdown::Block],
    vault: &Path,
    note_path: &str,
    id: &str,
    deps: &mut Vec<(PathBuf, Option<Stamp>)>,
) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for b in blocks.iter_mut().filter(|b| b.kind == "image") {
        let Some(r) = b.img.as_ref() else { continue };
        if out.len() >= MAX_IMAGES_PER_ITEM {
            continue;
        }
        let ext = r.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("avif" | "svg")) {
            continue;
        }
        let Some(path) = locate_image(vault, note_path, r) else {
            continue;
        };
        deps.push((path.clone(), stamp(&path)));
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_IMG_BYTES) {
            continue;
        }
        let Some((w, h, pgm)) = std::fs::read(&path).ok().and_then(|d| encode_pgm(&d)) else {
            continue;
        };
        b.src = Some(Some(format!("{id}/img/{}.pgm", out.len())));
        b.w = Some(w);
        b.h = Some(h);
        out.push(pgm);
    }
    out
}

fn cell_text(c: &Cell) -> Option<String> {
    let s = match c.t.as_str() {
        "text" | "date" => c.v.as_str()?.to_string(),
        "link" | "url" => c.label.clone().filter(|l| !l.is_empty()).or_else(|| {
            c.path.as_deref().map(|p| {
                Path::new(p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
        })?,
        "list" => {
            c.v.as_array()?
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
        _ => return None,
    };
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Minutes from a number cell (integers only) or a text cell of the form `12` / `12 min`.
/// Anything else is `None` — never rounded or coerced.
fn cell_minutes(c: &Cell) -> Option<u32> {
    match c.t.as_str() {
        "number" => {
            // Fractional minutes (the view rounds to 0.1) are rounded up (user decision 2026-11-12).
            // Sign is checked before `ceil`: (-0.4).ceil() is -0.0, which would pass `>= 0.0`.
            let raw = c.v.as_f64()?;
            let f = raw.ceil();
            (raw.is_finite() && raw >= 0.0 && f <= f64::from(u32::MAX)).then_some(f as u32)
        }
        "text" => {
            let s = c.v.as_str()?.trim();
            let digits = s.strip_suffix("min").map_or(s, str::trim_end);
            digits.parse().ok()
        }
        _ => None,
    }
}

/// One reading source: a view id (`<view file>#<view name>`) and how it is read.
///
/// Spec syntax for `--source`: `<view id>[|day][|created-desc]`.
/// - `day`: the view is per-day (filters on `this`): run it once per day note
///   `daily/day/<YYYY-MM-DD>.md` for the last [`WINDOW_DAYS`] days (newest day first).
/// - `created-desc`: sort the rows by `note.created`, newest first (rows without a parsable
///   date sort last); without it the view's own order is kept.
///
/// "Only open" (the editor toggle) is applied whenever the view has checkbox/status columns,
/// exactly as the editor does ([`row_is_open`]); views without such columns are taken whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub view_id: String,
    pub per_day: bool,
    pub created_desc: bool,
}

pub fn parse_source(spec: &str) -> Result<Source, String> {
    let mut parts = spec.split('|');
    let view_id = parts.next().unwrap_or("").trim();
    if view_id.is_empty() || !view_id.contains('#') {
        return Err(format!(
            "source {spec:?}: expected \"<view file>#<view name>[|day][|created-desc]\""
        ));
    }
    let mut s = Source {
        view_id: view_id.to_string(),
        per_day: false,
        created_desc: false,
    };
    for m in parts {
        match m.trim() {
            "day" => s.per_day = true,
            "created-desc" => s.created_desc = true,
            other => return Err(format!("source {spec:?}: unknown modifier {other:?}")),
        }
    }
    Ok(s)
}

/// The user's three reading lists, in merge order.
pub fn default_sources() -> Vec<Source> {
    [
        "monthly-reading#Unread|created-desc",
        "daily-reading-list#Reading List|day",
        "works#Unread",
    ]
    .iter()
    .filter_map(|s| parse_source(s).ok())
    .collect()
}

/// Days since the Unix epoch -> `YYYY-MM-DD`.
fn day_string(d: i64) -> String {
    let (y, m, dd) = crate::timeutil::civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// The vault-relative day-note paths for the last [`WINDOW_DAYS`] days (plus tomorrow, to
/// cover local-vs-UTC skew), newest first.
pub fn day_note_paths(today: i64) -> Vec<String> {
    (today - WINDOW_DAYS..=today + 1)
        .rev()
        .map(|d| format!("daily/day/{}.md", day_string(d)))
        .collect()
}

/// The editor's `row_is_open`: any checkbox column unchecked or any status column open.
pub fn row_is_open(row: &crate::cv::Row, cols: &[crate::cv::Column]) -> bool {
    cols.iter().enumerate().any(|(i, c)| {
        let cell = row.cells.get(i);
        match c.role.as_ref().map(|r| r.kind.as_str()) {
            Some("checkbox") => !cell.is_some_and(|c| c.t == "bool" && c.v == true),
            Some("status") => match cell {
                None => true,
                Some(c) if c.t == "null" => true,
                Some(c) if c.t == "text" => {
                    c.v.as_str()
                        .is_some_and(|s| s.starts_with(' ') || s.is_empty())
                }
                Some(_) => false,
            },
            _ => false,
        }
    })
}

fn has_open_columns(cols: &[crate::cv::Column]) -> bool {
    cols.iter().any(|c| {
        matches!(
            c.role.as_ref().map(|r| r.kind.as_str()),
            Some("checkbox" | "status")
        )
    })
}

/// Raw and open row counts of a view result (aggregate, for diagnostics).
pub fn row_counts(view: &ViewResult) -> (usize, usize) {
    let open = view
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .filter(|r| row_is_open(r, &view.columns))
        .count();
    (view.row_count(), open)
}

/// Candidates from one view result: open rows only (when the view has open columns), in the
/// view's order, deduplicated by path. Rows without a path or a title are excluded.
pub fn candidates(view: &ViewResult) -> Vec<Candidate> {
    let col = |key: &str| view.columns.iter().position(|c| c.key == key);
    let (name_i, pub_i, min_i, created_i) = (
        col("file.name"),
        col("note.publication"),
        col("formula.minutes"),
        col("note.created"),
    );
    let only_open = has_open_columns(&view.columns);
    let mut out: Vec<Candidate> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in view.groups.iter().flat_map(|g| &g.rows) {
        if only_open && !row_is_open(row, &view.columns) {
            continue;
        }
        let cell = |i: Option<usize>| i.and_then(|i| row.cells.get(i));
        let path = row
            .path
            .clone()
            .or_else(|| cell(name_i).and_then(|c| c.path.clone()));
        let Some(path) = path else { continue };
        let Some(title) = cell(name_i).and_then(cell_text) else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        out.push(Candidate {
            path,
            title,
            publication: cell(pub_i).and_then(cell_text),
            minutes: cell(min_i).and_then(cell_minutes),
            created_day: cell(created_i)
                .and_then(cell_text)
                .and_then(|s| parse_day(&s)),
        });
    }
    out
}

/// Sorts by `created_day` descending (unknown last), stable.
pub fn sort_created_desc(c: &mut [Candidate]) {
    c.sort_by_key(|a| std::cmp::Reverse(a.created_day));
}

/// Concatenates source lists in order, deduplicated by path (first wins), capped at
/// [`MAX_ITEMS`].
pub fn merge(lists: Vec<Vec<Candidate>>) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for c in lists.into_iter().flatten() {
        if seen.insert(c.path.clone()) {
            out.push(c);
        }
    }
    out.truncate(MAX_ITEMS);
    out
}

/// Resolves a vault-relative path under `vault`, refusing absolute paths, `..`/`.` components,
/// and symlinks that leave the vault.
pub fn resolve_under(vault: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\0') {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = std::fs::canonicalize(vault).ok()?;
    let full = std::fs::canonicalize(root.join(p)).ok()?;
    full.starts_with(&root).then_some(full)
}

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

/// Reads each candidate's note under `vault` and renders the bundle at time `now` (epoch secs).
pub fn build(cands: &[Candidate], vault: &Path, now: u64) -> Bundle {
    build_with(cands, vault, now, &mut NoteCache::default())
}

/// File size + modification time: the change test for notes and their image files.
pub type Stamp = (u64, std::time::SystemTime);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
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
    /// Shared with every bundle that serves this note (one copy of the PGM bytes).
    imgs: Arc<Vec<Vec<u8>>>,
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
        })
    }
}

/// [`build`] reusing `cache` for unchanged notes; the cache is pruned to this build's notes.
pub fn build_with(cands: &[Candidate], vault: &Path, now: u64, cache: &mut NoteCache) -> Bundle {
    let fetched = rfc3339_utc(now);
    let mut keep = std::collections::HashSet::new();
    cache.reused = 0;
    cache.rendered = 0;
    let mut items = Vec::new();
    let mut docs = HashMap::new();
    let mut images = HashMap::new();
    let mut skipped = 0;
    let mut metas = Vec::new();
    let mut paths = HashMap::new();
    for c in cands {
        let id = item_id(&c.path);
        let file = resolve_under(vault, &c.path).filter(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_NOTE_BYTES)
        });
        let Some((file, note)) = file.and_then(|p| stamp(&p).map(|s| (p, s))) else {
            skipped += 1;
            continue;
        };
        if docs.contains_key(&id) {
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
            let doc = Doc {
                id: &id,
                title: &c.title,
                publication: c.publication.as_deref(),
                blocks: &blocks,
            };
            let entry = CachedNote {
                note,
                title: c.title.clone(),
                publication: c.publication.clone(),
                deps,
                doc: serde_json::to_string(&doc).unwrap_or_default(),
                imgs: Arc::new(imgs),
                built_at: now,
            };
            cache.entries.insert(c.path.clone(), entry);
            cache.rendered += 1;
        }
        let e = &cache.entries[&c.path];
        keep.insert(c.path.clone());
        if !e.imgs.is_empty() {
            images.insert(id.clone(), e.imgs.clone());
        }
        docs.insert(id.clone(), e.doc.clone());
        paths.insert(id.clone(), c.path.clone());
        metas.push((id, c));
    }
    for (id, c) in &metas {
        let rev = item_rev(
            &docs[id],
            images
                .get(id)
                .map_or(&[][..], |v: &Arc<Vec<Vec<u8>>>| &v[..]),
        );
        items.push(IndexItem {
            id,
            title: &c.title,
            publication: c.publication.as_deref(),
            minutes: c.minutes,
            fetched_at: &fetched,
            rev,
            date: c.created_day.map(day_string),
        });
    }
    cache.entries.retain(|p, _| keep.contains(p));
    let index_json =
        serde_json::to_string(&serde_json::json!({ "items": items })).unwrap_or_default();
    Bundle {
        built_at: now,
        index_json,
        docs,
        images,
        skipped,
        paths,
        write_socket: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::days_from_civil;
    use serde_json::json;
    use std::fs;

    fn view(rows: serde_json::Value) -> ViewResult {
        serde_json::from_value(json!({
            "kind": "table",
            "columns": [
                {"key": "file.name", "label": "Note"},
                {"key": "formula.access", "label": "Access"},
                {"key": "note.publication", "label": "Publication"},
                {"key": "formula.minutes", "label": "Minutes"},
                {"key": "note.created", "label": "Created"}
            ],
            "groups": [{"rows": rows}],
            "notices": []
        }))
        .unwrap()
    }

    fn row(
        path: &str,
        title: &str,
        publ: Option<&str>,
        mins: serde_json::Value,
        created: &str,
    ) -> serde_json::Value {
        json!({
            "path": path,
            "cells": [
                {"t": "link", "path": path, "label": title},
                {"t": "null"},
                publ.map_or(json!({"t": "null"}), |p| json!({"t": "text", "v": p})),
                mins,
                {"t": "date", "v": created}
            ]
        })
    }

    #[test]
    fn candidates_extract_fields_and_dedupe() {
        let v = view(json!([
            row(
                "in/a.md",
                "A",
                Some("Pub"),
                json!({"t":"number","v":5}),
                "2026-11-01T08:00:00"
            ),
            row(
                "in/b.md",
                "B",
                None,
                json!({"t":"text","v":"7 min"}),
                "2026-11-10"
            ),
            row(
                "in/a.md",
                "A again",
                None,
                json!({"t":"null"}),
                "2026-11-11"
            ),
            row("in/c.md", "C", None, json!({"t":"number","v":2.5}), "soon"),
        ]));
        let got = candidates(&v);
        let titles: Vec<_> = got.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["A", "B", "C"]);
        assert_eq!(got[0].minutes, Some(5));
        assert_eq!(got[0].publication.as_deref(), Some("Pub"));
        assert_eq!(got[1].minutes, Some(7));
        assert_eq!(got[2].minutes, Some(3), "fractional minutes round up");
        assert_eq!(got[2].created_day, None);
    }

    #[test]
    fn cell_minutes_rounds_up_and_rejects_invalid() {
        let num = |v: serde_json::Value| -> Cell {
            serde_json::from_value(json!({"t": "number", "v": v})).unwrap()
        };
        assert_eq!(cell_minutes(&num(json!(6.4))), Some(7));
        assert_eq!(cell_minutes(&num(json!(7.0))), Some(7));
        assert_eq!(cell_minutes(&num(json!(7))), Some(7));
        assert_eq!(cell_minutes(&num(json!(0.1))), Some(1));
        assert_eq!(cell_minutes(&num(json!(-0.4))), None);
        assert_eq!(cell_minutes(&num(json!(-3))), None);
        // JSON cannot carry NaN; serde_json maps it to null, which is not a number.
        assert_eq!(cell_minutes(&num(json!(f64::NAN))), None);
        assert_eq!(cell_minutes(&num(json!(1e12))), None);
    }

    #[test]
    fn created_desc_puts_unknown_last() {
        let v = view(json!([
            row("in/x.md", "X", None, json!({"t":"null"}), "soon"),
            row("in/a.md", "A", None, json!({"t":"null"}), "2026-11-01"),
            row("in/b.md", "B", None, json!({"t":"null"}), "2026-11-10"),
        ]));
        let mut got = candidates(&v);
        sort_created_desc(&mut got);
        let titles: Vec<_> = got.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["B", "A", "X"]);
    }

    #[test]
    fn only_open_rows_when_view_has_a_checkbox() {
        let v: ViewResult = serde_json::from_value(json!({
            "columns": [
                {"key": "file.name", "label": "Note"},
                {"key": "note.read", "label": "Read", "role": {"kind": "checkbox", "key": "read"}}
            ],
            "groups": [{"rows": [
                {"path": "d/a.md", "cells": [{"t":"text","v":"A"}, {"t":"bool","v":true}]},
                {"path": "d/b.md", "cells": [{"t":"text","v":"B"}, {"t":"bool","v":false}]},
                {"path": "d/c.md", "cells": [{"t":"text","v":"C"}, {"t":"null"}]}
            ]}]
        }))
        .unwrap();
        assert_eq!(row_counts(&v), (3, 2));
        let titles: Vec<_> = candidates(&v).into_iter().map(|c| c.title).collect();
        assert_eq!(titles, ["B", "C"]);
    }

    #[test]
    fn merge_dedupes_in_source_order() {
        let c = |p: &str, t: &str| Candidate {
            path: p.into(),
            title: t.into(),
            publication: None,
            minutes: None,
            created_day: None,
        };
        let m = merge(vec![
            vec![c("a", "m1"), c("b", "m2")],
            vec![c("b", "d-dup"), c("d", "d1")],
            vec![c("a", "w-dup"), c("w", "w1")],
        ]);
        let t: Vec<_> = m.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(t, ["m1", "m2", "d1", "w1"]);
    }

    #[test]
    fn source_specs() {
        assert_eq!(
            parse_source("monthly-reading#Unread|created-desc").unwrap(),
            Source {
                view_id: "monthly-reading#Unread".into(),
                per_day: false,
                created_desc: true
            }
        );
        assert!(
            parse_source("daily-reading-list#Reading List|day")
                .unwrap()
                .per_day
        );
        assert!(parse_source("nohash").is_err());
        assert!(parse_source("a#b|frob").is_err());
        assert!(parse_source("").is_err());
        let d = default_sources();
        let ids: Vec<_> = d.iter().map(|s| s.view_id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "monthly-reading#Unread",
                "daily-reading-list#Reading List",
                "works#Unread"
            ]
        );
    }

    #[test]
    fn day_paths_newest_first() {
        let p = day_note_paths(days_from_civil(2026, 11, 12));
        assert_eq!(p.len(), 32);
        assert_eq!(p[0], "daily/day/2026-11-13.md");
        assert_eq!(p[1], "daily/day/2026-11-12.md");
        assert_eq!(p[31], "daily/day/2026-10-13.md");
    }

    fn vault_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-bundle-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("in")).unwrap();
        d
    }

    #[test]
    fn resolve_refuses_escapes() {
        let d = vault_dir("resolve");
        let outside = d
            .parent()
            .unwrap()
            .join(format!("dpfeed-outside-{}.md", std::process::id()));
        fs::write(&outside, "secret").unwrap();
        fs::write(d.join("in/ok.md"), "ok").unwrap();
        assert!(resolve_under(&d, "in/ok.md").is_some());
        assert!(resolve_under(&d, "../x.md").is_none());
        assert!(resolve_under(&d, "in/../../x.md").is_none());
        assert!(resolve_under(&d, outside.to_str().unwrap()).is_none());
        assert!(resolve_under(&d, "/etc/passwd").is_none());
        assert!(resolve_under(&d, "").is_none());
        assert!(resolve_under(&d, "in/missing.md").is_none());
        std::os::unix::fs::symlink(&outside, d.join("in/link.md")).unwrap();
        assert!(resolve_under(&d, "in/link.md").is_none(), "symlink escape");
        let _ = fs::remove_file(outside);
    }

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
            },
            Candidate {
                path: "in/gone.md".into(),
                title: "G".into(),
                publication: None,
                minutes: None,
                created_day: None,
            },
            Candidate {
                path: "../escape.md".into(),
                title: "E".into(),
                publication: None,
                minutes: None,
                created_day: None,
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
        let doc: serde_json::Value = serde_json::from_str(&b.docs[id]).unwrap();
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
            serde_json::from_str(&b.docs[&item_id("in/a.md")]).unwrap();
        assert_eq!(doc.blocks[0].bold, vec![(2, 3)]);
    }

    fn cand(path: &str) -> Candidate {
        Candidate {
            path: path.into(),
            title: "T".into(),
            publication: None,
            minutes: None,
            created_day: None,
        }
    }

    fn pgm_dims(b: &[u8]) -> (u32, u32) {
        assert!(b.starts_with(b"P5\n"));
        let head: Vec<&[u8]> = b.splitn(4, |&c| c == b'\n').collect();
        let dims = std::str::from_utf8(head[1]).unwrap();
        let (w, h) = dims.split_once(' ').unwrap();
        assert_eq!(head[2], b"255");
        let (w, h): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
        assert_eq!(head[3].len() as u32, w * h);
        assert!(head[3].iter().all(|v| v % 17 == 0), "16 gray levels");
        (w, h)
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
        assert_eq!(b1.docs, b2.docs);
        assert_eq!(b1.images, b2.images);
        // a changed note (size differs) and a changed image each force a re-render
        fs::write(d.join("in/b.md"), "two, edited\n").unwrap();
        let b3 = build_with(&cands, &d, t + 20, &mut c);
        assert_eq!((c.reused, c.rendered), (1, 1));
        assert!(b3.docs[&item_id("in/b.md")].contains("two, edited"));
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
        assert_eq!(b1.paths[&item_id("in/a.md")], "in/a.md");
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

    #[test]
    fn images_build_to_pgm_png_and_jpeg() {
        let d = vault_dir("imgs");
        fs::create_dir_all(d.join("in/_attachments/sub")).unwrap();
        image::RgbImage::from_fn(2000, 1000, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        })
        .save(d.join("in/big.png"))
        .unwrap();
        image::RgbImage::from_fn(100, 50, |x, _| image::Rgb([x as u8 * 2, 10, 200]))
            .save(d.join("in/_attachments/sub/small.jpg"))
            .unwrap();
        fs::write(d.join("in/bad.png"), b"not a png").unwrap();
        fs::write(d.join("in/pic.svg"), b"<svg/>").unwrap();
        fs::write(
            d.join("in/n.md"),
            "![big](big.png)\n\ntext ![[small.jpg]] ![nope](missing.png) ![b](bad.png) ![s](pic.svg) ![r](http://x.test/a.png)\n",
        )
        .unwrap();
        let b = build(&[cand("in/n.md")], &d, 5);
        let id = item_id("in/n.md");
        let doc: serde_json::Value = serde_json::from_str(&b.docs[&id]).unwrap();
        let blocks = doc["blocks"].as_array().unwrap();
        let imgs: Vec<_> = blocks.iter().filter(|b| b["kind"] == "image").collect();
        assert_eq!(imgs.len(), 6);
        assert_eq!(imgs[0]["src"], format!("{id}/img/0.pgm"));
        assert_eq!(imgs[1]["src"], format!("{id}/img/1.pgm"));
        for (i, a) in [(2, "nope"), (3, "b"), (4, "s"), (5, "r")] {
            assert_eq!(imgs[i]["src"], serde_json::Value::Null, "{a}");
            assert_eq!(imgs[i]["alt"], a);
            assert!(imgs[i].get("w").is_none() && imgs[i].get("h").is_none());
        }
        let pgms = &b.images[&id];
        assert_eq!(pgms.len(), 2);
        let (w, h) = pgm_dims(&pgms[0]);
        assert!(w <= MAX_IMG_W && h <= MAX_IMG_H);
        assert_eq!((w, h), (992, 496), "aspect kept");
        assert_eq!(
            (imgs[0]["w"].as_u64(), imgs[0]["h"].as_u64()),
            (Some(992), Some(496))
        );
        assert_eq!(pgm_dims(&pgms[1]), (100, 50), "never upscaled");
    }

    #[test]
    fn escaping_image_path_is_refused() {
        let d = vault_dir("imgesc");
        let outside = d
            .parent()
            .unwrap()
            .join(format!("dpfeed-out-{}.png", std::process::id()));
        image::RgbImage::new(4, 4).save(&outside).unwrap();
        fs::write(
            d.join("in/e.md"),
            format!(
                "![a](../../etc/passwd.png)\n\n![b]({})\n\n![[../{}]]\n",
                outside.display(),
                outside.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, d.join("in/link.png")).unwrap();
        fs::write(d.join("in/l.md"), "![c](link.png)\n").unwrap();
        let b = build(&[cand("in/e.md"), cand("in/l.md")], &d, 5);
        assert!(b.images.is_empty());
        for p in ["in/e.md", "in/l.md"] {
            let doc: serde_json::Value = serde_json::from_str(&b.docs[&item_id(p)]).unwrap();
            for blk in doc["blocks"].as_array().unwrap() {
                assert_eq!(blk["src"], serde_json::Value::Null);
            }
        }
        let _ = fs::remove_file(outside);
    }

    #[test]
    fn image_cap_per_item() {
        let d = vault_dir("imgcap");
        image::RgbImage::new(2, 2).save(d.join("in/t.png")).unwrap();
        let md = "![t](t.png)\n\n".repeat(MAX_IMAGES_PER_ITEM + 2);
        fs::write(d.join("in/c.md"), md).unwrap();
        let b = build(&[cand("in/c.md")], &d, 5);
        let id = item_id("in/c.md");
        assert_eq!(b.images[&id].len(), MAX_IMAGES_PER_ITEM);
        let doc: serde_json::Value = serde_json::from_str(&b.docs[&id]).unwrap();
        let nulls = doc["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["src"].is_null())
            .count();
        assert_eq!(nulls, 2);
    }

    #[test]
    fn dither_uses_sixteen_levels() {
        let mut px: Vec<u8> = (0..=255).collect();
        dither16(&mut px, 16, 16);
        assert!(px.iter().all(|v| v % 17 == 0));
        assert_eq!((px[0], px[255]), (0, 255));
    }
}
