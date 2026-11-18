//! datapad-feed: workstation exporter serving the crucible-vault Reading List as LAN JSON.

pub mod annotate;
pub mod auth;
pub mod away;
pub mod books;
pub mod bundle;
pub mod cli;
pub mod cv;
pub mod http;
pub mod manifest;
pub mod markdown;
pub mod timeutil;

use bundle::{Candidate, Source};
use std::path::{Path, PathBuf};

/// Aggregate counts for one source run (never titles or paths).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SourceStat {
    /// Rows the view returned (summed over days for per-day sources).
    pub raw: usize,
    /// Rows still open after the "only open" filter.
    pub open: usize,
    /// Candidates extracted (deduplicated within the source).
    pub candidates: usize,
    /// Per-day sources: day notes queried and how many returned rows.
    pub days_queried: usize,
    pub days_with_rows: usize,
}

/// Runs one source against the daemon. `today` is the host-local day number.
pub fn run_source(
    client: &mut cv::Client,
    source: &Source,
    today: i64,
) -> Result<(Vec<Candidate>, SourceStat), String> {
    let mut stat = SourceStat::default();
    let mut lists = Vec::new();
    let results: Vec<cv::ViewResult> = if source.per_day {
        let mut v = Vec::new();
        // Today's note only. Rollover: the exporter rebuilds by generation/age, not at local
        // midnight, so the list can lag the date change until the next rebuild.
        let p = bundle::day_note_path(today);
        let r = client.view_run(&source.view_id, Some(&p))?;
        stat.days_queried += 1;
        if r.row_count() > 0 {
            stat.days_with_rows += 1;
        }
        v.push(r);
        v
    } else {
        vec![client.view_run(&source.view_id, None)?]
    };
    for r in &results {
        let (raw, open) = bundle::row_counts(r);
        stat.raw += raw;
        stat.open += open;
        lists.push(bundle::candidates(r));
    }
    let mut cands = bundle::merge(lists);
    if source.created_desc {
        bundle::sort_created_desc(&mut cands);
    }
    for c in &mut cands {
        c.queue.clone_from(&source.queue);
        c.queues = source.queue.iter().cloned().collect();
    }
    stat.candidates = cands.len();
    Ok((cands, stat))
}

/// Queries the cv daemon for every source and renders the merged bundle at `now`. A source that
/// fails is logged (view id only) and skipped; all sources failing is an error. `vault`
/// overrides the vault root the daemon reports in `hello`. Unchanged notes are reused from `cache`.
/// "Today" for per-day sources is the host's local date.
pub fn fetch_bundle(
    socket: &Path,
    vault: Option<&Path>,
    sources: &[Source],
    now: u64,
    cache: &mut bundle::NoteCache,
) -> Result<bundle::Bundle, String> {
    fetch_bundle_at(
        socket,
        vault,
        sources,
        now,
        timeutil::local_utc_offset(now),
        cache,
    )
}

/// [`fetch_bundle`] with the local UTC offset (seconds) injected, so "today" is deterministic.
pub fn fetch_bundle_at(
    socket: &Path,
    vault: Option<&Path>,
    sources: &[Source],
    now: u64,
    utc_offset: i64,
    cache: &mut bundle::NoteCache,
) -> Result<bundle::Bundle, String> {
    let mut client = cv::Client::connect(socket)?;
    let vault = vault
        .map(Path::to_path_buf)
        .or_else(|| client.vault_root.as_deref().map(PathBuf::from))
        .ok_or("no vault root: pass --vault (the daemon reported none)")?;
    let today = timeutil::local_day(now, utc_offset);
    let mut lists = Vec::new();
    let mut failed = 0;
    for s in sources {
        match run_source(&mut client, s, today) {
            Ok((c, _)) => lists.push(c),
            Err(e) => {
                failed += 1;
                eprintln!("datapad-feed: source {:?} failed: {e}", s.view_id);
            }
        }
    }
    if !sources.is_empty() && failed == sources.len() {
        return Err("every reading source failed".into());
    }
    let mut b = bundle::build_with(&bundle::merge(lists), &vault, now, cache);
    let enabled = writes_enabled(&vault, client.vault_root.as_deref());
    note_write_state(enabled);
    if enabled {
        b.write_socket = Some(socket.to_path_buf());
    }
    Ok(b)
}

