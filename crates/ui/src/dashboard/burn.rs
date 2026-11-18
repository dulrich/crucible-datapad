use super::*;

// ---------- token burn ----------

#[derive(Debug, PartialEq)]
pub(super) struct BurnRow {
    label: String,
    /// Weekly used percent (the first gauge).
    week: Option<f64>,
    /// 5h used percent (the second, lighter gauge; Codex rows only).
    five: Option<f64>,
    /// The row's reset time, local.
    reset: Option<String>,
}

/// Display order of a source: Claude, Fable, codex-a, codex-b, then the rest by name.
pub(super) fn burn_rank(label: &str) -> u8 {
    match label {
        "Claude" => 0,
        "Fable" => 1,
        "codex-a" => 2,
        "codex-b" => 3,
        _ => 4,
    }
}

/// Rows per source: `claude` `week_all` -> "Claude" and `week_fable` -> "Fable"; any other source
/// is a Codex profile named by its source, with a weekly and a 5h percentage. Rows are ordered by
/// [`burn_rank`]. Each row shows its own weekly reset (local, shifted by `utc_offset` seconds); a
/// Codex row without one falls back to its 5h reset and Fable to Claude's weekly reset. Unknown
/// windows are skipped; a source with no known window yields no row.
pub(super) fn burn_rows(rl: &RateLimits, utc_offset: i64) -> Vec<BurnRow> {
    type Win = feeds::models::RateWindow;
    let reset = |w: &Win| w.resets_at.as_deref().map(|r| fmt_reset(r, utc_offset));
    let find = |src: &feeds::models::RateSource, key: &str| -> Option<Win> {
        src.windows.iter().find(|w| w.window_key == key).cloned()
    };
    let claude_week = rl
        .sources
        .iter()
        .filter(|s| s.source == "claude")
        .find_map(|s| find(s, "week_all"));
    let mut rows = Vec::new();
    for src in &rl.sources {
        if src.source == "claude" {
            for (key, label) in [("week_all", "Claude"), ("week_fable", "Fable")] {
                if let Some(w) = find(src, key) {
                    let reset = reset(&w).or_else(|| claude_week.as_ref().and_then(reset));
                    rows.push(BurnRow {
                        label: label.into(),
                        week: Some(w.used_percent.unwrap_or(0.0)),
                        five: None,
                        reset,
                    });
                }
            }
        } else {
            let week = find(src, "secondary_week");
            let five = find(src, "primary_5h");
            if week.is_none() && five.is_none() {
                continue;
            }
            let reset = week
                .as_ref()
                .and_then(reset)
                .or_else(|| five.as_ref().and_then(reset));
            rows.push(BurnRow {
                label: src.source.clone(),
                week: week.map(|w| w.used_percent.unwrap_or(0.0)),
                five: five.map(|w| w.used_percent.unwrap_or(0.0)),
                reset,
            });
        }
    }
    rows.sort_by(|a, b| (burn_rank(&a.label), &a.label).cmp(&(burn_rank(&b.label), &b.label)));
    rows
}

pub(super) const BURN_LABEL_W: i32 = 172;
/// The "wk" / "5h" tag column; the gauge starts this far from the cell's left edge.
pub(super) const BURN_TAG_W: i32 = 38;
/// The percentage's right-aligned box, after a 6 px gap from the gauge.
pub(super) const BURN_PCT_W: i32 = 70;
pub(super) const BURN_PCT_GAP: i32 = 6;
pub(super) const BURN_RESET_W: i32 = 118;
pub(super) const BURN_LABEL_PX: f32 = 26.0;
pub(super) const BURN_TAG_PX: f32 = 22.0;
pub(super) const BURN_PCT_PX: f32 = 24.0;
pub(super) const BURN_RESET_PX: f32 = 22.0;
/// Between the two gauge cells.
pub(super) const BURN_CELL_GAP: i32 = 8;
/// Between the cells and the reset column.
pub(super) const BURN_RESET_GAP: i32 = 12;

