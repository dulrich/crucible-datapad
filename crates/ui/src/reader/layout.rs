use super::*;

/// Height of the framed placeholder drawn for an unavailable image.
pub(super) const PLACEHOLDER_H: i32 = 120;
/// Left indent of quoted blocks (callout bodies, quotes) and per list level.
pub(super) const QUOTE_INDENT: i32 = 36;
pub(super) const LEVEL_INDENT: i32 = 36;

/// An image line: the layout keeps only what drawing needs; pixels come from a lookup at draw time.
pub(super) struct Img {
    /// The block's `src` when the image was found (readable, decoded size = declared size).
    pub(super) src: Option<String>,
    /// The laid-out (decoded) size; a draw-time buffer of another size draws the placeholder.
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) alt: String,
}

/// Where a laid-out line sits in its source: block index and the half-open Unicode scalar range
/// of `Block.text` it covers (an image line is `start == end == 0`).
#[derive(Clone, Copy, Debug)]
pub(super) struct LineSrc {
    pub(super) block: u32,
    pub(super) start: u32,
    pub(super) end: u32,
}

pub(super) struct Line {
    /// Styled `(text, weight, note tag)` pieces, drawn left to right (empty for image lines). A
    /// tag above 0 is `note_ids[tag - 1]`.
    pub(super) pieces: Vec<(String, Weight, u32)>,
    /// Source range; `None` for the title and publication lines.
    pub(super) src: Option<LineSrc>,
    /// The block's base weight (bullets, and the run weight when no bold applies).
    pub(super) weight: Weight,
    pub(super) px: f32,
    pub(super) gray: u8,
    pub(super) indent: i32,
    pub(super) gap: i32,
    pub(super) h: i32,
    /// List nesting level (0..=3) when this line carries the bullet.
    pub(super) bullet: Option<u8>,
    pub(super) bar: bool,
    pub(super) img: Option<Img>,
}

/// Bullet for a list `level`: level 0 is the Inter bullet; deeper levels are an en dash and
/// two procedural squares (the trimmed font lacks the white/small bullets).
pub(super) fn draw_bullet(
    s: &mut Surface,
    f: &Fonts,
    level: u8,
    x: i32,
    y: i32,
    l: &Line,
    baseline: i32,
) {
    match level {
        0 => {
            f.draw(s, l.weight, "•", l.px, x, baseline, l.gray);
        }
        1 => {
            f.draw(s, l.weight, "–", l.px, x, baseline, l.gray);
        }
        n => {
            let c = y + l.h / 2;
            let r = Rect::new(x + 2, c - 5, 10, 10);
            if n == 2 {
                s.fill_rect(r, l.gray);
            } else {
                frame_rect(s, r, 2, l.gray);
            }
        }
    }
}

/// Text scale of each reader preset ([`READER_SIZES`] order; Medium is the base metrics).
pub(super) const PRESET_SCALE: [f32; 3] = [0.85, 1.0, 1.2];

/// Line pitch of body text (30 px type), and the gaps before a paragraph/quote/callout and a list item.
pub(super) const PITCH: i32 = 40;
pub(super) const PARA_GAP: i32 = 14;
pub(super) const LIST_GAP: i32 = 4;

/// A styled segment of a block's trimmed text: `src` is the char offset of its first char in the
/// untrimmed `text`; `tag` is a note tag (0 = none).
pub(super) struct Seg {
    pub(super) text: String,
    pub(super) w: Weight,
    pub(super) src: u32,
    pub(super) tag: u32,
}

/// Accept `ranges` the way the wire contract allows: a range that is empty, inverted, out of
/// bounds (`> total`) or overlaps an accepted one is dropped.
pub(super) fn valid_ranges<T>(
    total: usize,
    ranges: impl IntoIterator<Item = (u32, u32, T)>,
) -> Vec<(usize, usize, T)> {
    let mut out = Vec::new();
    let mut prev_end = 0usize;
    for (s, e, t) in ranges {
        let (s, e) = (s as usize, e as usize);
        if s >= e || e > total || s < prev_end {
            continue;
        }
        prev_end = e;
        out.push((s, e, t));
    }
    out
}

