//! Fortune files (the classic `fortune(6)` format) as quote sets: every regular file in the
//! fortunes directory is one set `fortune-<stem>`. Host data only; nothing is vendored.

use super::note::*;
use super::quotes::{
    dedupe, MAX_COLLECTIONS, MAX_FILES_PER_COLLECTION, MAX_QUOTE_NOTE_BYTES, READ_FACTOR,
};
use super::Pool;
use feeds::models::Quote;
use std::collections::HashSet;
use std::path::Path;

/// Bounds on the fortunes walk: the archive walk's collection, file and note-size caps.
#[derive(Clone, Copy)]
pub(super) struct FortuneCaps {
    pub files: usize,
    pub entries: usize,
    pub bytes: u64,
}

pub(super) const FORTUNE_CAPS: FortuneCaps = FortuneCaps {
    files: MAX_COLLECTIONS,
    entries: MAX_FILES_PER_COLLECTION,
    bytes: MAX_QUOTE_NOTE_BYTES,
};

/// Outcome of a fortunes directory scan.
#[derive(Debug, Default)]
pub struct FortuneScan {
    /// In file-name byte order; one per normalized id.
    pub sets: Vec<Pool>,
    /// One line per file left out (bad stem, id collision, unreadable, oversize).
    pub notes: Vec<String>,
}

/// `fortune-<stem>` when the lowercased file stem matches `[a-z0-9-]{1,48}`.
pub fn fortune_id(stem: &str) -> Option<String> {
    let s = stem.to_lowercase();
    let ok = (1..=48).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then(|| format!("fortune-{s}"))
}

/// A line that only makes sense at fixed columns: ASCII art (mostly drawing glyphs, or a run of
/// spaces inside the line used for alignment).
fn column_art(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let art = t.chars().filter(|c| "|/\\_=*#<>^~+`".contains(*c)).count();
    art * 10 >= t.chars().count() * 3 || t.contains("   ") || line.contains('\t')
}

/// One entry as a quote, or `None` (skipped) when it is empty, column-dependent or oversize.
/// A final line `^\s*-- ` (plus indented continuation lines) is `who`; the rest is unwrapped:
/// lines of a paragraph joined by a space, paragraphs by `\n`.
pub fn parse_entry(entry: &str, set: &str) -> Option<Quote> {
    let mut lines: Vec<&str> = entry.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut who = String::new();
    if let Some(at) = lines
        .iter()
        .rposition(|l| l.trim_start().starts_with("-- "))
    {
        let tail = &lines[at + 1..];
        if tail.iter().all(|l| l.starts_with([' ', '\t'])) {
            let mut parts = vec![lines[at].trim_start()["-- ".len()..].trim()];
            parts.extend(tail.iter().map(|l| l.trim()));
            who = parts.join(" ");
            lines.truncate(at);
        }
    }
    if lines
        .iter()
        .any(|l| l.starts_with([' ', '\t']) || column_art(l))
    {
        return None;
    }
    let unwrap = |p: &Vec<&str>| {
        let words = p.iter().flat_map(|l| l.split_whitespace());
        words.collect::<Vec<_>>().join(" ")
    };
    let paras: Vec<String> = paragraphs(&lines).iter().map(unwrap).collect();
    let quote = Quote {
        text: paras.join("\n"),
        who,
        source: None,
        set: set.to_string(),
    };
    (!quote.text.is_empty() && within_caps(&quote)).then_some(quote)
}

/// A fortune file's entries (split on lines that are exactly `%`), at most `max_entries`
/// examined, deduped ([`dedupe`]); returns the quotes and the skipped count.
pub fn parse_fortunes(text: &str, set: &str, max_entries: usize) -> Found {
    let mut entries: Vec<String> = vec![String::new()];
    for l in text.lines() {
        if l == "%" {
            entries.push(String::new());
        } else if let Some(e) = entries.last_mut() {
            e.push_str(l);
            e.push('\n');
        }
    }
    let examined = entries
        .iter()
        .filter(|e| !e.trim().is_empty())
        .take(max_entries);
    let (mut quotes, skipped) = usable(examined.map(|e| parse_entry(e, set)));
    let duplicates = dedupe(&mut quotes);
    (quotes, skipped + duplicates)
}

