//! Quote extraction from the vault's 3-2-1 notes.

use super::sections::{extract_ideas, extract_question};
use super::*;
use crate::markdown::{clean_inline, normalise_chars};
use crate::timeutil::parse_day;
use feeds::models::SET_321_QUOTES;

/// Bounds on the quote walk over `<vault>/daily/day/<date>/`.
const MAX_DAY_DIRS: usize = 10_000;
const MAX_FILES_PER_DAY: usize = 500;
pub(super) const MAX_QUOTE_NOTE_BYTES: u64 = 2 * 1024 * 1024;

/// A roman-numeral entry marker (`II.`); leading invisible characters (zero-width space, word
/// joiner, BOM) are ignored.
pub(super) fn roman(line: &str) -> bool {
    line.trim_start_matches(['\u{200B}', '\u{2060}', '\u{FEFF}'])
        .strip_suffix('.')
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b"IVXLC".contains(&b)))
}

/// One quote field for the wire, through the reading-note cleaner: invisible characters dropped
/// ([`normalise_chars`]), then links and emphasis stripped and whitespace collapsed
/// ([`clean_inline`]) line by line, so the breaks between quote paragraphs stay (`\n`-joined,
/// empty lines dropped).
pub(super) fn clean_field(s: &str) -> String {
    normalise_chars(s)
        .lines()
        .map(clean_inline)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A source-marker line, `*Source: X*` or `*Source:* [*X*](url)` (a glued `---` allowed), as `X`.
fn source_of(line: &str) -> String {
    let cleaned = clean_field(line.trim_end_matches('-'));
    let c = cleaned.trim_start_matches('*');
    c.strip_prefix("Source:").unwrap_or(c).trim().to_string()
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
    let who = clean_field(after.split_once("**")?.0);
    let who = who.trim_end_matches([',', ':', ';', '.']).trim();
    // curly quotes, or straight ones in a few notes
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with(['“', '"']))?;
    let close = if lines[start].trim_start().starts_with('“') {
        '”'
    } else {
        '"'
    };
    let open_len = lines[start].trim_start().chars().next()?.len_utf8();
    let end = (start..lines.len()).find(|&i| {
        let t = lines[i].trim();
        t.ends_with(close) && (i > start || t.len() > open_len)
    })?;
    let paras: Vec<&str> = lines[start..=end]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let joined = paras.join("\n");
    let inner = joined[open_len..].strip_suffix(close)?;
    let text = clean_field(inner);
    if who.is_empty() || text.is_empty() {
        return None;
    }
    let source = lines[end + 1..]
        .iter()
        .map(|l| l.trim())
        .find(|l| l.starts_with("*Source:"))
        .map(source_of)
        .filter(|s| !s.is_empty() && !editorial(s));
    Some(Quote {
        text,
        who: who.to_string(),
        source,
        set: SET_321_QUOTES.into(),
    })
}