/// Width of one gauge cell (tag, gauge, percentage) in a `w`-wide section: the natural width for
/// an arc or ring, and for bars what two cells and the reset column leave.
pub(super) fn burn_cell_w(style: BurnStyle, w: i32) -> i32 {
    match style {
        BurnStyle::Arc => BURN_TAG_W + 2 * ARC_R + BURN_PCT_GAP + BURN_PCT_W,
        BurnStyle::Ring => BURN_TAG_W + 2 * RING_R + BURN_PCT_GAP + BURN_PCT_W,
        BurnStyle::Bars => {
            ((w - BURN_LABEL_W - BURN_RESET_W - BURN_RESET_GAP - BURN_CELL_GAP) / 2).min(260)
        }
    }
}

/// Width of a bar gauge in a cell of `cell` px.
pub(super) fn burn_bar_w(cell: i32) -> i32 {
    cell - BURN_TAG_W - BURN_PCT_GAP - BURN_PCT_W
}

/// Where one gauge cell sits: `x` its left edge, `yy` the row's top, `base` the row's text baseline,
/// `w` its width.
#[derive(Clone, Copy)]
pub(super) struct GaugeCell {
    style: BurnStyle,
    x: i32,
    yy: i32,
    base: i32,
    w: i32,
}

/// One gauge cell: the tag, the gauge in its style, and the percentage. `light` is the 5h look.
pub(super) fn burn_cell(c: &mut Canvas, cell: &GaugeCell, tag: &str, pct: f64, light: bool) {
    let GaugeCell {
        style,
        x,
        yy,
        base,
        w: cell,
    } = *cell;
    let fill = if light { FILL_5H } else { FILL_WEEK };
    let tag_grey = if light { SOFT } else { MID };
    c.text(Weight::Medium, tag, BURN_TAG_PX, x, base, tag_grey);
    let gx = x + BURN_TAG_W;
    let frac = pct / 100.0;
    let gauge_w = match style {
        BurnStyle::Arc => {
            draw_gauge(
                &mut c.s,
                gx + ARC_R,
                base - 1,
                ARC_R,
                ARC_BAND,
                true,
                frac,
                fill,
            );
            2 * ARC_R
        }
        BurnStyle::Ring => {
            draw_gauge(
                &mut c.s,
                gx + RING_R,
                yy + 21,
                RING_R,
                RING_BAND,
                false,
                frac,
                fill,
            );
            2 * RING_R
        }
        BurnStyle::Bars => {
            let bw = burn_bar_w(cell);
            c.frame(gx, base - 18, bw, 20, 2, if light { FILL_5H } else { INK });
            let f = ((bw - 4) as f64 * frac.clamp(0.0, 1.0)) as i32;
            c.fill(gx + 2, base - 16, f, 16, fill);
            bw
        }
    };
    c.right(
        Weight::Bold,
        &format!("{pct:.0}%"),
        BURN_PCT_PX,
        gx + gauge_w + BURN_PCT_GAP + BURN_PCT_W,
        base,
        if light { MID } else { INK },
    );
}

