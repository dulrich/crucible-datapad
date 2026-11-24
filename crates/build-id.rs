// build-id.rs — computes the build id and embeds it at compile time (shared by every crate via `build = "../build-id.rs"`).
//
// A non-empty GIT_SHA env value wins verbatim (container builds without .git); otherwise the
// tool-scoped id is computed from CARGO_MANIFEST_DIR (tool root = nearest ancestor holding the
// project contract file, else the repo root): the last commit under the tool root ignoring
// control-plane paths (BUILD_ID_EXCLUDES, relative to the tool root), plus `-dirty` when a
// tracked non-excluded file is modified. The id is `unknown` when git fails or the crate's
// Cargo.toml is not tracked by the repository git found (an unpacked tarball inside another repo).
//
// The script re-runs whenever the id could change: for every tracked non-excluded file under the
// tool root (not only Rust sources) and for the git state the id derives from (HEAD, the branch ref
// HEAD points at, packed-refs, index). Tracked paths that are not UTF-8 or contain a newline are
// skipped with a cargo warning; git paths and tracked files that do not exist (no packed-refs, a file deleted
// from the tree) are not watched, since cargo treats a missing path as always changed.
//
// main.rs usage:
//   let args: Vec<String> = std::env::args().skip(1).collect();
//   if args.iter().any(|a| a == "--help" || a == "-h") { print_usage(); return; }
//   if args.iter().any(|a| a == "--build") { println!("{}", env!("FLEET_BUILD_ID")); return; }
//   if args.iter().any(|a| a == "--version") {
//       println!("{}", format!("{name} {} ({})", env!("CARGO_PKG_VERSION"), env!("FLEET_BUILD_ID"))); return;
//   }
// (non-semver entrypoints print env!("FLEET_BUILD_ID") for --version too)

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Pathspecs every build-id git call uses, relative to the tool root (same literal text in every language).
const BUILD_ID_EXCLUDES: [&str; 5] = [
    ".",
    ":(exclude)plans",
    ":(exclude)references",
    ":(exclude,glob)**/FEEDBACK.md",
    ":(exclude,glob)**/INITIATIVE.md",
];

fn git_bytes(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(out.stdout)
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    String::from_utf8(git_bytes(cwd, args)?).ok()
}

/// Tool root: nearest ancestor of `dir` (within the repo top) holding AGENTS.md, else the repo top.
fn tool_root(dir: &Path, top: &Path) -> PathBuf {
    let mut d: &Path = dir;
    while d.starts_with(top) {
        if std::fs::symlink_metadata(d.join("AGENTS.md")).is_ok() {
            return d.to_path_buf();
        }
        match d.parent() {
            Some(p) if d != top => d = p,
            _ => break,
        }
    }
    top.to_path_buf()
}

fn repo_top(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .filter(|t| !t.trim().is_empty())
        .map(|t| PathBuf::from(t.trim()))
}

fn build_id(dir: &Path) -> String {
    let dir = match std::fs::canonicalize(dir) {
        Ok(d) => d,
        Err(_) => return "unknown".into(),
    };
    let Some(top) = repo_top(&dir) else {
        return "unknown".into();
    };
    if git(&dir, &["ls-files", "--error-unmatch", "--", "Cargo.toml"]).is_none() {
        return "unknown".into();
    }
    let tool = tool_root(&dir, &top);
    let sha = git(
        &tool,
        &[
            &["log", "-1", "--format=%H", "--"][..],
            &BUILD_ID_EXCLUDES[..],
        ]
        .concat(),
    )
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
    if sha.is_empty() {
        return "unknown".into();
    }
    let dirty = git(
        &tool,
        &[
            &["status", "--porcelain", "--untracked-files=no", "--"][..],
            &BUILD_ID_EXCLUDES[..],
        ]
        .concat(),
    )
    .is_some_and(|s| !s.trim().is_empty());
    if dirty {
        format!("{sha}-dirty")
    } else {
        sha
    }
}

/// Emit rerun-if-changed for the git state the id is derived from.
fn watch_git_state(manifest: &Path) {
    let mut names: Vec<String> = vec!["HEAD".into(), "packed-refs".into(), "index".into()];
    if let Some(r) = git(manifest, &["symbolic-ref", "-q", "HEAD"]) {
        let r = r.trim();
        if !r.is_empty() {
            names.push(r.to_string());
        }
    }
    for p in names {
        if let Some(gp) = git(
            manifest,
            &["rev-parse", "--path-format=absolute", "--git-path", &p],
        ) {
            // a missing path (no packed-refs yet) would make cargo re-run on every build
            if std::fs::symlink_metadata(gp.trim()).is_ok() {
                println!("cargo:rerun-if-changed={}", gp.trim());
            }
        }
    }
}

/// Emit rerun-if-changed for every tracked, non-excluded file under the tool root.
fn watch_tracked_files(manifest: &Path) {
    let Ok(dir) = std::fs::canonicalize(manifest) else {
        return;
    };
    let Some(top) = repo_top(&dir) else {
        return;
    };
    let tool = tool_root(&dir, &top);
    let args = [&["ls-files", "-z", "--"][..], &BUILD_ID_EXCLUDES[..]].concat();
    let Some(out) = git_bytes(&tool, &args) else {
        return;
    };
    for raw in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        match std::str::from_utf8(raw) {
            Ok(rel) if !rel.contains('\n') && !rel.contains('\r') => {
                let p = tool.join(rel);
                // a tracked file deleted from the tree would make cargo re-run on every build
                if std::fs::symlink_metadata(&p).is_ok() {
                    println!("cargo:rerun-if-changed={}", p.display());
                }
            }
            _ => println!(
                "cargo:warning=build id: skipping tracked path not watchable (non-UTF-8 or newline): {}",
                String::from_utf8_lossy(raw).escape_default()
            ),
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=GIT_SHA");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    watch_git_state(&manifest);
    watch_tracked_files(&manifest);
    let id = match std::env::var("GIT_SHA") {
        Ok(s) if !s.is_empty() => s,
        _ => build_id(&manifest),
    };
    println!("cargo:rustc-env=FLEET_BUILD_ID={id}");
}
