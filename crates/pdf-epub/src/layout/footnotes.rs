//! Notes at the foot of a page.

use super::blocks::{append, new_block};
use super::hyphens::Hyphens;
use super::{ends_sentence, Blk, Facts, Kind, Learned, Line, Moved, Piece};

/// Type this much smaller than the text at the foot of a page is a note even without a mark;
/// block quotes are larger.
const NOTE_SIZE: f32 = 0.86;
/// With a mark in front, slightly larger type is a note as well.
const MARKED_SIZE: f32 = 0.92;
/// Notes stand below this share of the page.
const LOWEST_TOP: f32 = 0.4;

#[derive(Default)]
pub(super) struct FootNotes {
    /// [`Piece::note`] indexes this.
    pub notes: Vec<Vec<Blk>>,
    /// Page of the last line of the last note.
    last_page: Option<usize>,
    /// Notes without a mark in the text, waiting for the end of the paragraph.
    pending: Vec<Blk>,
}

fn symbol(c: char) -> Option<char> {
    match c {
        '*' | '∗' => Some('*'),
        '†' | '‡' | '§' => Some(c),
        _ => None,
    }
}

/// The mark a note starts with: one or more symbols, or a number. A bare number may also be
/// the text of a run-on line, so it counts only on the `first` line of the foot.
fn mark(pieces: &[Piece], first_line: bool) -> Option<String> {
    let first = pieces.first()?;
    let text: String = pieces.iter().map(|p| p.text.as_str()).collect();
    let symbols: String = text.chars().map_while(symbol).collect();
    if !symbols.is_empty() {
        return Some(symbols);
    }
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    let after = text.get(digits.len()..)?;
    let set_off = after.starts_with(['.', ')'])
        || (first_line && after.starts_with(' '))
        || (first.sup && first.text.trim() == digits);
    (!digits.is_empty() && digits.len() <= 3 && set_off).then_some(digits)
}

/// Takes the notes off the foot of a page.
pub(super) fn take(lines: &mut Vec<Line>, learned: &Learned, height: f32) -> Vec<Line> {
    let limit = MARKED_SIZE * learned.body;
    let Some(text_end) = lines
        .iter()
        .filter(|l| l.size > limit)
        .map(|l| l.y)
        .max_by(f32::total_cmp)
    else {
        return Vec::new();
    };
    let below = |l: &Line| l.y > text_end + 1.0;
    let Some(first) = lines.iter().find(|l| below(l)) else {
        return Vec::new();
    };
    let small = lines
        .iter()
        .filter(|l| below(l))
        .all(|l| l.size <= NOTE_SIZE * learned.body);
    let marked = mark(&first.pieces, true).is_some()
        && first
            .pieces
            .first()
            .is_some_and(|p| p.sup || p.text.starts_with(|c| symbol(c).is_some()));
    if first.y < LOWEST_TOP * height || !(small || marked) {
        return Vec::new();
    }
    let (foot, rest) = std::mem::take(lines).into_iter().partition(below);
    *lines = rest;
    foot
}

/// Finds the mark in the text blocks of the page and turns it into a link to note `id`.
fn link(out: &mut [Blk], page: usize, mark: &str, id: usize) -> bool {
    let on_page = out.iter().rposition(|b| b.last < page).map_or(0, |i| i + 1);
    let numeric = mark.starts_with(|c: char| c.is_ascii_digit());
    for b in &mut out[on_page..] {
        for i in 0..b.pieces.len() {
            let p = &b.pieces[i];
            if p.note.is_some() {
                continue;
            }
            let at = if numeric {
                (p.sup && p.text.trim() == mark)
                    .then(|| (p.text.find(mark).unwrap_or(0), mark.len()))
            } else {
                let plain = p.text.replace('∗', "*");
                // `plain` differs in length only when the mark is an asterisk operator.
                (plain.len() == p.text.len())
                    .then(|| plain.find(mark))
                    .flatten()
                    .or_else(|| (plain.trim() == mark).then_some(0))
                    .filter(|&at| i > 0 || at > 0)
                    .map(|at| {
                        (
                            at,
                            if plain.len() == p.text.len() {
                                mark.len()
                            } else {
                                p.text.len()
                            },
                        )
                    })
            };
            let Some((at, len)) = at else {
                continue;
            };
            let p = b.pieces.remove(i);
            let part = |s: Option<&str>| Piece {
                text: s.unwrap_or("").to_owned(),
                ..p.clone()
            };
            let mut reference = part(p.text.get(at..at + len));
            (reference.sup, reference.note) = (true, Some(id));
            let parts = [
                part(p.text.get(..at)),
                reference,
                part(p.text.get(at + len..)),
            ];
            b.pieces
                .splice(i..i, parts.into_iter().filter(|p| !p.text.is_empty()));
            return true;
        }
    }
    false
}

impl FootNotes {
    /// Puts waiting notes at `at`, where a new block begins.
    pub fn flush(&mut self, out: &mut Vec<Blk>, at: usize) {
        out.splice(at..at, self.pending.drain(..));
    }

    pub fn place(
        &mut self,
        lines: Vec<Line>,
        out: &mut [Blk],
        page: usize,
        hyphens: &mut Hyphens,
        facts: &mut Facts,
    ) {
        let left = lines.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
        let mut blocks: Vec<Blk> = Vec::new();
        for l in &lines {
            let indented = l.x0 > left + 0.6 * l.size;
            match blocks.last_mut() {
                Some(b) if !indented && mark(&l.pieces, false).is_none() => append(b, l, hyphens),
                Some(b)
                    if indented
                        && (b.x0 - l.x0).abs() < 1.0
                        && !b.short
                        && mark(&l.pieces, false).is_none() =>
                {
                    append(b, l, hyphens)
                }
                _ => blocks.push(new_block(l, Kind::Paragraph)),
            }
        }
        let mut current = self
            .notes
            .len()
            .checked_sub(1)
            .filter(|_| page > 0 && self.last_page == Some(page - 1));
        for (i, b) in blocks.into_iter().enumerate() {
            facts.moved.push(Moved {
                first: b.first,
                last: b.last,
                text: b.text(),
            });
            let id = self.notes.len();
            let found = mark(&b.pieces, i == 0);
            if found.as_ref().is_some_and(|m| link(out, page, m, id)) {
                self.notes.push(vec![b]);
                current = Some(id);
                continue;
            }
            match current.and_then(|c| self.notes.get_mut(c)) {
                Some(note) if found.is_none() => {
                    let open = note.last().is_some_and(|l| !ends_sentence(&l.text()));
                    match note.last_mut() {
                        Some(l) if i == 0 && open => join(l, b, hyphens),
                        _ => note.push(b),
                    }
                }
                _ => {
                    facts.note_problems.push(format!(
                        "page {}: a note at the foot has no mark in the text and stands after its paragraph: “{}”",
                        page + 1,
                        super::excerpt(&b.text(), 50)
                    ));
                    self.pending.push(b);
                    current = None;
                }
            }
        }
        if current.is_some() && !lines.is_empty() {
            self.last_page = Some(page);
        }
    }
}

/// Joins the rest of a note from the next page.
fn join(a: &mut Blk, b: Blk, hyphens: &mut Hyphens) {
    let line = Line {
        page: b.last,
        x0: b.x0,
        x1: b.x0,
        y: 0.0,
        size: b.size,
        font: 0,
        text: b.text(),
        pieces: b.pieces,
    };
    append(a, &line, hyphens);
}