/// Quotes in one 3-2-1 note's `## 2 QUOTES FROM OTHERS` section (heading matched
/// case-insensitively; ends at the next `## `),
/// in roman-numeral order, plus the count of malformed entries. `None` without the section.
pub fn extract_quotes(note: &str) -> Option<(Vec<Quote>, usize)> {
    let mut lines = note
        .lines()
        .skip_while(|l| !l.trim_end().eq_ignore_ascii_case("## 2 QUOTES FROM OTHERS"));
    lines.next()?;
    let section: Vec<&str> = lines.take_while(|l| !l.starts_with("## ")).collect();
    let mut entries: Vec<Vec<&str>> = Vec::new();
    for l in section {
        if roman(l.trim()) {
            entries.push(Vec::new());
        } else if let Some(rest) = l
            .trim()
            .split_once(' ')
            .filter(|(head, _)| roman(head))
            .map(|(_, rest)| rest)
        {
            // `II. Author **Name** on …` — numeral and text on one line
            entries.push(vec![rest]);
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

/// One extra vault-derived set's pool (ideas or questions).
#[derive(Debug, Default)]
pub struct SetPool {
    pub quotes: Vec<Quote>,
    pub skipped: usize,
    /// Notes that had this set's section.
    pub notes: usize,
}

/// Outcome of a vault quote scan: the 3-2-1 quotes (the `321-quotes` set) plus the ideas and
/// questions found in the same notes.
#[derive(Debug, Default)]
pub struct QuoteScan {
    pub quotes: Vec<Quote>,
    pub skipped: usize,
    /// 3-2-1 notes that had the quotes section.
    pub notes: usize,
    pub ideas: SetPool,
    pub questions: SetPool,
}

impl QuoteScan {
    /// True when no vault-derived set has a quote.
    pub fn is_empty(&self) -> bool {
        self.quotes.is_empty() && self.ideas.quotes.is_empty() && self.questions.quotes.is_empty()
    }
}

/// Bounds on the archive walk over `<vault>/quotes/<collection>/*.md`.
pub(super) const MAX_COLLECTIONS: usize = 64;
pub(super) const MAX_FILES_PER_COLLECTION: usize = 5_000;
/// Raw `read_dir` entries examined per cap before filtering and sorting.
pub(super) const READ_FACTOR: usize = 4;
/// Per-quote size caps (applied in the scan layer): they make the served window bounded.
pub const MAX_QUOTE_TEXT_BYTES: usize = 4096;
pub const MAX_QUOTE_FIELD_BYTES: usize = 512;

/// Injectable walk caps (tests shrink them).
#[derive(Clone, Copy)]
struct WalkCaps {
    day_dirs: usize,
    collections: usize,
    files: usize,
}

const CAPS: WalkCaps = WalkCaps {
    day_dirs: MAX_DAY_DIRS,
    collections: MAX_COLLECTIONS,
    files: MAX_FILES_PER_COLLECTION,
};

/// One note's quotes, ideas and questions with its sort date (`yyyy-mm-dd`) and source rank
/// (daily 0, archive 1).
struct NoteQuotes {
    date: String,
    rank: u8,
    quotes: Vec<Quote>,
    ideas: Vec<Quote>,
    questions: Vec<Quote>,
}

fn within_caps(q: &Quote) -> bool {
    q.text.len() <= MAX_QUOTE_TEXT_BYTES
        && q.who.len() <= MAX_QUOTE_FIELD_BYTES
        && q.source
            .as_ref()
            .is_none_or(|s| s.len() <= MAX_QUOTE_FIELD_BYTES)
}

/// One section's parse into its counters: the quotes that fit the per-quote caps (empty when the
/// note lacks the section, which is not counted).
fn tally(found: Option<(Vec<Quote>, usize)>, skipped: &mut usize, notes: &mut usize) -> Vec<Quote> {
    let Some((qs, bad)) = found else {
        return Vec::new();
    };
    *notes += 1;
    *skipped += bad;
    let (keep, drop): (Vec<Quote>, Vec<Quote>) = qs.into_iter().partition(within_caps);
    *skipped += drop.len();
    keep
}

/// Parses one note's three sections into `scan`, each independently of the others; `None` when
/// the note is unreadable or has none of them.
fn read_note(path: &Path, date: &str, rank: u8, scan: &mut QuoteScan) -> Option<NoteQuotes> {
    let text = std::fs::read_to_string(path).ok()?;
    let (q, i, u) = (
        extract_quotes(&text),
        extract_ideas(&text),
        extract_question(&text),
    );
    if q.is_none() && i.is_none() && u.is_none() {
        return None;
    }
    Some(NoteQuotes {
        date: date.to_string(),
        rank,
        quotes: tally(q, &mut scan.skipped, &mut scan.notes),
        ideas: tally(i, &mut scan.ideas.skipped, &mut scan.ideas.notes),
        questions: tally(u, &mut scan.questions.skipped, &mut scan.questions.notes),
    })
}

/// `dir`'s entries as `(entry name, canonical path)`, at most `read` raw entries examined; an
/// entry whose canonical path leaves `root` (a symlink leading out) contributes nothing.
fn entries_under(dir: &Path, root: &Path, read: usize) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(Result::ok)
        .take(read)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let canon = std::fs::canonicalize(e.path()).ok()?;
            canon.starts_with(root).then_some((name, canon))
        })
        .collect()
}

