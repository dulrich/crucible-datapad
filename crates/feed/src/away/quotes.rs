//! Quote extraction from the vault's 3-2-1 notes.

use super::*;
use crate::timeutil::parse_day;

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

/// Bounds on the archive walk over `<vault>/quotes/<collection>/*.md`.
const MAX_COLLECTIONS: usize = 64;
const MAX_FILES_PER_COLLECTION: usize = 5_000;
/// Raw `read_dir` entries examined per cap before filtering and sorting.
const READ_FACTOR: usize = 4;
/// Per-quote size caps (applied in the scan layer): they make the served window bounded.
pub const MAX_QUOTE_TEXT_BYTES: usize = 4096;
pub const MAX_QUOTE_FIELD_BYTES: usize = 512;

/// Injectable archive caps (tests shrink them).
#[derive(Clone, Copy)]
struct ArchiveCaps {
    collections: usize,
    files: usize,
}

/// One note's quotes with its sort date (`yyyy-mm-dd`) and source rank (daily 0, archive 1).
struct NoteQuotes {
    date: String,
    rank: u8,
    quotes: Vec<Quote>,
}

fn within_caps(q: &Quote) -> bool {
    q.text.len() <= MAX_QUOTE_TEXT_BYTES
        && q.who.len() <= MAX_QUOTE_FIELD_BYTES
        && q.source
            .as_ref()
            .is_none_or(|s| s.len() <= MAX_QUOTE_FIELD_BYTES)
}

/// Parses one note into `scan` and returns its quotes that fit the per-quote caps; `None`
/// when the note has no quotes section (not counted).
fn read_note(path: &Path, scan: &mut QuoteScan) -> Option<Vec<Quote>> {
    let text = std::fs::read_to_string(path).ok()?;
    let (qs, skipped) = extract_quotes(&text)?;
    scan.notes += 1;
    scan.skipped += skipped;
    let (keep, drop): (Vec<Quote>, Vec<Quote>) = qs.into_iter().partition(within_caps);
    scan.skipped += drop.len();
    Some(keep)
}

/// Daily 3-2-1 notes `<vault>/daily/day/<date>/*3-2-1*.md`, newest day first.
fn daily_notes(vault: &Path, scan: &mut QuoteScan) -> Vec<NoteQuotes> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(vault.join("daily/day")) else {
        return out;
    };
    let mut days: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .take(MAX_DAY_DIRS)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    days.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    for day in days {
        let date = day
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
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
            if let Some(quotes) = read_note(&n, scan) {
                out.push(NoteQuotes {
                    date: date.clone(),
                    rank: 0,
                    quotes,
                });
            }
        }
    }
    out
}

/// Archive notes `<vault>/quotes/<collection>/<yyyy-mm-dd>.md`, independent of `daily/day`.
/// Everything is canonicalized and must stay under `<vault>/quotes`; each collection keeps its
/// newest `caps.files` dated notes.
fn archive_notes(vault: &Path, caps: ArchiveCaps, scan: &mut QuoteScan) -> Vec<NoteQuotes> {
    let mut out = Vec::new();
    let Ok(root) = std::fs::canonicalize(vault.join("quotes")) else {
        return out;
    };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return out;
    };
    let mut cols: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .take(caps.collections.saturating_mul(READ_FACTOR))
        .filter_map(|e| std::fs::canonicalize(e.path()).ok())
        .filter(|p| p.starts_with(&root) && p.is_dir())
        .collect();
    cols.sort();
    cols.dedup();
    cols.truncate(caps.collections);
    for col in cols {
        let Ok(rd) = std::fs::read_dir(&col) else {
            continue;
        };
        let mut notes: Vec<(String, PathBuf)> = rd
            .filter_map(Result::ok)
            .take(caps.files.saturating_mul(READ_FACTOR))
            .filter_map(|e| {
                let path = e.path();
                let stem = path.file_stem()?.to_str()?.to_string();
                if path.extension()? != "md" || stem.len() != 10 || parse_day(&stem).is_none() {
                    return None;
                }
                let canon = std::fs::canonicalize(&path).ok()?;
                let ok = canon.starts_with(&root)
                    && std::fs::metadata(&canon)
                        .is_ok_and(|m| m.is_file() && m.len() <= MAX_QUOTE_NOTE_BYTES);
                ok.then_some((stem, canon))
            })
            .collect();
        notes.sort_by(|a, b| b.0.cmp(&a.0));
        notes.truncate(caps.files);
        for (date, path) in notes {
            if let Some(quotes) = read_note(&path, scan) {
                out.push(NoteQuotes {
                    date,
                    rank: 1,
                    quotes,
                });
            }
        }
    }
    out
}

