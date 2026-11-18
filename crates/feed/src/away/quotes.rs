//! Quote extraction from the vault's 3-2-1 notes.

use super::*;

/// Bounds on the quote walk over `<vault>/daily/day/<date>/`.
const MAX_DAY_DIRS: usize = 10_000;
const MAX_FILES_PER_DAY: usize = 500;
const MAX_QUOTE_NOTE_BYTES: u64 = 2 * 1024 * 1024;

fn roman(line: &str) -> bool {
    line.strip_suffix('.')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b"IVXLC".contains(&b)))
}

/// `[x](y)` -> `x` (one level, enough for `*Source:* [*Title*](url)`).
fn strip_links(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after
            .find("](")
            .and_then(|j| after[j..].find(')').map(|k| (j, j + k)))
        {
            Some((j, k)) => {
                out.push_str(&after[..j]);
                rest = &after[k + 1..];
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// True when a `*Source:*` line is editorial prose rather than a citation: it runs on past a
/// sentence end (a period after a word of 3+ characters or a `)`, then a space and a capital).
/// Initials ("J. Paul"), a trailing period and a title's `?` are not sentence ends.
fn editorial(source: &str) -> bool {
    let chars: Vec<char> = source.chars().collect();
    (0..chars.len().saturating_sub(2)).any(|i| {
        if chars[i] != '.' || chars[i + 1] != ' ' || !chars[i + 2].is_uppercase() {
            return false;
        }
        let word = chars[..i]
            .iter()
            .rev()
            .take_while(|c| !c.is_whitespace())
            .count();
        word >= 3 || (i > 0 && chars[i - 1] == ')')
    })
}

fn parse_quote(lines: &[&str]) -> Option<Quote> {
    let who_line = lines.iter().find(|l| l.contains("**"))?;
    let after = who_line.split_once("**")?.1;
    let who = after.split_once("**")?.0;
    let who = who.trim().trim_end_matches([',', ':', ';', '.']).trim();
    let start = lines.iter().position(|l| l.trim_start().starts_with('“'))?;
    let end = (start..lines.len()).find(|&i| lines[i].trim_end().ends_with('”'))?;
    let paras: Vec<&str> = lines[start..=end]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let joined = paras.join("\n");
    let text = joined
        .strip_prefix('“')?
        .strip_suffix('”')?
        .trim()
        .to_string();
    if who.is_empty() || text.is_empty() {
        return None;
    }
    let source = lines[end + 1..]
        .iter()
        .map(|l| l.trim())
        .find(|l| l.starts_with("*Source:"))
        .map(|l| {
            let l = l.trim_end_matches('-').trim_end();
            let l = strip_links(l.strip_prefix("*Source:").unwrap_or(l));
            l.replace('*', "").trim().to_string()
        })
        .filter(|s| !s.is_empty() && !editorial(s));
    Some(Quote {
        text,
        who: who.to_string(),
        source,
    })
}

/// Quotes in one 3-2-1 note's `## 2 QUOTES FROM OTHERS` section (ends at the next `## `),
/// in roman-numeral order, plus the count of malformed entries. `None` without the section.
pub fn extract_quotes(note: &str) -> Option<(Vec<Quote>, usize)> {
    let mut lines = note
        .lines()
        .skip_while(|l| l.trim_end() != "## 2 QUOTES FROM OTHERS");
    lines.next()?;
    let section: Vec<&str> = lines.take_while(|l| !l.starts_with("## ")).collect();
    let mut entries: Vec<Vec<&str>> = Vec::new();
    for l in section {
        if roman(l.trim()) {
            entries.push(Vec::new());
        } else if let Some(e) = entries.last_mut() {
            e.push(l);
        }
    }
    let (mut quotes, mut skipped) = (Vec::new(), 0);
    for e in &entries {
        match parse_quote(e) {
            Some(q) => quotes.push(q),
            None => skipped += 1,
        }
    }
    Some((quotes, skipped))
}

/// Outcome of a vault quote scan.
#[derive(Debug, Default)]
pub struct QuoteScan {
    pub quotes: Vec<Quote>,
    pub skipped: usize,
    /// 3-2-1 notes that had the quotes section.
    pub notes: usize,
}

/// Quotes from `<vault>/daily/day/<date>/*3-2-1*.md`, newest day first, then roman order;
/// identical texts are kept once. Bounded walk; unreadable entries are ignored.
pub fn vault_quotes(vault: &Path) -> QuoteScan {
    let mut scan = QuoteScan::default();
    let Ok(rd) = std::fs::read_dir(vault.join("daily/day")) else {
        return scan;
    };
    let mut days: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .take(MAX_DAY_DIRS)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    days.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let mut seen = HashSet::new();
    for day in days {
        let Ok(rd) = std::fs::read_dir(&day) else {
            continue;
        };
        let mut notes: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .take(MAX_FILES_PER_DAY)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains("3-2-1") && n.ends_with(".md"))
                    && std::fs::metadata(p)
                        .is_ok_and(|m| m.is_file() && m.len() <= MAX_QUOTE_NOTE_BYTES)
            })
            .collect();
        notes.sort();
        for n in notes {
            let Ok(text) = std::fs::read_to_string(&n) else {
                continue;
            };
            let Some((qs, skipped)) = extract_quotes(&text) else {
                continue;
            };
            scan.notes += 1;
            scan.skipped += skipped;
            for q in qs {
                if seen.insert(q.text.clone()) {
                    scan.quotes.push(q);
                }
            }
        }
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::testkit::*;
    use std::fs;

    #[test]
    fn quote_extractor_real_shape() {
        let (qs, skipped) = extract_quotes(NOTE).unwrap();
        assert_eq!(skipped, 1, "the entry without a bold name");
        assert_eq!(qs.len(), 3);
        assert_eq!(qs[0].who, "Hunter S. Thompson");
        assert_eq!(
            qs[0].text,
            "Who is the happier man, he who has braved the storm of life and lived?"
        );
        assert_eq!(
            qs[0].source.as_deref(),
            Some("Security (1955)"),
            "glued --- stripped"
        );
        assert_eq!(qs[1].who, "Mike Deegan");
        assert_eq!(qs[1].text, "Show up every day.\nDo it with joy.");
        assert_eq!(qs[1].source.as_deref(), Some("The Denisonian"));
        assert_eq!(qs[2].who, "Roger Ebert");
        assert_eq!(qs[2].source, None);
        assert_eq!(extract_quotes("# x\n\n## 3 IDEAS FROM ME\n\nI.\n"), None);
    }

    #[test]
    fn editorial_source_table() {
        let dropped = [
            "This quote is unconfirmed and has probably been modified over the years. Engels wrote in German and the more common phrasing translates to something like, “Every step of real movement is more important than a dozen programs.”",
            "The first quote is unsourced. The second is from the USC Gould School of Law Commencement Address (May 13, 2007)",
            "“The Center of Why?” (November 11, 2004). Later in the talk, Kay says, “You can't learn to see until you realize you are blind.”",
        ];
        let kept = [
            "The Alchemist",
            "WIRED Interview (March 2009)",
            "The Testament of a Furniture Dealer (1976).",
            "The Denisonian (April 22, 2026), paraphrased",
            "Who Am I? And If So, How Many?",
        ];
        for s in dropped {
            let note = format!(
                "## 2 QUOTES FROM OTHERS\n\nI.\n\n**A** on b:\n\n“Text.”\n\n*Source: {s}*\n"
            );
            assert_eq!(extract_quotes(&note).unwrap().0[0].source, None, "{s}");
        }
        for s in kept {
            let note = format!(
                "## 2 QUOTES FROM OTHERS\n\nI.\n\n**A** on b:\n\n“Text.”\n\n*Source: {s}*\n"
            );
            let got = extract_quotes(&note).unwrap().0[0].source.clone();
            assert_eq!(got.as_deref(), Some(s.trim_end_matches('-')), "{s}");
        }
    }

    #[test]
    fn vault_quotes_newest_first_and_deduped() {
        let v = tmp("vault");
        for (day, name) in [
            ("2026-01-01", "3-2-1 Old.md"),
            ("2026-02-01", "3-2-1 New.md"),
        ] {
            fs::create_dir_all(v.join("daily/day").join(day)).unwrap();
            fs::write(v.join("daily/day").join(day).join(name), NOTE).unwrap();
        }
        let other = "## 2 QUOTES FROM OTHERS\n\nI.\n\n**Z** on z:\n\n“Fresh.”\n";
        fs::write(v.join("daily/day/2026-02-01/3-2-1 A.md"), other).unwrap();
        fs::write(v.join("daily/day/2026-02-01/no-match.md"), other).unwrap();
        fs::write(v.join("daily/day/2026-02-01/3-2-1 none.md"), "# nothing").unwrap();
        let s = vault_quotes(&v);
        assert_eq!(s.notes, 3);
        assert_eq!(s.skipped, 2, "one malformed entry per copy of NOTE");
        let whos: Vec<&str> = s.quotes.iter().map(|q| q.who.as_str()).collect();
        assert_eq!(
            whos,
            ["Z", "Hunter S. Thompson", "Mike Deegan", "Roger Ebert"]
        );
        assert!(vault_quotes(&v.join("missing")).quotes.is_empty());
    }

    /// Read-only measurement against the live vault (WP-4 gate 3).
    #[test]
    #[ignore]
    fn live_vault_quote_count() {
        let s = vault_quotes(Path::new("~/vault"));
        println!(
            "live quotes: {} extracted, {} skipped from {} notes",
            s.quotes.len(),
            s.skipped,
            s.notes
        );
        for q in s.quotes.iter().take(3) {
            println!(
                "  {:?} / {:?} / {:?}",
                q.who,
                q.source,
                q.text.chars().take(60).collect::<String>()
            );
        }
    }
}
