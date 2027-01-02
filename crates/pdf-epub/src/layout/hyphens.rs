//! Hyphens at line ends: part of the word, or only of the line.

use super::Line;
use std::collections::{BTreeMap, BTreeSet};

/// A word divided at a line end that nothing decided.
#[derive(Debug, Clone)]
pub struct Guess {
    pub page: usize,
    /// With its hyphen.
    pub word: String,
    /// Whether the hyphen stays.
    pub kept: bool,
}

#[derive(Debug, Default, Clone)]
pub struct HyphenFacts {
    pub joined: usize,
    /// Page and word.
    pub kept: Vec<(usize, String)>,
    pub guessed: Vec<Guess>,
}

pub(super) struct Hyphens {
    /// The book's own words, without those that touch a line end.
    own: BTreeMap<String, usize>,
    list: Option<BTreeSet<String>>,
    pub facts: HyphenFacts,
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '’' | '\'' | '-')
}

fn is_vowel(c: char) -> bool {
    matches!(c, 'a' | 'e' | 'i' | 'o' | 'u')
}

fn clean(w: &str) -> String {
    w.trim_matches(['-', '’', '\''])
        .replace('\'', "’")
        .to_lowercase()
}

/// Prefixes that keep their hyphen in front of almost any word.
const KEEPS: [&str; 5] = ["self", "quasi", "ex", "well", "non"];
const ENDINGS: [&str; 9] = ["s", "es", "ed", "ing", "ly", "er", "ness", "’s", "d"];

impl Hyphens {
    pub fn new(pages: &[Vec<Line>], word_list: Option<&str>) -> Self {
        let mut own = BTreeMap::new();
        for l in pages.iter().flatten() {
            let words: Vec<&str> = l
                .text
                .split(|c| !in_word(c))
                .filter(|w| !w.is_empty())
                .collect();
            for w in words.iter().take(words.len().saturating_sub(1)).skip(1) {
                *own.entry(clean(w)).or_insert(0) += 1;
            }
        }
        Hyphens {
            own,
            list: word_list.map(|t| t.lines().map(clean).collect()),
            facts: HyphenFacts::default(),
        }
    }

    fn count(&self, w: &str) -> usize {
        self.own.get(w).copied().unwrap_or(0)
    }

    fn listed(&self, w: &str) -> bool {
        let Some(list) = &self.list else {
            return false;
        };
        list.contains(w)
            || ENDINGS.iter().any(|e| {
                w.strip_suffix(e).is_some_and(|stem| {
                    stem.len() > 2 && (list.contains(stem) || list.contains(&format!("{stem}e")))
                })
            })
    }

    /// Whether the hyphen between `left` (text up to a line end, with the hyphen) and `right`
    /// (the next line) stays. `None`: the hyphen does not split a word.
    pub fn keep(&mut self, left: &str, right: &str, page: usize) -> Option<bool> {
        let head = left.strip_suffix('-')?;
        let start = head
            .char_indices()
            .rev()
            .take_while(|(_, c)| in_word(*c))
            .last()
            .map(|(i, _)| i)?;
        let a = head.get(start..)?;
        let b: &str = right.split(|c| !in_word(c)).next().unwrap_or("");
        let (la, lb) = (clean(a), clean(b));
        let first = lb.chars().next()?;
        if la.is_empty() {
            return None;
        }
        let (j, h) = (
            self.count(&format!("{la}{lb}")),
            self.count(&format!("{la}-{lb}")),
        );
        // Of "eighteen-" and "year-old" only "year" says something about the first hyphen.
        let lb = lb.split('-').next().unwrap_or("");
        let joined = format!("{la}{lb}");
        let stem = ENDINGS
            .iter()
            .find_map(|e| joined.strip_suffix(e))
            .filter(|s| s.len() > 3)
            .unwrap_or(&joined);
        let related = || {
            ["", "s", "ed", "ing", "ly", "e", "er"]
                .iter()
                .any(|e| self.count(&format!("{stem}{e}")) > 0)
        };
        let upper = b
            .trim_matches(['-', '’', '\''])
            .chars()
            .next()
            .is_some_and(char::is_uppercase);
        let first_is_vowel = is_vowel(first);
        let keep = if j > 0 && j >= h {
            Some(false)
        } else if h > 0
            || upper
            || first.is_numeric()
            || la.contains('-')
            || la.ends_with(|c: char| c.is_numeric())
            || KEEPS.contains(&la.as_str())
        {
            Some(true)
        } else if self.listed(&joined) {
            Some(false)
        } else if la.len() > 2 && lb.len() > 2 && self.listed(&la) && self.listed(lb) {
            Some(true)
        } else if related() {
            Some(false)
        } else {
            None
        };
        let word = format!("{a}-{}", b.trim_end_matches(['-', '’', '\'']));
        Some(match keep {
            Some(true) => {
                self.facts.kept.push((page, word));
                true
            }
            Some(false) => {
                self.facts.joined += 1;
                false
            }
            None => {
                // Most line-end hyphens only break the line, but a prefix keeps its own between
                // two vowels ("pre-employment").
                let kept = la.ends_with(is_vowel) && first_is_vowel && self.listed(lb);
                self.facts.guessed.push(Guess { page, word, kept });
                kept
            }
        })
    }
}
