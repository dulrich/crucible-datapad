//! Source and view selection: `--source` specs, day-note windows, open-row filtering,
//! candidate extraction, merge order.

use super::{Candidate, MAX_ITEMS};
use crate::cv::{Cell, ViewResult};
use crate::timeutil::parse_day;
use feeds::models::Queue;
use std::path::Path;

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
/// Spec syntax for `--source`: `<view id>[|day][|created-desc][|queue=<today|works|backlog>]`.
/// - `day`: the view is per-day (filters on `this`): run it once per day note
///   `daily/day/<YYYY-MM-DD>.md` for today's (host-local) date only.
/// - `created-desc`: sort the rows by `note.created`, newest first (rows without a parsable
///   date sort last); without it the view's own order is kept.
/// - `queue=<name>`: tag the source's entries with a reading queue (`today`, `works`,
///   `backlog`); untagged without it.
///
/// "Only open" (the editor toggle) is applied whenever the view has checkbox/status columns,
/// exactly as the editor does ([`row_is_open`]); views without such columns are taken whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub view_id: String,
    pub per_day: bool,
    pub created_desc: bool,
    pub queue: Option<Queue>,
}

pub fn parse_source(spec: &str) -> Result<Source, String> {
    let mut parts = spec.split('|');
    let view_id = parts.next().unwrap_or("").trim();
    if view_id.is_empty() || !view_id.contains('#') {
        return Err(format!(
            "source {spec:?}: expected \"<view file>#<view name>[|day][|created-desc][|queue=today|works|backlog]\""
        ));
    }
    let mut s = Source {
        view_id: view_id.to_string(),
        per_day: false,
        created_desc: false,
        queue: None,
    };
    for m in parts {
        match m.trim() {
            q if q.starts_with("queue=") => {
                let name = &q["queue=".len()..];
                let Some(queue) = Queue::parse(name) else {
                    return Err(format!(
                        "source {spec:?}: unknown queue {name:?} (expected today, works or backlog)"
                    ));
                };
                s.queue = Some(queue);
            }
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
        "monthly-reading#Unread|created-desc|queue=backlog",
        "daily-reading-list#Reading List|day|queue=today",
        "works#Unread|queue=works",
    ]
    .iter()
    .filter_map(|s| parse_source(s).ok())
    .collect()
}

/// Days since the Unix epoch -> `YYYY-MM-DD`.
pub(super) fn day_string(d: i64) -> String {
    let (y, m, dd) = crate::timeutil::civil_from_days(d);
    format!("{y:04}-{m:02}-{dd:02}")
}

/// The vault-relative path of today's day note; `today` is the host-local day number.
pub fn day_note_path(today: i64) -> String {
    format!("daily/day/{}.md", day_string(today))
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
            queues: vec![],
        });
    }
    out
}

/// Sorts by `created_day` descending (unknown last), stable.
pub fn sort_created_desc(c: &mut [Candidate]) {
    c.sort_by_key(|a| std::cmp::Reverse(a.created_day));
}

/// Concatenates source lists in order, deduplicated by path (first wins, so the order is the
/// source order), then capped by [`cap`]. The kept entry's `queues` is the union of every queue
/// any source listed the path under, ordered today, works, backlog (its first member, the highest
/// priority, is the wire `queue`); empty when no source tagged it.
pub fn merge(lists: Vec<Vec<Candidate>>) -> Vec<Candidate> {
    cap(dedupe(lists))
}

/// [`merge`] without the cap: one source's rows must be complete before `created-desc` sorts
/// them, or the cap drops the newest rows of a view that lists oldest first.
pub fn dedupe(lists: Vec<Vec<Candidate>>) -> Vec<Candidate> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<Candidate> = Vec::new();
    for c in lists.into_iter().flatten() {
        match seen.get(&c.path) {
            None => {
                seen.insert(c.path.clone(), out.len());
                out.push(c);
            }
            Some(&i) => {
                for q in c.queues {
                    if !out[i].queues.contains(&q) {
                        out[i].queues.push(q);
                    }
                }
            }
        }
    }
    for c in &mut out {
        c.queues.sort();
    }
    out
}

