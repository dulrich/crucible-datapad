//! Which pictures belong into the book, and where.

use super::{Facts, LeftPicture, Line};
use crate::{Document, Picture};

/// The exporter drops pictures with a side this short as rules.
pub(crate) const RULE_PX: u32 = 4;
/// The same picture at the same place on this many pages is part of the page design.
const DECORATION_PAGES: usize = 3;
/// Share of page 1 a cover picture fills.
const COVER_SHARE: f32 = 0.5;

/// A picture to place: its top edge and the image.
pub(super) type Placed = (f32, usize);

fn same_place(a: &Picture, b: &Picture) -> bool {
    a.image == b.image && (a.x0 - b.x0).abs() < 2.0 && (a.y0 - b.y0).abs() < 2.0
}

pub(super) fn place(
    doc: &Document,
    pages: &[Vec<Line>],
    facts: &mut Facts,
) -> (Option<usize>, Vec<Vec<Placed>>) {
    let cover = doc.pages.first().and_then(|p| {
        p.pictures.iter().find_map(|c| {
            let w = c.x1.min(p.width) - c.x0.max(0.0);
            let h = c.y1.min(p.height) - c.y0.max(0.0);
            (w > 0.0 && h > 0.0 && w * h >= COVER_SHARE * p.width * p.height).then_some(c.image)
        })
    });
    let mut left = |page: usize, reason: &str, harmless: bool| {
        facts.pictures.push(LeftPicture {
            page,
            reason: reason.to_owned(),
            harmless,
        });
    };
    let mut out = Vec::new();
    for (n, p) in doc.pages.iter().enumerate() {
        for reason in &p.issues.pictures {
            left(n, reason, false);
        }
        let mut here: Vec<Placed> = Vec::new();
        for c in &p.pictures {
            let Some(image) = doc.images.get(c.image) else {
                continue;
            };
            let repeats = doc
                .pages
                .iter()
                .filter(|q| q.pictures.iter().any(|o| same_place(o, c)))
                .count();
            let on_it = pages.get(n).map_or(0, |lines| {
                lines
                    .iter()
                    .filter(|l| {
                        l.y > c.y0 && l.y < c.y1 && l.x0 >= c.x0 - 2.0 && l.x1 <= c.x1 + 2.0
                    })
                    .count()
            });
            if image.width <= RULE_PX || image.height <= RULE_PX {
                left(n, "a rule, 4 pixels or less on one side", true);
            } else if n == 0 && Some(c.image) == cover {
                // Shown as the cover.
            } else if repeats >= DECORATION_PAGES {
                left(
                    n,
                    &format!("page decoration, at the same place on {repeats} pages"),
                    true,
                );
            } else if repeats > 1 && on_it > 2 {
                left(n, "background behind text, on more than one page", true);
            } else {
                here.push((c.y0, c.image));
            }
        }
        here.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.push(here);
    }
    (cover, out)
}
