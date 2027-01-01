//! Away screen content on the device: the cached exporter index (`/away/index.json`), the current
//! orientation's gallery images under `cache/away/`, and the per-entry rotation. Fetching runs on the
//! network worker after a refresh; choosing and loading (file reads only) run on the power-key path.

use std::collections::HashMap;
use std::path::Path;

use feeds::cache::Cache;
use feeds::models::Orientation;

mod fetch;
mod select;
mod sets;

pub use fetch::{evict_away, fetch_images, fetch_index};
pub use select::load_content;
pub use sets::{cached_sets, set_rows, toggled_sets};

/// Cache key of the away index (merged: see [`fetch::merge_index`]).
pub const K_AWAY: &str = "away-index";
/// Cache key of the merged index's `sets` alone (a small JSON array of `QuoteSet`), so Settings
/// never parses the whole index.
pub const K_AWAY_SETS: &str = "away-sets";
/// Cache key of the image rev map `{ "<id>-<orientation>": "<rev the file was fetched at>" }`.
pub const K_AWAY_REVS: &str = "away-revs";
/// Image cache subdirectory of the feed cache: `away/<id>-<orientation>.pgm`.
const AWAY_DIR: &str = "away";

fn file_name(id: &str, o: Orientation) -> String {
    format!("{id}-{}.pgm", o.name())
}

fn rev_key(id: &str, o: Orientation) -> String {
    format!("{id}-{}", o.name())
}

fn regular_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

fn stored_revs(cache: &Cache) -> HashMap<String, String> {
    cache
        .read::<HashMap<String, String>>(K_AWAY_REVS)
        .ok()
        .flatten()
        .map(|c| c.value)
        .unwrap_or_default()
}

/// Fixtures the tests of the sibling modules share.
#[cfg(test)]
mod test_support {
    use std::path::PathBuf;

    use feeds::models::{AwayIndex, GalleryEntry, Quote, QuoteSet};

    pub(super) fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("datapad-away-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    pub(super) fn entry(id: &str, p: bool, l: bool) -> GalleryEntry {
        GalleryEntry {
            id: id.into(),
            portrait: p.then(|| "aaaa".into()),
            landscape: l.then(|| "bbbb".into()),
            ..GalleryEntry::default()
        }
    }

    pub(super) fn quote(t: &str) -> Quote {
        Quote {
            text: t.into(),
            who: "w".into(),
            source: None,
            ..Quote::default()
        }
    }

    /// The default enabled selection.
    pub(super) fn s321() -> Vec<String> {
        vec!["321-quotes".to_string()]
    }

    pub(super) fn qs(id: &str) -> QuoteSet {
        QuoteSet {
            id: id.into(),
            label: id.into(),
            count: 1,
        }
    }

    pub(super) fn quote_in(t: &str, set: &str) -> Quote {
        Quote {
            set: set.into(),
            ..quote(t)
        }
    }

    pub(super) fn two_set_index() -> AwayIndex {
        AwayIndex {
            sets: vec![qs("321-quotes"), qs("wisdom")],
            gallery: Vec::new(),
            quotes: (0..4)
                .map(|i| quote_in(&format!("a{i}"), "321-quotes"))
                .chain((0..4).map(|i| quote_in(&format!("w{i}"), "wisdom")))
                .collect(),
        }
    }
}
