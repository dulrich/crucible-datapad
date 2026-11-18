//! Selection of unread Reading List rows from a `ViewResult`, vault path safety, and the
//! pre-rendered JSON bundle served over HTTP. Submodules: [`select`] (sources, views,
//! candidates), [`image`] (PGM rendering), [`build`] (ids, revs, note cache, the bundle).

mod build;
mod image;
mod select;
mod trial;

pub use build::{build_with, item_id, item_rev, note_rev, NoteCache, NOTE_CACHE_MAX_AGE};
pub use image::{
    dither, dither16, encode_pgm, encode_pgm_with, encode_source, output_dims, probe_bytes,
    probe_dims, render_gray, Dither, EncodeOpts, Fit, ImageSource, Tone, ENCODER_VERSION,
    MAX_IMAGES_PER_ITEM, MAX_IMG_H, MAX_IMG_W,
};
pub use select::{
    candidates, day_note_path, default_sources, merge, parse_source, row_counts, row_is_open,
    sort_created_desc, Source, QUEUES,
};
pub use trial::{run_trial, trial_layout, trial_sheet, variants, SHEET_H, SHEET_W};

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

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
    /// The queue of the source it came from (see [`QUEUES`]); `None` for an untagged source.
    pub queue: Option<String>,
    /// Every queue the path was found under, ordered today, works, backlog (after [`merge`]).
    pub queues: Vec<String>,
}

/// One served note: everything the routes and the index need, keyed by item id in [`Bundle`].
#[derive(Debug, Default, Clone)]
pub struct Item {
    /// The rendered document JSON.
    pub doc: String,
    /// Image sources, indexed by the `n` of `<id>/img/<n>.pgm` (encoded on request); shared
    /// with the note cache. No pixel data.
    pub images: Arc<Vec<ImageSource>>,
    /// Vault-relative note path (the only source of write targets).
    pub path: String,
    /// [`note_rev`] of the doc and its image dependencies.
    pub rev: String,
}

/// A rendered snapshot: the index JSON and one record per item id.
#[derive(Debug, Default)]
pub struct Bundle {
    pub built_at: u64,
    pub index_json: String,
    pub items: HashMap<String, Item>,
    pub skipped: usize,
    /// The cv socket to write read-state to; `Some` only when the export root is the daemon's
    /// root (set by `fetch_bundle`), so a served document and a mutated file are the same file.
    pub write_socket: Option<std::path::PathBuf>,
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

/// File size + modification time: the change test for notes and their image files.
pub type Stamp = (u64, std::time::SystemTime);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

#[cfg(test)]
mod testkit {
    use super::*;
    use std::fs;

    /// Renders the bundle for `cands` under `vault` at time `now` with a fresh note cache.
    pub fn build(cands: &[Candidate], vault: &Path, now: u64) -> Bundle {
        build_with(cands, vault, now, &mut NoteCache::default())
    }

    pub fn vault_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-bundle-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("in")).unwrap();
        d
    }

    pub fn cand(path: &str) -> Candidate {
        Candidate {
            path: path.into(),
            title: "T".into(),
            publication: None,
            minutes: None,
            created_day: None,
            queue: None,
            queues: vec![],
        }
    }

    pub fn pgm_dims(b: &[u8]) -> (u32, u32) {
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
}

#[cfg(test)]
mod tests {
    use super::testkit::vault_dir;
    use super::*;
    use std::fs;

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
}