/// Mark-read writes are allowed only when the exporter's effective vault root and the root the
/// daemon reported in `hello` canonicalize to the same directory (a served document and the
/// file the daemon mutates must be one file). Unresolvable paths disable writes.
pub fn writes_enabled(effective: &Path, daemon_root: Option<&str>) -> bool {
    let Some(d) = daemon_root else { return false };
    match (std::fs::canonicalize(effective), std::fs::canonicalize(d)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Logs the write-enabled state at start and whenever it changes (not on every rebuild).
fn note_write_state(enabled: bool) {
    use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
    static STATE: AtomicU8 = AtomicU8::new(0);
    let new = if enabled { 1 } else { 2 };
    if STATE.swap(new, SeqCst) != new {
        eprintln!(
            "datapad-feed: mark-read writes {}",
            if enabled {
                "enabled"
            } else {
                "disabled (export root differs from the daemon vault root)"
            }
        );
    }
}

/// Diagnostic: view ids, per-source row counts and the schema (column keys, roles) of each
/// source view. Aggregate numbers and view/column identifiers only; never titles or paths.
pub fn probe_views(socket: &Path, sources: &[Source], now: u64) -> Result<String, String> {
    use std::fmt::Write as _;
    let mut client = cv::Client::connect(socket)?;
    let ids = client.views_list()?;
    let today = timeutil::local_day(now, timeutil::local_utc_offset(now));
    let mut out = format!("views total: {}\n", ids.len());
    let mut lists = Vec::new();
    for s in sources {
        let listed = ids.contains(&s.view_id);
        let _ = writeln!(
            out,
            "{} (per-day={}, queue={}, listed={listed})",
            s.view_id,
            s.per_day,
            s.queue.as_deref().unwrap_or("none")
        );
        match run_source(&mut client, s, today) {
            Ok((c, st)) => {
                let _ = writeln!(
                    out,
                    "  raw rows={} open rows={} candidates={} days queried={} days with rows={}",
                    st.raw, st.open, st.candidates, st.days_queried, st.days_with_rows
                );
                lists.push(c);
            }
            Err(e) => {
                let _ = writeln!(out, "  error: {e}");
            }
        }
        // schema of the view (columns/roles), from one un-parameterised run
        if let Ok(r) = client.view_run(&s.view_id, None) {
            let cols: Vec<String> = r
                .columns
                .iter()
                .map(|c| match &c.role {
                    Some(role) => format!("{}[{}]", c.key, role.kind),
                    None => c.key.clone(),
                })
                .collect();
            let _ = writeln!(out, "  columns: {}", cols.join(", "));
        }
    }
    let per_source: Vec<usize> = lists.iter().map(Vec::len).collect();
    let merged = bundle::merge(lists);
    let vault = client.vault_root.clone().map(PathBuf::from);
    let resolvable = vault.as_deref().map_or(0, |v| {
        merged
            .iter()
            .filter(|c| bundle::resolve_under(v, &c.path).is_some())
            .count()
    });
    let mut counts = [0usize; 4];
    for c in &merged {
        counts[bundle::QUEUES
            .iter()
            .position(|n| Some(*n) == c.queue.as_deref())
            .unwrap_or(bundle::QUEUES.len())] += 1;
    }
    let _ = writeln!(
        out,
        "queues: today={} works={} backlog={} untagged={}",
        counts[0], counts[1], counts[2], counts[3]
    );
    let member = |n: &str| {
        merged
            .iter()
            .filter(|c| c.queues.iter().any(|q| q == n))
            .count()
    };
    let _ = writeln!(
        out,
        "queue membership (an item in two queues counts in both): today={} works={} backlog={}",
        member("today"),
        member("works"),
        member("backlog")
    );
    let _ = writeln!(
        out,
        "merged (deduplicated by path): {} (per-source before dedupe {per_source:?}); resolvable under vault: {resolvable}; with publication: {}; with minutes: {}",
        merged.len(),
        merged.iter().filter(|c| c.publication.is_some()).count(),
        merged.iter().filter(|c| c.minutes.is_some()).count(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::writes_enabled;

    #[test]
    fn write_root_guard() {
        let d = std::env::temp_dir().join(format!("dpfeed-root-{}", std::process::id()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let (a, via) = (d.clone(), d.join("sub/..")); // same directory, spelled differently
        assert!(writes_enabled(&a, via.to_str()));
        assert!(!writes_enabled(&a, d.join("sub").to_str()));
        assert!(!writes_enabled(&a, None));
        assert!(!writes_enabled(&a, Some("/nonexistent/vault")));
    }
}