/// Caps a merged list at [`MAX_ITEMS`], keeping its order. Every Today or Works member is kept;
/// the remaining slots go to the other entries in order, so a large backlog that merges first
/// never crowds out the short queues.
pub fn cap(list: Vec<Candidate>) -> Vec<Candidate> {
    let short = |c: &Candidate| {
        c.queues
            .iter()
            .any(|q| matches!(q, Queue::Today | Queue::Works))
    };
    let mut rest = MAX_ITEMS.saturating_sub(list.iter().filter(|c| short(c)).count());
    let mut out = Vec::with_capacity(list.len().min(MAX_ITEMS));
    for c in list {
        if short(&c) {
            out.push(c);
        } else if rest > 0 {
            rest -= 1;
            out.push(c);
        }
    }
    out.truncate(MAX_ITEMS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeutil::days_from_civil;
    use serde_json::json;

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
            queues: vec![],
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
    fn merge_tags_highest_priority_queue_keeping_order() {
        let c = |p: &str, q: Option<&str>| Candidate {
            path: p.into(),
            title: p.into(),
            publication: None,
            minutes: None,
            created_day: None,
            queues: q.and_then(Queue::parse).into_iter().collect(),
        };
        let m = merge(vec![
            vec![
                c("a", Some("backlog")),
                c("b", Some("backlog")),
                c("c", None),
                c("d", Some("works")),
            ],
            vec![c("a", Some("today")), c("e", Some("today"))],
            vec![c("b", Some("works")), c("c", Some("backlog")), c("d", None)],
        ]);
        let got: Vec<_> = m
            .iter()
            .map(|c| (c.path.as_str(), c.queues.first().map(|q| q.name())))
            .collect();
        assert_eq!(
            got,
            [
                ("a", Some("today")),
                ("b", Some("works")),
                ("c", Some("backlog")),
                ("d", Some("works")),
                ("e", Some("today"))
            ]
        );
    }

    #[test]
    fn source_specs() {
        assert_eq!(
            parse_source("monthly-reading#Unread|created-desc").unwrap(),
            Source {
                view_id: "monthly-reading#Unread".into(),
                per_day: false,
                created_desc: true,
                queue: None
            }
        );
        assert!(
            parse_source("daily-reading-list#Reading List|day")
                .unwrap()
                .per_day
        );
        assert!(parse_source("nohash").is_err());
        assert!(parse_source("a#b|frob").is_err());
        for q in Queue::ALL {
            let s = parse_source(&format!("a#b|day|queue={}", q.name())).unwrap();
            assert_eq!(s.queue, Some(q));
        }
        assert!(parse_source("a#b|queue=later").is_err());
        assert!(parse_source("a#b|queue=").is_err());
        assert!(parse_source("a#b|queue=Today").is_err());
        assert!(parse_source("").is_err());
        let d = default_sources();
        let qs: Vec<_> = d.iter().map(|s| s.queue.map(Queue::name)).collect();
        assert_eq!(qs, [Some("backlog"), Some("today"), Some("works")]);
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
    fn day_path_is_today_only() {
        let p = day_note_path(days_from_civil(2026, 11, 12));
        assert_eq!(p, "daily/day/2026-11-12.md");
    }

    fn qc(p: &str, q: Option<Queue>, day: Option<i64>) -> Candidate {
        Candidate {
            path: p.into(),
            title: p.into(),
            publication: None,
            minutes: None,
            created_day: day,
            queues: q.into_iter().collect(),
        }
    }

    /// Live 2026-11-18: a backlog view of MAX_ITEMS + 1 rows listed oldest first lost its
    /// newest row (cut before `created-desc` sorted it to the top).
    #[test]
    fn dedupe_does_not_cap_one_source() {
        let rows: Vec<_> = (0..=MAX_ITEMS as i64)
            .map(|d| qc(&format!("b{d}"), None, Some(d)))
            .collect();
        let mut got = dedupe(vec![rows]);
        assert_eq!(got.len(), MAX_ITEMS + 1);
        sort_created_desc(&mut got);
        assert_eq!(got[0].path, format!("b{MAX_ITEMS}"));
    }

    /// Live 2026-11-18: a full backlog merged first crowded a Today + Works clip out of the cap.
    #[test]
    fn cap_keeps_short_queues_over_a_full_backlog() {
        let backlog: Vec<_> = (0..MAX_ITEMS + 5)
            .map(|i| qc(&format!("b{i}"), Some(Queue::Backlog), None))
            .collect();
        let today = vec![
            qc("b0", Some(Queue::Today), None),
            qc("t", Some(Queue::Today), None),
        ];
        let works = vec![
            qc("t", Some(Queue::Works), None),
            qc("w", Some(Queue::Works), None),
        ];
        let m = merge(vec![backlog, today, works]);
        assert_eq!(m.len(), MAX_ITEMS);
        let has = |p: &str| m.iter().any(|c| c.path == p);
        assert!(has("b0") && has("t") && has("w"));
        // The backlog-only tail is what gives way, and order is kept.
        assert_eq!(m[MAX_ITEMS - 3].path, format!("b{}", MAX_ITEMS - 3));
        assert_eq!([&m[MAX_ITEMS - 2].path, &m[MAX_ITEMS - 1].path], ["t", "w"]);
        let t = m.iter().find(|c| c.path == "t").unwrap();
        assert_eq!(t.queues, [Queue::Today, Queue::Works]);
    }

    #[test]
    fn merge_unions_membership_in_priority_order() {
        let c = |p: &str, q: Option<&str>| Candidate {
            path: p.into(),
            title: p.into(),
            publication: None,
            minutes: None,
            created_day: None,
            queues: q.and_then(Queue::parse).into_iter().collect(),
        };
        let m = merge(vec![
            vec![
                c("a", Some("backlog")),
                c("b", Some("backlog")),
                c("c", None),
            ],
            vec![
                c("a", Some("today")),
                c("a", Some("today")),
                c("d", Some("today")),
            ],
            vec![c("a", Some("works")), c("c", None), c("b", Some("works"))],
        ]);
        let got: Vec<_> = m
            .iter()
            .map(|c| {
                let names: Vec<_> = c.queues.iter().map(|q| q.name()).collect();
                (c.path.as_str(), c.queues.first().map(|q| q.name()), names)
            })
            .collect();
        let v = |q: &[&'static str]| q.to_vec();
        assert_eq!(
            got,
            [
                ("a", Some("today"), v(&["today", "works", "backlog"])),
                ("b", Some("works"), v(&["works", "backlog"])),
                ("c", None, v(&[])),
                ("d", Some("today"), v(&["today"])),
            ]
        );
    }
}
