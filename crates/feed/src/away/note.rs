//! The note parser for quote sets: a note's sections, their roman-numeral entries and
//! paragraphs, the per-quote size caps, and on top of them the 3-2-1 "ideas"
//! (`## 3 IDEAS FROM ME`) and "question" (`## 1 QUESTION FOR YOU`) sections.
//!
//! Each section is found on its own (case-insensitive heading), independent of the others, so a
//! note with a malformed quotes section still yields its ideas and question.

use crate::markdown::{clean_inline, normalise_chars};
use feeds::models::{Quote, SET_321_IDEAS, SET_321_QUESTIONS};

/// Per-quote size caps: they make the served window bounded.
pub const MAX_QUOTE_TEXT_BYTES: usize = 4096;
pub const MAX_QUOTE_FIELD_BYTES: usize = 512;

/// The newsletter author: every idea, and a question without a named source.
pub const NEWSLETTER_AUTHOR: &str = "James Clear";

/// Parsed quotes, and the count of entries that gave none.
pub type Found = (Vec<Quote>, usize);

pub(super) fn within_caps(q: &Quote) -> bool {
    q.text.len() <= MAX_QUOTE_TEXT_BYTES
        && q.who.len() <= MAX_QUOTE_FIELD_BYTES
        && q.source
            .as_ref()
            .is_none_or(|s| s.len() <= MAX_QUOTE_FIELD_BYTES)
}

/// The parsed entries that are quotes within the size caps, and the count of the others.
pub(super) fn usable(parsed: impl Iterator<Item = Option<Quote>>) -> Found {
    let (mut quotes, mut skipped) = (Vec::new(), 0);
    for q in parsed {
        match q.filter(within_caps) {
            Some(q) => quotes.push(q),
            None => skipped += 1,
        }
    }
    (quotes, skipped)
}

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

/// The lines of the `heading` section (matched case-insensitively, trailing space ignored), up to
/// the next `## ` heading or `%%` comment. `None` without the section.
pub(super) fn section<'a>(note: &'a str, heading: &str) -> Option<Vec<&'a str>> {
    let mut lines = note
        .lines()
        .skip_while(|l| !l.trim_end().eq_ignore_ascii_case(heading));
    lines.next()?;
    // a `%%` line starts a vault comment block (enrichment markers, removed chrome)
    Some(
        lines
            .take_while(|l| !l.starts_with("## ") && !l.starts_with("%%"))
            .collect(),
    )
}

/// A section's lines split at its roman numerals, a numeral with text on its line
/// (`II. Author **Name** on …`) included; lines before the first numeral belong to no entry.
pub(super) fn entries<'a>(section: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    for &l in section {
        let t = l.trim();
        if roman(t) {
            out.push(Vec::new());
        } else if let Some((_, rest)) = t.split_once(' ').filter(|(head, _)| roman(head)) {
            out.push(vec![rest]);
        } else if let Some(e) = out.last_mut() {
            e.push(l);
        }
    }
    out
}