/// Text normalised for dedupe only: zero-width characters, link syntax, `*`/`_` emphasis and
/// curly quote glyphs removed or mapped, whitespace collapsed, lowercased.
pub fn dedupe_key(text: &str) -> String {
    let plain: String = strip_links(text)
        .chars()
        .filter(|c| {
            !matches!(
                c,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
            )
        })
        .filter(|c| !matches!(c, '*' | '_'))
        .map(|c| match c {
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            c => c,
        })
        .collect();
    plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn scan_with(vault: &Path, caps: ArchiveCaps) -> QuoteScan {
    let mut scan = QuoteScan::default();
    let mut pool = daily_notes(vault, &mut scan);
    pool.extend(archive_notes(vault, caps, &mut scan));
    // newest date first; daily before archive on a tie; stable, so note and roman order hold
    pool.sort_by(|a, b| b.date.cmp(&a.date).then(a.rank.cmp(&b.rank)));
    let mut seen = HashSet::new();
    for q in pool.into_iter().flat_map(|n| n.quotes) {
        if seen.insert(dedupe_key(&q.text)) {
            scan.quotes.push(q);
        }
    }
    scan
}

/// The deduped quote pool from `<vault>/daily/day/<date>/*3-2-1*.md` and
/// `<vault>/quotes/<collection>/<yyyy-mm-dd>.md`, newest date first (daily before archive on the
/// same date), then roman order. Bounded walks; unreadable entries are ignored.
pub fn vault_quotes(vault: &Path) -> QuoteScan {
    scan_with(
        vault,
        ArchiveCaps {
            collections: MAX_COLLECTIONS,
            files: MAX_FILES_PER_COLLECTION,
        },
    )
}

/// The `n` quotes served on local day number `day`: the whole pool when `n == 0` or
/// `n >= pool.len()`, else a contiguous wrapping slice starting at `day * n` (mod pool length),
/// so it is stable within a day and advances by `n` per day.
pub fn quote_window(pool: &[Quote], n: usize, day: i64) -> Vec<Quote> {
    if n == 0 || n >= pool.len() {
        return pool.to_vec();
    }
    let len = pool.len();
    let offset = usize::try_from((day.wrapping_mul(n as i64)).rem_euclid(len as i64)).unwrap_or(0);
    (0..n).map(|i| pool[(offset + i) % len].clone()).collect()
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

    fn note_of(who: &str, text: &str) -> String {
        format!("## 2 QUOTES FROM OTHERS\n\nI.\n\n**{who}** on x:\n\n“{text}”\n")
    }

    fn put(v: &Path, rel: &str, body: &str) {
        let p = v.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    #[test]
    fn archive_only_vault() {
        let v = tmp("archive-only");
        put(&v, "quotes/3-2-1/2026-01-01.md", NOTE);
        put(&v, "quotes/3-2-1/README.md", NOTE);
        put(&v, "quotes/3-2-1/2026-13-01.md", NOTE);
        put(&v, "quotes/3-2-1/2026-01-02.md", "# nothing");
        let s = vault_quotes(&v);
        assert_eq!(s.quotes.len(), 3);
        assert_eq!(
            s.notes, 1,
            "undated, invalid-date and section-less notes ignored"
        );
        assert_eq!(s.skipped, 1);
    }

    #[test]
    fn dedupe_across_sources_ignores_markup_and_keeps_newer_text() {
        let v = tmp("dedupe");
        put(
            &v,
            "daily/day/2026-03-01/3-2-1 A.md",
            &note_of("A", "Be *bold*,\u{200B} stay  kind."),
        );
        put(
            &v,
            "quotes/3-2-1/2026-02-01.md",
            &note_of("A", "Be bold, stay\nkind."),
        );
        put(
            &v,
            "quotes/3-2-1/2026-01-01.md",
            &note_of("A", "[Be](http://x) _bold_, stay kind."),
        );
        let s = vault_quotes(&v);
        assert_eq!(s.quotes.len(), 1);
        assert_eq!(s.quotes[0].text, "Be *bold*,\u{200B} stay  kind.");
        assert_eq!(dedupe_key("“Hi”  ‘there’"), "\"hi\" 'there'");
    }

    #[test]
    fn merged_order_newest_first_daily_before_archive() {
        let v = tmp("order");
        put(&v, "daily/day/2026-02-01/3-2-1 D.md", &note_of("D2", "d2"));
        put(&v, "daily/day/2026-01-01/3-2-1 D.md", &note_of("D1", "d1"));
        put(&v, "quotes/3-2-1/2026-02-01.md", &note_of("A2", "a2"));
        put(&v, "quotes/3-2-1/2026-03-01.md", &note_of("A3", "a3"));
        put(&v, "quotes/3-2-1/2026-01-15.md", &note_of("A1", "a1"));
        let whos: Vec<String> = vault_quotes(&v).quotes.into_iter().map(|q| q.who).collect();
        assert_eq!(whos, ["A3", "D2", "A2", "A1", "D1"]);
    }

    #[test]
    fn collection_cap_keeps_newest() {
        let v = tmp("cap");
        for d in 1..=9 {
            put(
                &v,
                &format!("quotes/c/2026-01-0{d}.md"),
                &note_of("W", &format!("q{d}")),
            );
        }
        let mut scan = QuoteScan::default();
        let caps = ArchiveCaps {
            collections: 4,
            files: 3,
        };
        let got = archive_notes(&v, caps, &mut scan);
        let dates: Vec<&str> = got.iter().map(|n| n.date.as_str()).collect();
        assert_eq!(dates, ["2026-01-09", "2026-01-08", "2026-01-07"]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_outside_quotes_are_not_read() {
        let v = tmp("symlink");
        let outside = tmp("symlink-outside");
        put(&outside, "2026-05-01.md", &note_of("Out", "outside note"));
        put(
            &outside,
            "col/2026-05-02.md",
            &note_of("Out", "outside col"),
        );
        put(&v, "quotes/real/2026-01-01.md", &note_of("In", "inside"));
        std::os::unix::fs::symlink(
            outside.join("2026-05-01.md"),
            v.join("quotes/real/2026-05-01.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.join("col"), v.join("quotes/linked")).unwrap();
        let whos: Vec<String> = vault_quotes(&v).quotes.into_iter().map(|q| q.who).collect();
        assert_eq!(whos, ["In"]);
    }

    #[test]
    fn oversize_quote_dropped_and_counted() {
        let v = tmp("oversize");
        let long = "x".repeat(MAX_QUOTE_TEXT_BYTES + 1);
        let ok = "y".repeat(MAX_QUOTE_TEXT_BYTES);
        let body = format!(
            "{}{}{}",
            note_of("A", &long),
            note_of("B", &ok).replace("## 2 QUOTES FROM OTHERS\n\nI.", "II."),
            note_of(&"w".repeat(MAX_QUOTE_FIELD_BYTES + 1), "short")
                .replace("## 2 QUOTES FROM OTHERS\n\nI.", "III.")
        );
        put(&v, "quotes/c/2026-01-01.md", &body);
        let s = vault_quotes(&v);
        assert_eq!(s.quotes.len(), 1);
        assert_eq!(s.quotes[0].who, "B");
        assert_eq!(s.skipped, 2);
    }

    fn pool(n: usize) -> Vec<Quote> {
        (0..n)
            .map(|i| Quote {
                text: format!("q{i}"),
                who: "w".into(),
                source: None,
            })
            .collect()
    }

    fn texts(qs: &[Quote]) -> Vec<&str> {
        qs.iter().map(|q| q.text.as_str()).collect()
    }

    #[test]
    fn window_rotates_wraps_and_is_stable() {
        let p = pool(10);
        assert_eq!(texts(&quote_window(&p, 4, 0)), ["q0", "q1", "q2", "q3"]);
        assert_eq!(texts(&quote_window(&p, 4, 1)), ["q4", "q5", "q6", "q7"]);
        assert_eq!(
            texts(&quote_window(&p, 4, 2)),
            ["q8", "q9", "q0", "q1"],
            "wraps"
        );
        assert_eq!(quote_window(&p, 4, 1), quote_window(&p, 4, 1));
        let p = pool(12);
        let (a, b) = (quote_window(&p, 4, 5), quote_window(&p, 4, 6));
        assert!(
            a.iter().all(|q| !b.contains(q)),
            "adjacent, non-overlapping"
        );
        assert_eq!(texts(&quote_window(&p, 4, 5))[3], "q11");
        assert_eq!(texts(&b)[0], "q0");
        assert_eq!(quote_window(&p, 0, 3), p);
        assert_eq!(quote_window(&p, 99, 3), p);
        assert_eq!(quote_window(&p, 12, 3), p);
        assert_eq!(
            texts(&quote_window(&pool(10), 4, -1)),
            ["q6", "q7", "q8", "q9"]
        );
        assert!(quote_window(&[], 4, 7).is_empty());
    }

    #[test]
    fn window_payload_stays_under_one_mib() {
        let q = Quote {
            text: "t".repeat(MAX_QUOTE_TEXT_BYTES),
            who: "w".repeat(MAX_QUOTE_FIELD_BYTES),
            source: Some("s".repeat(MAX_QUOTE_FIELD_BYTES)),
        };
        assert!(within_caps(&q));
        let win = quote_window(&vec![q; 500], 120, 3);
        assert_eq!(win.len(), 120);
        assert!(serde_json::to_vec(&win).unwrap().len() < 1 << 20);
    }

    #[test]
    fn golden_fixture_parses() {
        let golden = include_str!("../../testdata/quotes/golden-2019-08-15.md");
        let (qs, skipped) = extract_quotes(golden).unwrap();
        assert_eq!((qs.len(), skipped), (2, 0));
        assert_eq!(qs[0].who, "Morgan Housel");
        assert!(qs[0].text.starts_with("Your personal experiences"));
        assert_eq!(qs[1].who, "Norman Douglas");
        assert!(qs[1].text.starts_with("There are some things"));
        for q in &qs {
            assert!(!q.who.is_empty());
            assert!(!q.text.contains(['*', '[', '\u{200B}']), "{:?}", q.text);
        }
    }

    /// Read-only measurement against the live vault (WP-4 gate 3).
    #[test]
    #[ignore]
    fn live_vault_quote_count() {
        let Some(vault) = std::env::var_os("DATAPAD_LIVE_VAULT").filter(|v| !v.is_empty()) else {
            eprintln!("live_vault_quote_count: DATAPAD_LIVE_VAULT unset, skipped");
            return;
        };
        let s = vault_quotes(Path::new(&vault));
        println!(
            "live quotes: {} in pool ({} in a 120 window), {} skipped from {} notes",
            s.quotes.len(),
            quote_window(&s.quotes, 120, 0).len(),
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