/// The trimmed text of `text` as segments: `bold` ranges (half-open char offsets into the
/// untrimmed `text`) in `Weight::Bold`, then `italic` ranges in `Weight::Italic` (bold wins), the
/// rest in `base`; each `notes` range gets a fresh tag (its id pushed on `note_ids`, tag = index
/// + 1). Invalid ranges are ignored (see [`valid_ranges`]); ranges are clipped to the trim.
pub(super) fn block_segs(
    text: &str,
    bold: &[(u32, u32)],
    italic: &[(u32, u32)],
    notes: &[(u32, u32, String)],
    base: Weight,
    note_ids: &mut Vec<String>,
) -> Vec<Seg> {
    let total = text.chars().count();
    let lead = text.chars().take_while(|c| c.is_whitespace()).count();
    let mut w_at = vec![base; total];
    for (s, e, _) in valid_ranges(total, italic.iter().map(|&(s, e)| (s, e, ()))) {
        w_at[s..e].fill(Weight::Italic);
    }
    for (s, e, _) in valid_ranges(total, bold.iter().map(|&(s, e)| (s, e, ()))) {
        w_at[s..e].fill(Weight::Bold);
    }
    let mut tag_at = vec![0u32; total];
    for (s, e, id) in valid_ranges(total, notes.iter().map(|(s, e, id)| (*s, *e, id))) {
        note_ids.push(id.clone());
        tag_at[s..e].fill(note_ids.len() as u32);
    }
    let mut out: Vec<Seg> = Vec::new();
    for (i, ch) in text.trim().chars().enumerate() {
        let at = lead + i;
        let (w, tag) = (w_at[at], tag_at[at]);
        match out.last_mut() {
            Some(sg) if sg.w == w && sg.tag == tag => sg.text.push(ch),
            _ => out.push(Seg {
                text: ch.to_string(),
                w,
                src: at as u32,
                tag,
            }),
        }
    }
    out
}

/// [`block_segs`] without italics or notes, as plain `(text, weight)` runs.
#[cfg(test)]
pub(super) fn block_runs(text: &str, bold: &[(u32, u32)], base: Weight) -> Vec<(String, Weight)> {
    block_segs(text, bold, &[], &[], base, &mut Vec::new())
        .into_iter()
        .map(|g| (g.text, g.w))
        .collect()
}

/// How one wrapped block is set: its type, spacing and decoration.
pub(super) struct Style {
    pub(super) weight: Weight,
    pub(super) px: f32,
    pub(super) gray: u8,
    pub(super) indent: i32,
    pub(super) gap: i32,
    pub(super) h: i32,
    pub(super) bullet: Option<u8>,
    pub(super) bar: bool,
}

impl Style {
    /// Body text at the standard pitch; the per-kind arms override what differs.
    pub(super) const BODY: Style = Style {
        weight: Weight::Regular,
        px: 30.0,
        gray: 0,
        indent: 0,
        gap: PARA_GAP,
        h: PITCH,
        bullet: None,
        bar: false,
    };

    /// The style of a text block of `kind` (`None`: the kind draws nothing here).
    pub(super) fn of(b: &Block) -> Option<Style> {
        let q = if b.quoted { QUOTE_INDENT } else { 0 };
        Some(match b.kind {
            BlockKind::Heading => {
                let px = match b.level {
                    Some(1) => 40.0,
                    Some(2) => 34.0,
                    _ => 30.0,
                };
                Style {
                    weight: Weight::Bold,
                    px,
                    gap: 30,
                    h: (px * 1.35) as i32,
                    ..Style::BODY
                }
            }
            BlockKind::Paragraph => Style {
                indent: q,
                bar: b.quoted,
                ..Style::BODY
            },
            BlockKind::ListItem => {
                let lvl = b.level.unwrap_or(0).min(3);
                Style {
                    indent: q + 40 + LEVEL_INDENT * lvl as i32,
                    gap: LIST_GAP,
                    bullet: Some(lvl),
                    bar: b.quoted,
                    ..Style::BODY
                }
            }
            BlockKind::Quote | BlockKind::Callout => Style {
                weight: Weight::Medium,
                gray: 0x30,
                indent: QUOTE_INDENT,
                bar: true,
                ..Style::BODY
            },
            BlockKind::Image | BlockKind::Other => return None,
        })
    }
}

/// Wrap `runs` under `st` and push the lines (gap and bullet only on the first). `block` is the
/// source block index for lines that carry source offsets (`None` for title lines).
pub(super) fn push_lines(
    out: &mut Vec<Line>,
    f: &Fonts,
    runs: &[Run],
    st: &Style,
    k: f32,
    block: Option<u32>,
) {
    // Preset scale: type size, line pitch and paragraph gap (exactly the base at 1.0).
    let (px, h, gap) = (
        st.px * k,
        (st.h as f32 * k).round() as i32,
        (st.gap as f32 * k).round() as i32,
    );
    for (i, l) in f
        .wrap_tagged(runs, px, MEASURE - st.indent)
        .into_iter()
        .enumerate()
    {
        out.push(Line {
            pieces: l.pieces,
            src: block.map(|block| LineSrc {
                block,
                start: l.start,
                end: l.end,
            }),
            weight: st.weight,
            px,
            gray: st.gray,
            indent: st.indent,
            gap: if i == 0 { gap } else { 0 },
            h,
            bullet: if i == 0 { st.bullet } else { None },
            bar: st.bar,
            img: None,
        });
    }
}

