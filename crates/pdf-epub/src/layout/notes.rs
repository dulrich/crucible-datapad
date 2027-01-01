//! Notes collected at the end of the book: groups, and their chapters.

use super::sections::{is_notes, Start};
use super::{excerpt, norm, Blk, Facts, Kind, Moved, Removed, Why};
use std::collections::BTreeMap;

/// A chapter before it becomes part of the book.
pub(super) struct Part {
    /// Index of the planned start; `None` for the text before the first one.
    pub start: Option<usize>,
    pub blocks: Vec<Blk>,
    /// Notes by printed number, once references and notes match one to one.
    pub linked: BTreeMap<u32, Vec<Blk>>,
}

#[derive(Default)]
struct Group {
    head: Vec<Blk>,
    /// In printed order; numbers may be wrong in a damaged group.
    notes: Vec<(u32, Vec<Blk>)>,
}

/// A group: index of its notes section, index in the section.
type Slot = (usize, usize);

/// Bigrams two titles must share to belong together.
const SAME_TITLE: f32 = 0.6;

fn note_number(b: &Blk) -> Option<u32> {
    let text = b.text();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let rest = text.get(digits..)?;
    let raised = b.pieces.first().is_some_and(|p| p.sup);
    (digits > 0 && digits <= 3 && (raised || rest.starts_with(['.', ' ', ')'])))
        .then(|| text.get(..digits)?.parse().ok())?
}

/// Splits the blocks of a notes section; returns what belongs to no note, too.
fn groups(blocks: Vec<Blk>) -> (Vec<Blk>, Vec<Group>) {
    let mut before = Vec::new();
    let mut out: Vec<Group> = Vec::new();
    let mut head: Vec<Blk> = Vec::new();
    // Under group titles a second "1." is a list inside a note.
    let titled = blocks.iter().any(Blk::is_heading);
    for b in blocks {
        let n = note_number(&b).filter(|_| b.is_text());
        let last = out.last().and_then(|g| g.notes.last()).map(|n| n.0);
        match n {
            Some(n) if !head.is_empty() || (n == 1 && !titled) || last.is_none() => {
                out.push(Group {
                    head: std::mem::take(&mut head),
                    notes: vec![(n, vec![b])],
                });
            }
            Some(n) if last.is_some_and(|l| n == l + 1) => {
                if let Some(g) = out.last_mut() {
                    g.notes.push((n, vec![b]));
                }
            }
            // The writer takes no picture in a note, so it stays in the notes chapter.
            _ if matches!(b.kind, Kind::Image(_)) => before.push(b),
            _ if b.is_heading() => head.push(b),
            _ if !head.is_empty() => head.push(b),
            _ => match out.last_mut().and_then(|g| g.notes.last_mut()) {
                Some((_, note)) => note.push(b),
                None => before.push(b),
            },
        }
    }
    match out.last_mut().and_then(|g| g.notes.last_mut()) {
        Some((_, note)) => note.extend(head),
        None => before.extend(head),
    }
    (before, out)
}

fn likeness(a: &str, b: &str) -> f32 {
    let pairs = |s: &str| {
        let c: Vec<char> = norm(s).chars().collect();
        let mut v: Vec<(char, char)> = c.windows(2).map(|w| (w[0], w[1])).collect();
        v.sort_unstable();
        v
    };
    let (a, b) = (pairs(a), pairs(b));
    let (mut i, mut j, mut same) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Equal => {
                same += 1;
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    2.0 * same as f32 / (a.len() + b.len()).max(1) as f32
}

/// Numbers in superscript that no foot note has claimed, each with its place.
fn references(blocks: &[Blk]) -> Vec<u32> {
    blocks
        .iter()
        .flat_map(|b| &b.pieces)
        .filter(|p| p.sup && p.note.is_none())
        .filter_map(|p| p.text.trim().parse().ok())
        .collect()
}

fn list(n: &[u32]) -> String {
    let mut v: Vec<String> = n.iter().take(12).map(u32::to_string).collect();
    if n.len() > v.len() {
        v.push(format!("and {} more", n.len() - v.len()));
    }
    v.join(", ")
}

/// Describes why references and notes do not match; `None` when they do.
fn mismatch(refs: &[u32], notes: &[u32]) -> Option<String> {
    let lacking = |a: &[u32], b: &[u32]| {
        a.iter()
            .filter(|n| !b.contains(n))
            .copied()
            .collect::<Vec<_>>()
    };
    let mut twice: Vec<u32> = Vec::new();
    for v in [refs, notes] {
        twice.extend(
            v.iter()
                .enumerate()
                .filter(|(i, n)| v[..*i].contains(n))
                .map(|(_, n)| *n),
        );
    }
    let parts: Vec<String> = [
        ("references without a note", lacking(refs, notes)),
        ("notes without a reference", lacking(notes, refs)),
        ("numbers used twice", twice),
    ]
    .iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(what, v)| format!("{what}: {}", list(v)))
    .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn text_of(blocks: &[Blk]) -> String {
    blocks.iter().map(Blk::text).collect::<Vec<_>>().join(" ")
}

fn title_of<'s>(part: &Part, starts: &'s [Start]) -> &'s str {
    part.start
        .and_then(|i| starts.get(i))
        .map_or("the text before the first chapter", |s| s.title.as_str())
}

