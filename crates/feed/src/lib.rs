//! datapad-feed: workstation exporter serving the crucible-vault Reading List as LAN JSON.

pub mod auth;
pub mod bundle;
pub mod cli;
pub mod cv;
pub mod http;
pub mod markdown;
pub mod timeutil;

use bundle::{Candidate, Source};
use std::path::{Path, PathBuf};

/// Current time as epoch seconds.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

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

/// Runs one source against the daemon. `today` is a day number.
pub fn run_source(
    client: &mut cv::Client,
    source: &Source,
    today: i64,
) -> Result<(Vec<Candidate>, SourceStat), String> {
    let mut stat = SourceStat::default();
    let mut lists = Vec::new();
    let results: Vec<cv::ViewResult> = if source.per_day {
        let mut v = Vec::new();
        for p in bundle::day_note_paths(today) {
            let r = client.view_run(&source.view_id, Some(&p))?;
            stat.days_queried += 1;
            if r.row_count() > 0 {
                stat.days_with_rows += 1;
            }
            v.push(r);
        }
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
    stat.candidates = cands.len();
    Ok((cands, stat))
}

/// Queries the cv daemon for every source and renders the merged bundle at `now`. A source that
/// fails is logged (view id only) and skipped; all sources failing is an error. `vault`
/// overrides the vault root the daemon reports in `hello`. Unchanged notes are reused from `cache`.
pub fn fetch_bundle(
    socket: &Path,
    vault: Option<&Path>,
    sources: &[Source],
    now: u64,
    cache: &mut bundle::NoteCache,
) -> Result<bundle::Bundle, String> {
    let mut client = cv::Client::connect(socket)?;
    let vault = vault
        .map(Path::to_path_buf)
        .or_else(|| client.vault_root.as_deref().map(PathBuf::from))
        .ok_or("no vault root: pass --vault (the daemon reported none)")?;
    let today = i64::try_from(now / 86_400).unwrap_or(0);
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
    Ok(bundle::build_with(
        &bundle::merge(lists),
        &vault,
        now,
        cache,
    ))
}

/// Diagnostic: view ids, per-source row counts and the schema (column keys, roles) of each
/// source view. Aggregate numbers and view/column identifiers only; never titles or paths.
pub fn probe_views(socket: &Path, sources: &[Source], now: u64) -> Result<String, String> {
    use std::fmt::Write as _;
    let mut client = cv::Client::connect(socket)?;
    let ids = client.views_list()?;
    let today = i64::try_from(now / 86_400).unwrap_or(0);
    let mut out = format!("views total: {}\n", ids.len());
    let mut lists = Vec::new();
    for s in sources {
        let listed = ids.contains(&s.view_id);
        let _ = writeln!(
            out,
            "{} (per-day={}, listed={listed})",
            s.view_id, s.per_day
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
    let _ = writeln!(
        out,
        "merged (deduplicated by path): {} (per-source before dedupe {per_source:?}); resolvable under vault: {resolvable}; with publication: {}; with minutes: {}",
        merged.len(),
        merged.iter().filter(|c| c.publication.is_some()).count(),
        merged.iter().filter(|c| c.minutes.is_some()).count(),
    );
    Ok(out)
}
