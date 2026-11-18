//! Region derivation from a busy grid, and the model prompt and reply handling around it.

use super::*;

/// Grid size `(columns, rows)`: portrait 6x8, landscape 8x6.
pub fn grid_for(o: Orientation) -> (usize, usize) {
    match o {
        Orientation::Portrait => (6, 8),
        Orientation::Landscape => (8, 6),
    }
}

/// Greedy up to three non-overlapping largest free rectangles of grid cells: never the bottom
/// row, at least half the columns wide, 50/1000 margin, weights 3, 2, 1. `busy[r][c]` marks a
/// cell holding the subject. First found wins a tie (strictly greater area replaces).
pub fn derive_regions(busy: &[Vec<bool>], nc: usize, nr: usize) -> Vec<Region> {
    let last_row = nr - 1;
    let mut used = vec![vec![false; nc]; nr];
    let mut out = Vec::new();
    for k in 0..3u8 {
        let mut best: Option<(usize, usize, usize, usize, usize)> = None;
        for r0 in 0..last_row {
            for c0 in 0..nc {
                for r1 in r0..last_row {
                    for c1 in c0..nc {
                        let free = (r0..=r1).all(|r| (c0..=c1).all(|c| !busy[r][c] && !used[r][c]));
                        if !free {
                            continue;
                        }
                        let (wc, hc) = (c1 - c0 + 1, r1 - r0 + 1);
                        if (wc as f64) / (nc as f64) < 0.5 {
                            continue;
                        }
                        let area = wc * hc;
                        if best.is_none_or(|b| area > b.4) {
                            best = Some((r0, c0, r1, c1, area));
                        }
                    }
                }
            }
        }
        let Some((r0, c0, r1, c1, _)) = best else {
            break;
        };
        for row in used.iter_mut().take(r1 + 1).skip(r0) {
            for cell in row.iter_mut().take(c1 + 1).skip(c0) {
                *cell = true;
            }
        }
        let at = |n: usize, d: usize| ((n * 1000) as f64 / d as f64).round() as u16;
        let m = 50u16;
        out.push(Region {
            x0: m.max(at(c0, nc)),
            y0: m.max(at(r0, nr)),
            x1: (1000 - m).min(at(c1 + 1, nc)),
            y1: (1000 - m).min(at(r1 + 1, nr)),
            weight: 3 - k,
        });
    }
    out
}

/// A busy grid from cell names like `C5`; unknown names are ignored. Also the names accepted.
fn busy_grid(names: &[&str], nc: usize, nr: usize) -> (Vec<Vec<bool>>, Vec<String>) {
    let mut g = vec![vec![false; nc]; nr];
    let mut known = Vec::new();
    for n in names {
        let Some(c) = n
            .bytes()
            .next()
            .and_then(|l| COLS[..nc].iter().position(|x| *x == l))
        else {
            continue;
        };
        let Some(r) = n
            .get(1..)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|r| (1..=nr).contains(r))
        else {
            continue;
        };
        g[r - 1][c] = true;
        known.push((*n).to_string());
    }
    (g, known)
}

pub(super) fn prompt(nc: usize, nr: usize) -> String {
    let last = COLS[nc - 1] as char;
    r#"This greyscale wallpaper is shown on an e-ink reader. A red grid divides it into {NC} columns (A-{LAST}) and {NR} rows (1-{NR}); each cell is labelled in its top-left corner.

A quote in a white box may later be placed over the image. List every cell that contains any part of a POINT OF INTEREST: the main subject, people, animals, faces and eyes, the focal point, a key object (moon, sun, building), or existing text or lettering. Include a cell if even a small part of such a thing is in it.

Background texture is NOT a point of interest and may be covered: sky, swirls, stars, grain, foliage, waves, water, fog, ground, patterns, plain areas. Most images have a subject and a background; only the subject's cells are busy.

Answer with JSON only:
{"subject": "<few words>", "busy": ["A1", "B2"], "quotiness": "low|normal|high"}
quotiness: "high" if large calm areas exist, "normal" if some usable calm area, "low" if a quote would mostly fight the art."#
        .replace("{NC}", &nc.to_string())
        .replace("{NR}", &nr.to_string())
        .replace("{LAST}", &last.to_string())
}

/// The outermost `{...}` of a model reply (first `{` to last `}`).
fn extract_json(text: &str) -> Option<&str> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    (a < b).then(|| &text[a..=b])
}

/// Parses the model's text reply into the page's proposal.
pub fn interpret_reply(content: &str, o: Orientation) -> Result<Value, String> {
    let (nc, nr) = grid_for(o);
    let v: Value = extract_json(content)
        .and_then(|j| serde_json::from_str(j).ok())
        .ok_or("model reply was not JSON")?;
    let names: Vec<&str> = v["busy"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let (grid, known) = busy_grid(&names, nc, nr);
    let quotiness = match v["quotiness"].as_str() {
        Some("low") => Some(Quotiness::Low),
        Some("normal") => Some(Quotiness::Normal),
        Some("high") => Some(Quotiness::High),
        _ => None,
    };
    Ok(json!({
        "subject": v["subject"].as_str().unwrap_or(""),
        "busy": known,
        "quotiness": quotiness,
        "regions": derive_regions(&grid, nc, nr),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(file: &str, busy: &[&str], expect: &[(u16, u16, u16, u16, u8)]) {
        let o = if file.ends_with("landscape") {
            Orientation::Landscape
        } else {
            Orientation::Portrait
        };
        let (nc, nr) = grid_for(o);
        let (g, known) = busy_grid(busy, nc, nr);
        assert_eq!(known.len(), busy.len(), "{file}");
        let want: Vec<Region> = expect
            .iter()
            .map(|&(x0, y0, x1, y1, weight)| Region {
                x0,
                y0,
                x1,
                y1,
                weight,
            })
            .collect();
        assert_eq!(derive_regions(&g, nc, nr), want, "{file}");
    }

    #[test]
    fn region_derivation_matches_the_spike_fixtures() {
        fixture(
            "desert-walk-landscape",
            &["D4", "D5", "D6"],
            &[(50, 50, 950, 500, 3), (500, 500, 950, 833, 2)],
        );
        fixture(
            "desert-walk-portrait",
            &["C5", "C6", "B6"],
            &[
                (50, 50, 950, 500, 3),
                (500, 500, 950, 875, 2),
                (50, 750, 500, 875, 1),
            ],
        );
        fixture(
            "outchy-reading-time-typography-landscape",
            &["D6", "E6", "F6"],
            &[(50, 50, 950, 833, 3)],
        );
        fixture(
            "outchy-reading-time-typography-portrait",
            &[
                "A6", "A7", "A8", "B6", "B7", "B8", "C6", "C7", "C8", "D6", "D7", "D8", "E6", "E7",
                "E8", "F7", "F8",
            ],
            &[(50, 50, 950, 625, 3)],
        );
    }
}