/// A regular file within the note size cap.
fn is_note(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_QUOTE_NOTE_BYTES)
}

/// The dated-notes walker for both trees: `dir`'s entries under `root` ([`entries_under`],
/// `cap * READ_FACTOR` examined) whose date, `date_of(name, canonical path)`, is a real
/// `yyyy-mm-dd` day ([`parse_day`]); sorted newest first, then the newest `cap` kept.
fn dated(
    dir: &Path,
    root: &Path,
    cap: usize,
    date_of: impl Fn(&str, &Path) -> Option<String>,
) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = entries_under(dir, root, cap.saturating_mul(READ_FACTOR))
        .into_iter()
        .filter_map(|(name, p)| {
            let date = date_of(&name, &p)?;
            (date.len() == 10 && parse_day(&date).is_some()).then_some((date, p))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.truncate(cap);
    out
}

/// Daily 3-2-1 notes `<vault>/daily/day/<yyyy-mm-dd>/*3-2-1*.md`, newest day first, through
/// [`dated`] (canonicalized, under `<vault>/daily/day`).
fn daily_notes(vault: &Path, caps: WalkCaps, scan: &mut QuoteScan) -> Vec<NoteQuotes> {
    let mut out = Vec::new();
    let Ok(root) = std::fs::canonicalize(vault.join("daily/day")) else {
        return out;
    };
    let days = dated(&root, &root, caps.day_dirs, |name, p| {
        p.is_dir().then(|| name.to_string())
    });
    for (date, day) in days {
        let mut notes: Vec<(String, PathBuf)> = entries_under(&day, &root, MAX_FILES_PER_DAY)
            .into_iter()
            .filter(|(n, p)| n.contains("3-2-1") && n.ends_with(".md") && is_note(p))
            .collect();
        notes.sort();
        for (_, n) in notes {
            out.extend(read_note(&n, &date, 0, scan));
        }
    }
    out
}

/// Archive notes `<vault>/quotes/<collection>/<yyyy-mm-dd>.md`, independent of `daily/day`.
/// Everything is canonicalized and must stay under `<vault>/quotes`; each collection keeps its
/// newest `caps.files` dated notes ([`dated`]).
fn archive_notes(vault: &Path, caps: WalkCaps, scan: &mut QuoteScan) -> Vec<NoteQuotes> {
    let mut out = Vec::new();
    let Ok(root) = std::fs::canonicalize(vault.join("quotes")) else {
        return out;
    };
    let mut cols: Vec<PathBuf> =
        entries_under(&root, &root, caps.collections.saturating_mul(READ_FACTOR))
            .into_iter()
            .map(|(_, p)| p)
            .filter(|p| p.is_dir())
            .collect();
    cols.sort();
    cols.dedup();
    cols.truncate(caps.collections);
    for col in cols {
        let notes = dated(&col, &root, caps.files, |name, p| {
            name.strip_suffix(".md")
                .filter(|_| is_note(p))
                .map(str::to_string)
        });
        for (date, path) in notes {
            out.extend(read_note(&path, &date, 1, scan));
        }
    }
    out
}

/// A quote's dedupe key over its already-cleaned text ([`clean_field`]): curly quote glyphs
/// mapped to straight ones, whitespace (including the paragraph breaks) collapsed, lowercased.
pub fn dedupe_key(text: &str) -> String {
    let plain: String = text
        .chars()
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

fn scan_with(vault: &Path, caps: WalkCaps) -> QuoteScan {
    let mut scan = QuoteScan::default();
    let mut pool = daily_notes(vault, caps, &mut scan);
    pool.extend(archive_notes(vault, caps, &mut scan));
    // newest date first; daily before archive on a tie; stable, so note and roman order hold
    pool.sort_by(|a, b| b.date.cmp(&a.date).then(a.rank.cmp(&b.rank)));
    // each set deduped on its own
    let (mut seen, mut seen_i, mut seen_u) = (HashSet::new(), HashSet::new(), HashSet::new());
    for n in pool {
        let keep = |q: &Quote, seen: &mut HashSet<String>| seen.insert(dedupe_key(&q.text));
        scan.quotes
            .extend(n.quotes.into_iter().filter(|q| keep(q, &mut seen)));
        scan.ideas
            .quotes
            .extend(n.ideas.into_iter().filter(|q| keep(q, &mut seen_i)));
        scan.questions
            .quotes
            .extend(n.questions.into_iter().filter(|q| keep(q, &mut seen_u)));
    }
    scan
}

/// The deduped quote pool from `<vault>/daily/day/<date>/*3-2-1*.md` and
/// `<vault>/quotes/<collection>/<yyyy-mm-dd>.md`, newest date first (daily before archive on the
/// same date), then roman order. Bounded walks; unreadable entries are ignored.
pub fn vault_quotes(vault: &Path) -> QuoteScan {
    scan_with(vault, CAPS)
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
    fn title_case_heading_is_matched() {
        // the shape of four 2026-10/11 notes: title case, straight quotes, `* * *`, ZWSP before `II.`
        let note = "## 2 Quotes From Others\n\nI.\n\nNovelist **A** on b: \n\n\"I'm not afraid of storms.\" \n\n*Source: Little Women*\n\n* * *\n\n\u{200B}II.\n\nWriter **C** on d: \n\n\"Live the life\n\nyou imagined.\"\n\n*Source: Walden*\n\n## 1 Question For You\n";
        let (qs, skipped) = extract_quotes(note).expect("section found");
        assert_eq!((qs.len(), skipped), (2, 0));
        assert_eq!(qs[0].text, "I'm not afraid of storms.");
        assert_eq!(qs[0].source.as_deref(), Some("Little Women"));
        assert_eq!(qs[1].who, "C");
        assert_eq!(qs[1].text, "Live the life\nyou imagined.");

        // numeral on the author line
        let inline = "## 2 Quotes From Others\n\nI.\n\n**A** on b:\n\n“One.”\n\n\u{200B}II. Author **Leo Tolstoy** on walking: \n\n\"... twenty-five miles.\"\n";
        let (qs, skipped) = extract_quotes(inline).expect("section found");
        assert_eq!((qs.len(), skipped), (2, 0));
        assert_eq!(qs[1].who, "Leo Tolstoy");
        assert_eq!(qs[1].text, "... twenty-five miles.");
    }

    #[test]
    fn editorial_source_table() {
        let dropped = [
            "This line is a paraphrase that drifted over the decades. The original was in Latvian and reads closer to, “Small steps beat grand plans.”",
            "The first quote is unattributed. The second is from the Lakeside Institute Graduation Talk (June 2, 2011)",
            "“Why Do Rivers Bend?” (March 3, 2009). Later in the lecture, Varga says, “You notice the bend only after the boat turns.”",
        ];
        let kept = [
            "The Quiet Orchard",
            "Harbor Radio Interview (May 2014)",
            "Notes of a Lamp Maker (1981).",
            "The Ridgeline Courier (April 22, 2026), paraphrased",
            "Where Is Here? And Who Asks?",
            "Letters from R. Ames (1990)",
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
        assert_eq!(
            s.quotes[0].text, "Be bold, stay kind.",
            "cleaned on the wire"
        );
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
        let caps = WalkCaps {
            collections: 4,
            files: 3,
            ..CAPS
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
                ..Quote::default()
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
            ..Quote::default()
        };
        assert!(within_caps(&q));
        let win = quote_window(&vec![q; 500], 120, 3);
        assert_eq!(win.len(), 120);
        assert!(serde_json::to_vec(&win).unwrap().len() < 1 << 20);
    }

    #[test]
    fn synthetic_fixture_parses() {
        let note = include_str!("../../testdata/quotes/synthetic-3-2-1.md");
        let (qs, skipped) = extract_quotes(note).unwrap();
        assert_eq!((qs.len(), skipped), (2, 0));
        assert_eq!(qs[0].who, "Edda Marlowe");
        assert_eq!(
            qs[0].text,
            "Every map is a guess about where you will not get lost.\nThe good ones admit it in the margin."
        );
        assert_eq!(qs[0].source.as_deref(), Some("Field Notes on Getting Lost"));
        assert_eq!(qs[1].who, "Tomas Brindle");
        assert_eq!(qs[1].text, "The harbour never moves. You do.");
        assert_eq!(qs[1].source.as_deref(), Some("Logbook of a Small Boat"));
    }

    #[test]
    fn fields_are_cleaned_once_and_keep_paragraph_breaks() {
        let note = "## 2 QUOTES FROM OTHERS\n\nI.\n\nPainter **[*Ilse Varn*](https://example.com/iv),** on light:\n\n“Paint *slowly*, see [twice](https://example.com),\u{200B} keep **one** line.”\n\n*Source: Studio \u{200B}Diary*\n\nII.\n\n**Oren Pask** on rest:\n\n“First *rest*.\n\nThen\u{2060} walk.”\n\n*Source:* [*The Bench Letters*](https://example.com/b)---\n";
        let (qs, skipped) = extract_quotes(note).unwrap();
        assert_eq!((qs.len(), skipped), (2, 0));
        assert_eq!(qs[0].who, "Ilse Varn");
        assert_eq!(qs[0].text, "Paint slowly, see twice, keep one line.");
        assert_eq!(qs[0].source.as_deref(), Some("Studio Diary"));
        assert_eq!(qs[1].who, "Oren Pask");
        assert_eq!(
            qs[1].text, "First rest.\nThen walk.",
            "paragraph break kept"
        );
        assert_eq!(qs[1].source.as_deref(), Some("The Bench Letters"));
        for q in &qs {
            for f in [
                q.text.as_str(),
                q.who.as_str(),
                q.source.as_deref().unwrap(),
            ] {
                assert!(
                    !f.contains(['*', '[', ']', '(', '\u{200B}', '\u{2060}']),
                    "{f:?}"
                );
            }
        }
    }

    #[test]
    fn daily_walker_keeps_dated_dirs_under_the_root_newest_first() {
        let v = tmp("daily-walk");
        for d in 1..=5 {
            put(
                &v,
                &format!("daily/day/2026-01-0{d}/3-2-1 N.md"),
                &note_of(&format!("D{d}"), &format!("d{d}")),
            );
        }
        put(
            &v,
            "daily/day/zzz-notes/3-2-1 N.md",
            &note_of("X", "not a day"),
        );
        put(
            &v,
            "daily/day/2026-02-30/3-2-1 N.md",
            &note_of("Y", "no such day"),
        );
        let mut scan = QuoteScan::default();
        let caps = WalkCaps {
            day_dirs: 3,
            ..CAPS
        };
        let got = daily_notes(&v, caps, &mut scan);
        let dates: Vec<&str> = got.iter().map(|n| n.date.as_str()).collect();
        assert_eq!(dates, ["2026-01-05", "2026-01-04", "2026-01-03"]);
        #[cfg(unix)]
        {
            let outside = tmp("daily-walk-outside");
            put(&outside, "3-2-1 O.md", &note_of("Out", "outside day"));
            std::os::unix::fs::symlink(&outside, v.join("daily/day/2026-03-01")).unwrap();
            let whos: Vec<String> = vault_quotes(&v).quotes.into_iter().map(|q| q.who).collect();
            assert_eq!(whos, ["D5", "D4", "D3", "D2", "D1"]);
        }
    }

    /// Read-only measurement against the live vault (WP-4 gate 3).
    #[test]
    #[ignore = "needs DATAPAD_LIVE_VAULT=<vault>"]
    fn live_vault_quote_count() {
        let vault = std::env::var_os("DATAPAD_LIVE_VAULT")
            .filter(|v| !v.is_empty())
            .expect("DATAPAD_LIVE_VAULT");
        let s = vault_quotes(Path::new(&vault));
        assert!(!s.quotes.is_empty(), "no quotes in the vault");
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