pub(super) fn scan_with(dir: &Path, caps: FortuneCaps) -> FortuneScan {
    let mut scan = FortuneScan::default();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return scan; // a missing directory is no fortunes, not an error
    };
    let mut names: Vec<String> = rd
        .filter_map(Result::ok)
        .take(caps.files.saturating_mul(READ_FACTOR))
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| !n.starts_with('.') && !n.ends_with(".dat"))
        .filter(|n| std::fs::metadata(dir.join(n)).is_ok_and(|m| m.is_file()))
        .collect();
    names.sort();
    let mut ids = HashSet::new();
    for name in names {
        if scan.sets.len() >= caps.files {
            scan.notes
                .push(format!("{name}: over the {} file cap", caps.files));
            continue;
        }
        let path = dir.join(&name);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let Some(id) = fortune_id(stem) else {
            scan.notes
                .push(format!("{name}: stem is not [a-z0-9-]{{1,48}}, skipped"));
            continue;
        };
        if !ids.insert(id.clone()) {
            scan.notes
                .push(format!("{name}: {id} already taken, skipped"));
            continue;
        }
        if std::fs::metadata(&path).map_or(true, |m| m.len() > caps.bytes) {
            scan.notes
                .push(format!("{name}: over {} bytes, skipped", caps.bytes));
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            scan.notes.push(format!("{name}: unreadable, skipped"));
            continue;
        };
        let (quotes, skipped) = parse_fortunes(&String::from_utf8_lossy(&bytes), &id, caps.entries);
        if quotes.is_empty() {
            scan.notes
                .push(format!("{name}: no usable entries ({skipped} skipped)"));
            continue;
        }
        scan.sets.push(Pool {
            id,
            label: stem.to_string(),
            quotes,
            skipped,
            ..Pool::default()
        });
    }
    scan
}

/// Every fortune file in `dir` as a set, in file-name byte order (bounded; see [`FORTUNE_CAPS`]).
pub fn fortune_sets(dir: &Path) -> FortuneScan {
    scan_with(dir, FORTUNE_CAPS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::testkit::tmp;
    use std::fs;

    #[test]
    fn entry_shapes() {
        let plain = parse_entry("Fortune favors the bold.\n", "f").unwrap();
        assert_eq!(
            (plain.text.as_str(), plain.who.as_str()),
            ("Fortune favors the bold.", "")
        );
        let attributed = parse_entry(
            "A wise man\nproportions his belief\nto the evidence.\n\nAlways.\n\t\t-- David Hume,\n\t\t   \"Essays\"\n",
            "f",
        )
        .unwrap();
        assert_eq!(
            attributed.text, "A wise man proportions his belief to the evidence.\nAlways.",
            "hard wraps unwrapped, paragraphs kept"
        );
        assert_eq!(attributed.who, "David Hume, \"Essays\"");
        assert_eq!(attributed.set, "f");
        for skip in [
            "Roses are red,\n    violets are blue.\n", // verse kept by indentation
            "  /\\_/\\\n ( o.o )\n  > ^ <\n",          // column art
            "|=====|\n|  x  |\n|=====|\n",             // box art
            "Name      Value\nAlpha     1\n",          // aligned columns
            "\n\n",                                    // empty
        ] {
            assert_eq!(parse_entry(skip, "f"), None, "{skip:?}");
        }
        assert_eq!(
            parse_entry(&"x".repeat(MAX_QUOTE_TEXT_BYTES + 1), "f"),
            None
        );
    }

    #[test]
    fn file_split_dedupe_and_entry_cap() {
        let text = "One.\n%\nTwo.\n\t-- B\n%\n%\n   art\n%\nOne.\n%\nThree.\n";
        let (qs, skipped) = parse_fortunes(text, "fortune-x", 100);
        let t: Vec<&str> = qs.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(t, ["One.", "Two.", "Three."]);
        assert_eq!(skipped, 2, "the art entry and the duplicate");
        assert_eq!(parse_fortunes(text, "fortune-x", 2).0.len(), 2);
    }

    #[test]
    fn directory_ids_collisions_and_bounds() {
        let d = tmp("fortunes");
        fs::write(d.join("wisdom"), "Be wise.\n%\nBe kind.\n").unwrap();
        fs::write(d.join("Wisdom.txt"), "Sorted first.\n").unwrap();
        fs::write(d.join("bad stem!"), "x\n").unwrap();
        fs::write(d.join("tao.dat"), "index\n").unwrap();
        fs::write(d.join("big"), "y\n".repeat(64)).unwrap();
        fs::write(d.join("zen"), "Sit.\n").unwrap();
        let s = scan_with(
            &d,
            FortuneCaps {
                bytes: 100,
                ..FORTUNE_CAPS
            },
        );
        let ids: Vec<&str> = s.sets.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["fortune-wisdom", "fortune-zen"]);
        assert_eq!(
            s.sets[0].label, "Wisdom",
            "byte order: the upper-case name sorts first and wins"
        );
        assert_eq!(s.sets[0].quotes[0].text, "Sorted first.");
        assert_eq!(s.notes.len(), 3, "{:?}", s.notes);
        assert!(
            s.notes[2].starts_with("wisdom: fortune-wisdom already taken"),
            "{:?}",
            s.notes
        );
        let capped = scan_with(
            &d,
            FortuneCaps {
                files: 1,
                ..FORTUNE_CAPS
            },
        );
        assert_eq!(capped.sets.len(), 1);
        assert!(fortune_sets(&d.join("missing")).sets.is_empty());
        assert_eq!(fortune_id("Wisdom"), Some("fortune-wisdom".into()));
        assert_eq!(fortune_id(&"a".repeat(49)), None);
        assert_eq!(fortune_id(""), None);
    }
}