/// Blank-line separated paragraphs, each its trimmed lines.
pub(super) fn paragraphs<'a>(lines: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut out: Vec<Vec<&str>> = Vec::new();
    let mut cur = Vec::new();
    for l in lines.iter().map(|l| l.trim()) {
        if l.is_empty() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(l);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Paragraph lines joined by `\n` (a glued or lone `---` rule dropped), one outer pair of curly
/// or straight quotes dropped, then cleaned.
fn body_text(paras: &[Vec<&str>]) -> String {
    let joined = paras
        .iter()
        .flat_map(|p| p.iter().copied())
        .map(|l| l.trim_end_matches("---").trim_end())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let inner = joined
        .strip_prefix('“')
        .and_then(|s| s.strip_suffix('”'))
        .or_else(|| joined.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(&joined);
    clean_field(inner)
}

/// Ideas in a note's `## 3 IDEAS FROM ME` section: one per roman-numeral entry (paragraphs and
/// list lines kept as lines), by [`NEWSLETTER_AUTHOR`], plus the count of empty or
/// oversize entries.
pub fn extract_ideas(note: &str) -> Option<Found> {
    let section = section(note, "## 3 IDEAS FROM ME")?;
    let ideas = entries(&section)
        .into_iter()
        .map(|e| by_author(body_text(&paragraphs(&e)), None, SET_321_IDEAS));
    Some(usable(ideas))
}

/// `text` by `who`, else by [`NEWSLETTER_AUTHOR`]; `None` when it is empty.
fn by_author(text: String, who: Option<String>, set: &str) -> Option<Quote> {
    (!text.is_empty()).then(|| Quote {
        text,
        who: who.unwrap_or_else(|| NEWSLETTER_AUTHOR.into()),
        source: None,
        set: set.into(),
    })
}

/// A sign-off line: the newsletter's closing ("Until next week,", the signature, "p.s.").
fn sign_off(line: &str) -> bool {
    let l = line.trim().trim_start_matches(['*', '_']).to_lowercase();
    [
        "until next",
        "james clear",
        "p.s.",
        "ps.",
        "---",
        "author of",
        "peace,",
    ]
    .iter()
    .any(|s| l.starts_with(s))
}

/// The person a lead-in line names: a bold name, else the first link text, else the capitalized
/// name after the last " from " (role words before it, or a comma-separated role, skipped).
fn lead_in_author(raw: &str) -> Option<String> {
    let tidy = |s: &str| {
        let s = clean_field(s);
        let s = s.trim().trim_end_matches([',', ':', ';', '.']).trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    if let Some(name) = raw
        .split_once("**")
        .and_then(|(_, r)| r.split_once("**"))
        .and_then(|(n, _)| tidy(n))
    {
        return Some(name);
    }
    let capital = |w: &&str| w.starts_with(|c: char| c.is_uppercase());
    // the capitalized run in `seg`, role words before it skipped
    let name_in = |seg: &str| {
        let name: Vec<&str> = seg
            .split_whitespace()
            .skip_while(|w| !capital(w))
            .take_while(capital)
            .collect();
        tidy(&name.join(" "))
    };
    let cleaned = clean_field(raw);
    let cleaned = cleaned.trim_end_matches([':', ' ']);
    // "… from [The Strategy Deck](…) by Seth Godin": the author, not the work
    if let Some(name) = cleaned
        .rsplit_once(" by ")
        .map(|(_, r)| r.split([',', ':']).next().unwrap_or(""))
        .filter(|r| !r.is_empty() && r.split_whitespace().all(|w| capital(&w)))
        .and_then(name_in)
    {
        return Some(name);
    }
    // a link names a person only when every word of its text is capitalized
    if let Some(name) = raw
        .split_once('[')
        .and_then(|(_, r)| r.split_once("]("))
        .map(|(n, _)| clean_field(n))
        .filter(|n| n.split_whitespace().all(|w| capital(&w)))
        .and_then(|n| tidy(&n))
    {
        return Some(name);
    }
    let after = cleaned.rsplit_once(" from ")?.1;
    after.split([',', ':']).find_map(name_in)
}

/// True when a paragraph introduces the question rather than asking it: it ends with `:`, `…` or
/// `...`, or it asks nothing while a later paragraph does.
fn is_lead_in(p: &[&str], rest: &[Vec<&str>]) -> bool {
    let last = p.last().map_or("", |l| l.trim_end_matches(['*', '_', ' ']));
    let asks = |p: &[&str]| p.iter().any(|l| l.contains('?'));
    last.ends_with(':')
        || last.ends_with('…')
        || last.ends_with("...")
        || (!asks(p) && rest.iter().any(|r| asks(r)))
}

/// The question in a note's `## 1 QUESTION FOR YOU` section. A leading lead-in paragraph and the
/// sign-off (and everything after it) are not part of the text; `who` is the author the lead-in
/// names when it ends with `:`, else [`NEWSLETTER_AUTHOR`]. The count is 1 when the section has
/// no question text, or one over the size caps.
pub fn extract_question(note: &str) -> Option<Found> {
    let section = section(note, "## 1 QUESTION FOR YOU")?;
    let body: Vec<&str> = section
        .into_iter()
        .take_while(|l| !sign_off(l))
        .filter(|l| !roman(l.trim()))
        .collect();
    let mut paras = paragraphs(&body);
    let mut who = None;
    if paras.len() >= 2 && is_lead_in(&paras[0], &paras[1..]) {
        let lead = paras.remove(0);
        if lead
            .last()
            .is_some_and(|l| l.trim_end_matches(['*', '_', ' ']).ends_with(':'))
        {
            who = lead_in_author(&lead.join(" "));
        }
    }
    let question = by_author(body_text(&paras), who, SET_321_QUESTIONS);
    Some(usable(std::iter::once(question)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ideas_paragraphs_lists_and_case_insensitive_heading() {
        let note = "## 3 Ideas From Me\n\nI.\n\n“Talent is a gift.\n\nEffort is a choice.”\n\nII.\n\nThree rules:\n\n- *Start* small\n- Stay [steady](https://x.y)\n\nIII.\n\n\n## 2 QUOTES FROM OTHERS\n\nbroken\n";
        let (ideas, skipped) = extract_ideas(note).unwrap();
        assert_eq!(skipped, 1, "the empty entry");
        let texts: Vec<&str> = ideas.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "Talent is a gift.\nEffort is a choice.",
                "Three rules:\n- Start small\n- Stay steady"
            ]
        );
        assert!(ideas
            .iter()
            .all(|q| q.who == NEWSLETTER_AUTHOR && q.set == SET_321_IDEAS));
        let glued = "## 3 IDEAS FROM ME\n\nI.\n\n“Patterns, not plans.”\n---\n%% cv-enrich %%\n> [!removed]-\n";
        assert_eq!(
            extract_ideas(glued).unwrap().0[0].text,
            "Patterns, not plans."
        );
        assert_eq!(extract_ideas("## 2 QUOTES FROM OTHERS\n"), None);
    }

    #[test]
    fn idea_with_its_numeral_on_the_text_line_is_its_own_idea() {
        let note = "## 3 IDEAS FROM ME\n\nI.\n\n“One.”\n\n\u{200B}II. “Two,\n\nin two parts.”\n\nIII. Three.\n";
        let (ideas, skipped) = extract_ideas(note).unwrap();
        let texts: Vec<&str> = ideas.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(texts, ["One.", "Two,\nin two parts.", "Three."]);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn question_with_named_lead_in_and_sign_off() {
        let note = "## 1 QUESTION FOR YOU\n\nHere’s one from the writer, [Isabel Unraveled](https://x.com/iu):\n\n“What would this look like if it were easy?”\n\nUntil next week,\n\nJames Clear  \n*Author of* [*Atomic Habits*](https://x.y)\n\np.s. Something else?\n";
        let (q, skipped) = extract_question(note).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(q[0].text, "What would this look like if it were easy?");
        assert_eq!(q[0].who, "Isabel Unraveled");
        assert_eq!(q[0].set, SET_321_QUESTIONS);
        for (lead, who) in [
            (
                "A simple practice from priest and writer **Richard Rohr:**",
                "Richard Rohr",
            ),
            (
                "A question from writer Elizabeth Gilbert:",
                "Elizabeth Gilbert",
            ),
            (
                "A question from venture capitalist and coach, Jerry Colonna:",
                "Jerry Colonna",
            ),
            (
                "A question from Paul Allen, the co-founder of Microsoft:",
                "Paul Allen",
            ),
            (
                "A question from [The Strategy Deck](https://x.y) by Seth Godin:",
                "Seth Godin",
            ),
            (
                "A question inspired by [The Simple Path to Wealth](https://x.y):",
                NEWSLETTER_AUTHOR,
            ),
            (
                "This comes from a reader named Mac, who shared [this story](https://x.y) with me:",
                "Mac",
            ),
            (
                "Here’s a simple question with wide implications:",
                NEWSLETTER_AUTHOR,
            ),
        ] {
            let n = format!("## 1 Question For You\n\n{lead}\n\nWhy not?\n");
            let (q, _) = extract_question(&n).unwrap();
            assert_eq!(
                (q[0].who.as_str(), q[0].text.as_str()),
                (who, "Why not?"),
                "{lead}"
            );
        }
    }

    #[test]
    fn question_without_lead_in_and_ponder_lead_in() {
        let plain =
            "## 1 QUESTION FOR YOU\n\nWhat should you do more of? What less?\n\nUntil next week,\n";
        let (q, _) = extract_question(plain).unwrap();
        assert_eq!(
            (q[0].text.as_str(), q[0].who.as_str()),
            ("What should you do more of? What less?", NEWSLETTER_AUTHOR)
        );
        let ponder = "## 1 QUESTION FOR YOU\n\nHere’s a question from the archive to ponder this week…\n\nCan my habits carry me?\n";
        let (q, _) = extract_question(ponder).unwrap();
        assert_eq!(
            (q[0].text.as_str(), q[0].who.as_str()),
            ("Can my habits carry me?", NEWSLETTER_AUTHOR),
            "an ellipsis lead-in names nobody"
        );
        assert_eq!(
            extract_question("## 1 QUESTION FOR YOU\n\nUntil next week,\n"),
            Some((Vec::new(), 1))
        );
        assert_eq!(extract_question("# none\n"), None);
    }
}