/// Lines plus the per-block facts anchors and progress need.
pub(super) struct Built {
    pub(super) lines: Vec<Line>,
    /// Note id of tag `n + 1`.
    pub(super) note_ids: Vec<String>,
    /// Source chars of each block that was laid out (0 for images and skipped blocks).
    pub(super) block_chars: Vec<u32>,
}

pub(super) fn plain(text: &str, w: Weight) -> Run<'_> {
    Run {
        text,
        w,
        src: 0,
        tag: 0,
    }
}

/// `lead`: an optional `(title, publication)` laid out before the blocks.
pub(super) fn build_lines(
    f: &Fonts,
    lead: Option<(&str, Option<&str>)>,
    blocks: &[Block],
    k: f32,
    images: &dyn Fn(&str) -> Option<(u32, u32)>,
) -> Built {
    let mut out = Vec::new();
    let mut note_ids = Vec::new();
    let mut block_chars = vec![0u32; blocks.len()];
    if let Some((title, publication)) = lead {
        let st = Style {
            weight: Weight::Bold,
            px: 44.0,
            gap: 0,
            h: 58,
            ..Style::BODY
        };
        push_lines(&mut out, f, &[plain(title, Weight::Bold)], &st, k, None);
        if let Some(p) = publication {
            let publ = Style {
                weight: Weight::Medium,
                px: 26.0,
                gray: 0x60,
                gap: 6,
                h: 40,
                ..Style::BODY
            };
            push_lines(&mut out, f, &[plain(p, Weight::Medium)], &publ, k, None);
        }
    }
    for (bi, b) in blocks.iter().enumerate() {
        if b.kind == BlockKind::Image {
            out.push(image_line(b, bi as u32, images));
            continue;
        }
        let Some(st) = Style::of(b) else { continue };
        if b.text.trim().is_empty() {
            continue;
        }
        block_chars[bi] = b.text.chars().count() as u32;
        // Headings are all bold; every other kind wraps its bold and italic ranges over the
        // style's weight. Note references apply to both.
        let segs = match b.kind {
            BlockKind::Heading => {
                block_segs(&b.text, &[], &[], &b.notes, Weight::Bold, &mut note_ids)
            }
            _ => block_segs(
                &b.text,
                &b.bold,
                &b.italic,
                &b.notes,
                st.weight,
                &mut note_ids,
            ),
        };
        let runs: Vec<Run> = segs
            .iter()
            .map(|g| Run {
                text: &g.text,
                w: g.w,
                src: g.src,
                tag: g.tag,
            })
            .collect();
        push_lines(&mut out, f, &runs, &st, k, Some(bi as u32));
    }
    Built {
        lines: out,
        note_ids,
        block_chars,
    }
}

/// One atomic image line: found when `dims` gives the decoded size of a readable image equal to
/// the declared one, else a placeholder.
pub(super) fn image_line(
    b: &Block,
    block: u32,
    images: &dyn Fn(&str) -> Option<(u32, u32)>,
) -> Line {
    let alt = b
        .alt
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or("image")
        .to_string();
    let found = b
        .src
        .as_deref()
        .and_then(|s| images(s).map(|d| (s, d)))
        .filter(|&(_, (w, h))| Some(w) == b.w && Some(h) == b.h && w > 0 && h > 0);
    let (h, img) = match found {
        Some((s, (w, h))) => (h as i32, (Some(s.to_string()), w, h)),
        None => (PLACEHOLDER_H, (None, 0, 0)),
    };
    Line {
        pieces: Vec::new(),
        src: Some(LineSrc {
            block,
            start: 0,
            end: 0,
        }),
        weight: Weight::Medium,
        px: 26.0,
        gray: 0x60,
        indent: 0,
        gap: 18,
        h,
        bullet: None,
        bar: false,
        img: Some(Img {
            src: img.0,
            w: img.1,
            h: img.2,
            alt,
        }),
    }
}

