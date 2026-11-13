//! Selection of unread Reading List rows from a `ViewResult`, vault path safety, and the
//! pre-rendered JSON bundle served over HTTP.

use crate::cv::{Cell, ViewResult};
use crate::markdown;
use crate::timeutil::{parse_day, rfc3339_utc};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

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
    pub skipped: usize,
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

/// The vault-relative day-note paths for the last [`WINDOW_DAYS`] days (plus tomorrow, to
/// cover local-vs-UTC skew), newest first.
pub fn day_note_paths(today: i64) -> Vec<String> {
    (today - WINDOW_DAYS..=today + 1)
        .rev()
        .map(|d| {
            let (y, m, dd) = crate::timeutil::civil_from_days(d);
            format!("daily/day/{y:04}-{m:02}-{dd:02}.md")
        })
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

/// Reads each candidate's note under `vault` and renders the bundle at time `now` (epoch secs).
pub fn build(cands: &[Candidate], vault: &Path, now: u64) -> Bundle {
    let fetched = rfc3339_utc(now);
    let mut items = Vec::new();
    let mut docs = HashMap::new();
    let mut skipped = 0;
    let mut metas = Vec::new();
    for c in cands {
        let id = item_id(&c.path);
        let text = resolve_under(vault, &c.path)
            .filter(|p| {
                std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_NOTE_BYTES)
            })
            .and_then(|p| std::fs::read_to_string(p).ok());
        let Some(text) = text else {
            skipped += 1;
            continue;
        };
        if docs.contains_key(&id) {
            continue;
        }
        let blocks = markdown::to_blocks(&text);
        let doc = Doc {
            id: &id,
            title: &c.title,
            publication: c.publication.as_deref(),
            blocks: &blocks,
        };
        docs.insert(id.clone(), serde_json::to_string(&doc).unwrap_or_default());
        metas.push((id, c));
    }
    for (id, c) in &metas {
        items.push(IndexItem {
            id,
            title: &c.title,
            publication: c.publication.as_deref(),
            minutes: c.minutes,
            fetched_at: &fetched,
        });
    }
    let index_json =
        serde_json::to_string(&serde_json::json!({ "items": items })).unwrap_or_default();
    Bundle {
        built_at: now,
        index_json,
        docs,
        skipped,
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
                {"kind": "paragraph", "text": "Para with alias and .", "level": null},
                {"kind": "listItem", "text": "item", "level": null},
                {"kind": "quote", "text": "q", "level": null}
            ])
        );
    }
}