pub(super) fn burn(c: &mut Canvas, input: &DashboardInput, r: Rect) {
    c.targets.push((r, Target::Card(CardId::TokenBurn)));
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let note = match &input.rate_limits {
        Feed::Missing(_) => None,
        rl => rl.note().or_else(|| input.daily.note()),
    };
    let title = match &note {
        Some(n) => format!("Token burn · {n}"),
        None => "Token burn".to_string(),
    };
    let daily = match input.daily.value() {
        Some(d) => {
            let tok = d.total_tokens.map_or("–".to_string(), |t| {
                format!("{:.1}M", t as f64 / 1_000_000.0)
            });
            let cost = d.cost_usd.map_or("–".to_string(), |v| format!("${v:.2}"));
            let calls = d.calls.map_or("–".to_string(), |v| v.to_string());
            format!("Today {tok} tokens · {cost} · {calls} calls")
        }
        None => "Today unavailable".to_string(),
    };
    c.section_title(x, y, w, &title, Some(&daily));
    let Some(rl) = input.rate_limits.value() else {
        let reason = input.rate_limits.reason();
        c.unavailable("token burn", reason, x, y + SECTION_TITLE_H - 6, w);
        return;
    };
    let cell = burn_cell_w(input.burn_style, w);
    let max_rows = ((r.h as i32 - SECTION_TITLE_H) / BURN_ROW_H).max(0) as usize;
    let rows = burn_rows(rl, input.utc_offset);
    let rows = &rows[..rows.len().min(max_rows)];
    // Separators first: a ring may reach across them.
    for i in 1..rows.len() as i32 {
        c.fill(x, y + SECTION_TITLE_H + i * BURN_ROW_H - 6, w, 1, FAINT);
    }
    let mut yy = y + SECTION_TITLE_H;
    for row in rows {
        let base = yy + 34;
        c.fit(
            Weight::Bold,
            &row.label,
            BURN_LABEL_PX,
            x,
            base,
            BURN_LABEL_W - 8,
            INK,
        );
        let sx = x + BURN_LABEL_W;
        let at = |x| GaugeCell {
            style: input.burn_style,
            x,
            yy,
            base,
            w: cell,
        };
        if let Some(p) = row.week {
            burn_cell(c, &at(sx), "wk", p, false);
        }
        if let Some(p) = row.five {
            let x5 = sx + cell + BURN_CELL_GAP;
            burn_cell(c, &at(x5), "5h", p, true);
        }
        if let Some(rs) = &row.reset {
            c.fit_right(
                Weight::Regular,
                rs,
                BURN_RESET_PX,
                x + w,
                base,
                BURN_RESET_W,
                MID,
            );
        }
        yy += BURN_ROW_H;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::{RateSource, RateWindow};

    const CST: i64 = -6 * 3600;

    fn win(k: &str, p: f64, r: Option<&str>) -> RateWindow {
        RateWindow {
            window_key: k.into(),
            label: None,
            used_percent: Some(p),
            resets_at: r.map(str::to_string),
        }
    }
    #[test]
    fn burn_rows_order_slots_and_resets() {
        let rl = RateLimits {
            sources: vec![
                RateSource {
                    source: "codex-zed".into(),
                    windows: vec![win("secondary_week", 5.0, None)],
                },
                RateSource {
                    source: "codex-b".into(),
                    windows: vec![
                        win("secondary_week", 22.0, None),
                        win("primary_5h", 10.0, Some("2026-11-17T18:30:00Z")),
                    ],
                },
                RateSource {
                    source: "claude".into(),
                    windows: vec![
                        win("primary_5h", 1.0, None),
                        win("week_all", 10.0, Some("2026-11-21T15:59:00Z")),
                        win("week_fable", 0.0, None),
                        win("mystery", 9.0, None),
                    ],
                },
                RateSource {
                    source: "codex-only-unknown".into(),
                    windows: vec![win("mystery", 1.0, None)],
                },
                RateSource {
                    source: "codex-a".into(),
                    windows: vec![
                        win("primary_5h", 72.0, Some("2026-11-17T18:30:00Z")),
                        win("secondary_week", 64.0, Some("2026-11-22T09:12:00Z")),
                    ],
                },
                RateSource {
                    source: "codex-adam".into(),
                    windows: vec![win("primary_5h", 3.0, None)],
                },
            ],
        };
        let rows = burn_rows(&rl, CST);
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Claude",
                "Fable",
                "codex-a",
                "codex-b",
                "codex-adam",
                "codex-zed"
            ]
        );
        // Claude: its weekly reset, local
        assert_eq!((rows[0].week, rows[0].five), (Some(10.0), None));
        assert_eq!(rows[0].reset.as_deref(), Some("Sat 09:59"));
        // Fable has no reset of its own: Claude's weekly one
        assert_eq!(rows[1].reset.as_deref(), Some("Sat 09:59"));
        // Codex: weekly first, 5h second; own weekly reset wins over the 5h reset
        assert_eq!((rows[2].week, rows[2].five), (Some(64.0), Some(72.0)));
        assert_eq!(rows[2].reset.as_deref(), Some("Sun 03:12"));
        // no weekly reset: the 5h reset, local
        assert_eq!((rows[3].week, rows[3].five), (Some(22.0), Some(10.0)));
        assert_eq!(rows[3].reset.as_deref(), Some("Tue 12:30"));
        // no reset anywhere: none; a lone 5h window still makes a row
        assert_eq!(rows[4].reset, None);
        assert_eq!((rows[4].week, rows[4].five), (None, Some(3.0)));
        assert_eq!(rows[5].reset, None);
        // without a Claude weekly window Fable has nothing to fall back on
        let only_fable = RateLimits {
            sources: vec![RateSource {
                source: "claude".into(),
                windows: vec![win("week_fable", 2.0, None)],
            }],
        };
        assert_eq!(burn_rows(&only_fable, 0)[0].reset, None);
    }
}
