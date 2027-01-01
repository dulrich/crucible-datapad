//! The quote-set selection: the cached sets, the effective selection and the Settings rows.

use feeds::cache::Cache;
use feeds::models::{AwayIndex, QuoteSet, SET_321_QUOTES};

use super::K_AWAY_SETS;

/// Write the merged index's `sets` under [`K_AWAY_SETS`].
pub(super) fn write_sets(cache: &Cache, merged: &AwayIndex) -> Result<(), String> {
    let body = serde_json::to_string(&merged.sets).map_err(|e| e.to_string())?;
    cache.write(K_AWAY_SETS, &body).map_err(|e| e.to_string())
}

/// The cached quote sets (empty on a miss or a parse error).
pub fn cached_sets(cache: &Cache) -> Vec<QuoteSet> {
    cache
        .read::<Vec<QuoteSet>>(K_AWAY_SETS)
        .ok()
        .flatten()
        .map(|c| c.value)
        .unwrap_or_default()
}

/// The effective quote-set selection: the saved ids that appear in `sets` (all saved ids when
/// `sets` is empty); when that leaves nothing, `["321-quotes"]` (the saved list is never rewritten).
pub fn effective_sets(saved: &[String], sets: &[QuoteSet]) -> Vec<String> {
    let eff: Vec<String> = saved
        .iter()
        .filter(|id| sets.is_empty() || sets.iter().any(|s| &s.id == *id))
        .cloned()
        .collect();
    if eff.is_empty() {
        vec![SET_321_QUOTES.to_string()]
    } else {
        eff
    }
}

/// The Settings toggle rows `(id, label, on)`, at most [`ui::QUOTE_SET_SLOTS`], in index order; with
/// no cached sets the single row `321-quotes` / "3-2-1 quotes". `on` is membership in the
/// effective selection.
pub fn set_rows(saved: &[String], sets: &[QuoteSet]) -> Vec<(String, String, bool)> {
    let eff = effective_sets(saved, sets);
    if sets.is_empty() {
        let id = SET_321_QUOTES.to_string();
        let on = eff.contains(&id);
        return vec![(id, "3-2-1 quotes".to_string(), on)];
    }
    sets.iter()
        .take(ui::QUOTE_SET_SLOTS)
        .map(|q| (q.id.clone(), q.label.clone(), eff.contains(&q.id)))
        .collect()
}

/// The saved list after toggling set `id`, or `None` when refused: turning on past
/// [`crate::state::QUOTE_SETS_MAX`] ids, or turning off the last effective set. The new list is
/// built from the effective selection (stale ids drop on a change).
pub fn toggled_sets(saved: &[String], sets: &[QuoteSet], id: &str) -> Option<Vec<String>> {
    let mut eff = effective_sets(saved, sets);
    if let Some(i) = eff.iter().position(|e| e == id) {
        if eff.len() == 1 {
            return None;
        }
        eff.remove(i);
    } else {
        if eff.len() >= crate::state::QUOTE_SETS_MAX {
            return None;
        }
        eff.push(id.to_string());
    }
    Some(eff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::test_support::{qs, s321, tmp, two_set_index};

    #[test]
    fn effective_sets_intersects_and_falls_back() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let sets = [qs("321-quotes"), qs("wisdom")];
        assert_eq!(
            effective_sets(&ids(&["wisdom", "x"]), &sets),
            ids(&["wisdom"])
        );
        assert_eq!(effective_sets(&ids(&["x"]), &sets), s321());
        assert_eq!(effective_sets(&ids(&[]), &sets), s321());
        assert_eq!(effective_sets(&ids(&["x", "y"]), &[]), ids(&["x", "y"]));
        assert_eq!(effective_sets(&[], &[]), s321());
    }

    #[test]
    fn toggled_sets_refuses_the_last_and_the_ninth() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let sets = [qs("321-quotes"), qs("wisdom")];
        assert_eq!(toggled_sets(&s321(), &sets, "321-quotes"), None);
        assert_eq!(
            toggled_sets(&s321(), &sets, "wisdom"),
            Some(ids(&["321-quotes", "wisdom"]))
        );
        assert_eq!(
            toggled_sets(&ids(&["321-quotes", "wisdom"]), &sets, "321-quotes"),
            Some(ids(&["wisdom"]))
        );
        let eight: Vec<String> = (0..8).map(|i| format!("s{i}")).collect();
        assert_eq!(toggled_sets(&eight, &[], "new"), None);
    }

    #[test]
    fn sets_sidecar_round_trips_and_misses_empty() {
        let d = tmp("sidecar");
        let cache = Cache::new(&d);
        assert!(cached_sets(&cache).is_empty(), "a miss");
        write_sets(&cache, &two_set_index()).unwrap();
        assert_eq!(cached_sets(&cache), two_set_index().sets);
        cache.write(K_AWAY_SETS, "{\"a\":1}").unwrap();
        assert!(cached_sets(&cache).is_empty(), "a parse error");
        let rows = set_rows(&s321(), &two_set_index().sets);
        assert_eq!(rows.iter().map(|r| r.2).collect::<Vec<_>>(), [true, false]);
        assert_eq!(
            set_rows(&s321(), &[]),
            [("321-quotes".into(), "3-2-1 quotes".into(), true)]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