/// Gives every chapter its notes where references and notes match one to one.
pub(super) fn attach(parts: &mut Vec<Part>, starts: &[Start], facts: &mut Facts) {
    let is_section = |p: &Part| p.start.is_some_and(|i| is_notes(&starts[i].title));
    let mut sections: Vec<(usize, Vec<Blk>, Vec<Option<Group>>)> = Vec::new();
    for (i, p) in parts.iter_mut().enumerate() {
        if is_section(p) {
            let (before, g) = groups(std::mem::take(&mut p.blocks));
            sections.push((i, before, g.into_iter().map(Some).collect()));
        }
    }
    let refs: Vec<(usize, Vec<u32>)> = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| !is_section(p))
        .map(|(i, p)| (i, references(&p.blocks)))
        .filter(|(_, r)| !r.is_empty())
        .collect();
    let mut problems = Vec::new();
    // Titles first, so that a chapter without notes does not shift the others.
    let mut pairs: Vec<(usize, Vec<u32>, Option<Slot>)> = Vec::new();
    let mut used: Vec<(usize, usize)> = Vec::new();
    for (i, r) in refs {
        let title = title_of(&parts[i], starts);
        let mut best: Option<(f32, (usize, usize))> = None;
        for (s, (_, _, gs)) in sections.iter().enumerate() {
            for (g, group) in gs.iter().enumerate() {
                let head = group.as_ref().map(|g| text_of(&g.head)).unwrap_or_default();
                let l = likeness(title, &head);
                if l > SAME_TITLE && !used.contains(&(s, g)) && best.is_none_or(|b| l > b.0) {
                    best = Some((l, (s, g)));
                }
            }
        }
        used.extend(best.map(|b| b.1));
        pairs.push((i, r, best.map(|b| b.1)));
    }
    let all: Vec<(usize, usize)> = sections
        .iter()
        .enumerate()
        .flat_map(|(s, x)| (0..x.2.len()).map(move |g| (s, g)))
        .collect();
    let mut by_place: Vec<Slot> = Vec::new();
    for p in pairs.iter_mut().filter(|p| p.2.is_none()) {
        p.2 = all.iter().find(|a| !used.contains(a)).copied();
        used.extend(p.2);
        by_place.extend(p.2);
    }
    let mut unlinked: Vec<Slot> = Vec::new();
    for (i, refs, at) in pairs {
        let title = title_of(&parts[i], starts).to_owned();
        let Some((s, g)) = at else {
            problems.push(format!(
                "“{title}”: {} superscript numbers, and no notes for them: {}",
                refs.len(),
                list(&refs)
            ));
            continue;
        };
        let slot = &mut sections[s].2[g];
        let Some(group) = slot.take() else {
            continue;
        };
        let numbers: Vec<u32> = group.notes.iter().map(|n| n.0).collect();
        if let Some(why) = mismatch(&refs, &numbers) {
            problems.push(format!(
                "“{title}”: its notes are not linked and stay in their own chapter ({why})"
            ));
            *slot = Some(group);
            unlinked.push((s, g));
            continue;
        }
        if by_place.contains(&(s, g)) && !group.head.is_empty() {
            problems.push(format!(
                "“{title}”: its notes stand under “{}” and were matched by order and number only",
                excerpt(&text_of(&group.head), 60)
            ));
        }
        for (_, note) in &group.notes {
            for b in note {
                facts.moved.push(Moved {
                    first: b.first,
                    last: b.last,
                    text: b.text(),
                });
            }
        }
        for h in &group.head {
            facts.removed.push(Removed {
                page: h.first,
                text: h.text(),
                why: Why::NotesTitle,
            });
        }
        parts[i].linked = group.notes.into_iter().collect();
    }
    let mut empty = Vec::new();
    for (s, (i, before, groups)) in sections.into_iter().enumerate() {
        let mut blocks = before;
        for (at, g) in groups.into_iter().enumerate() {
            let Some(g) = g else {
                continue;
            };
            let n = g.notes.len();
            if !unlinked.contains(&(s, at)) {
                let head = excerpt(&text_of(&g.head), 60);
                problems.push(format!(
                    "{n} notes under “{head}” belong to no chapter with references"
                ));
            }
            blocks.extend(g.head);
            blocks.extend(g.notes.into_iter().flat_map(|n| n.1));
        }
        // Its title is a heading above nothing once all notes have moved.
        if blocks
            .iter()
            .all(|b| matches!(b.kind, Kind::Heading { .. }))
        {
            for b in &blocks {
                facts.removed.push(Removed {
                    page: b.first,
                    text: b.text(),
                    why: Why::NotesTitle,
                });
            }
            empty.push(i);
        }
        parts[i].blocks = blocks;
    }
    let mut i = 0;
    parts.retain(|_| {
        i += 1;
        !empty.contains(&(i - 1))
    });
    facts.note_problems.extend(problems);
}