/// Greedy page breaks: per page, the (line index, top y) pairs. A line taller than the page body
/// gets a page of its own (drawing clips it).
pub(super) fn paginate(g: Geo, lines: &[Line]) -> Vec<Vec<(usize, i32)>> {
    let mut pages: Vec<Vec<(usize, i32)>> = vec![Vec::new()];
    let mut y = g.top;
    for (i, l) in lines.iter().enumerate() {
        let top = if pages.last().is_some_and(|p| p.is_empty()) {
            0
        } else {
            l.gap
        };
        if y + top + l.h > g.body_bottom() && !pages.last().is_some_and(|p| p.is_empty()) {
            pages.push(Vec::new());
            y = g.top;
            pages.last_mut().unwrap().push((i, y));
            y += l.h;
        } else {
            y += top;
            pages.last_mut().unwrap().push((i, y));
            y += l.h;
        }
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold_text(runs: &[(String, Weight)]) -> String {
        runs.iter()
            .filter(|(_, w)| *w == Weight::Bold)
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn block_runs_valid_ranges_and_trim_shift() {
        let r = block_runs("  héllo wörld ok  ", &[(2, 7), (8, 13)], Weight::Medium);
        assert_eq!(bold_text(&r), "héllo|wörld");
        let all: String = r.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(all, "héllo wörld ok");
        // a range straddling the leading trim is clipped to the visible text
        let r = block_runs("  abc", &[(0, 4)], Weight::Regular);
        assert_eq!(bold_text(&r), "ab");
    }

    #[test]
    fn block_runs_invalid_ranges_render_regular() {
        let t = "añb 中文 end";
        for bad in [
            vec![(5, 2)],
            vec![(3, 3)],
            vec![(0, 999)],
            vec![(u32::MAX, u32::MAX)],
            vec![(0, 3), (2, 5)],
            vec![(4, 6), (0, 2)],
        ] {
            let r = block_runs(t, &bad, Weight::Regular);
            let all: String = r.iter().map(|(t, _)| t.as_str()).collect();
            assert_eq!(all, t, "{bad:?}");
        }
        assert_eq!(bold_text(&block_runs(t, &[(5, 2)], Weight::Regular)), "");
        assert_eq!(bold_text(&block_runs(t, &[(0, 999)], Weight::Regular)), "");
        assert_eq!(
            bold_text(&block_runs(t, &[(0, 3), (2, 5)], Weight::Regular)),
            "añb"
        );
        assert_eq!(
            bold_text(&block_runs(t, &[(4, 6), (0, 2)], Weight::Regular)),
            "中文"
        );
    }
}

#[cfg(test)]
mod offset_tests {
    use super::*;

    fn lines_of(blocks: &[Block]) -> Vec<(u32, u32, u32, String)> {
        let f = Fonts::embedded();
        let b = build_lines(&f, None, blocks, 1.0, &|_| None);
        b.lines
            .iter()
            .filter_map(|l| {
                l.src.map(|s| {
                    let t: String = l.pieces.iter().map(|(t, _, _)| t.as_str()).collect();
                    (s.block, s.start, s.end, t)
                })
            })
            .collect()
    }

    fn para(t: &str) -> Block {
        Block {
            kind: BlockKind::Paragraph,
            text: t.into(),
            ..Block::default()
        }
    }

    /// The source chars `[s, e)` of `text`.
    fn slice(text: &str, s: u32, e: u32) -> String {
        text.chars()
            .skip(s as usize)
            .take((e - s) as usize)
            .collect()
    }

    #[test]
    fn line_ranges_come_from_the_source_not_the_wrapped_text() {
        // collapsed spaces, a hard newline, multi-byte chars, leading/trailing space
        let text = "  Zoë   wandered\ncafé    after  naïve   tired — the end of the long line that wraps and wraps again and again here, and then some more words to be sure of it  ";
        let ls = lines_of(&[para(text)]);
        assert!(ls.len() >= 3, "{ls:?}");
        let mut prev_end = 0;
        for (b, s, e, shown) in &ls {
            assert_eq!(*b, 0);
            assert!(*s >= prev_end && s < e, "{s}..{e} after {prev_end}");
            prev_end = *e;
            // the source slice, with whitespace runs collapsed, is exactly what was drawn
            let collapsed = slice(text, *s, *e)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(&collapsed, shown, "{s}..{e}");
        }
        // starts at the first non-space char (offset 2), ends after the last (2 trailing spaces)
        assert_eq!(ls[0].1, 2);
        assert_eq!(ls.last().unwrap().2 as usize, text.chars().count() - 2);
    }

    #[test]
    fn span_crossing_a_wrap_keeps_tag_weight_and_offsets() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta";
        let mut b = para(text);
        b.notes = vec![(6, 120, "n".into())];
        b.italic = vec![(6, 120)];
        let f = Fonts::embedded();
        let built = build_lines(&f, None, std::slice::from_ref(&b), 1.0, &|_| None);
        assert_eq!(built.note_ids, ["n"]);
        let tagged: Vec<_> = built
            .lines
            .iter()
            .filter(|l| l.pieces.iter().any(|p| p.2 == 1))
            .collect();
        assert!(tagged.len() >= 2);
        let got: Vec<&str> = tagged
            .iter()
            .flat_map(|l| l.pieces.iter().filter(|p| p.2 == 1).map(|p| p.0.as_str()))
            .flat_map(str::split_whitespace)
            .collect();
        let want = slice(text, 6, 120);
        assert_eq!(got, want.split_whitespace().collect::<Vec<_>>());
        assert!(tagged.iter().all(|l| l
            .pieces
            .iter()
            .filter(|p| p.2 == 1)
            .all(|p| p.1 == Weight::Italic)));
    }
}
