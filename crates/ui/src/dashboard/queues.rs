use super::*;

// ---------- queues ----------

/// Whether an entry is a member of queue `q` ([`ReadingEntry::membership`]).
pub(super) fn in_queue(e: &ReadingEntry, q: QueueId) -> bool {
    e.membership().iter().any(|&m| QueueId::from(m) == q)
}

/// The index entries of one reading queue, in index order. Membership is the entry's `queues` set
/// (an item in Today and Works is in both); an entry without `queues` falls back to `queue`, and
/// without either is Backlog. The Bookshelf is device-local, so it has no index entries.
pub fn queue_entries(idx: &ReadingIndex, q: QueueId) -> Vec<&ReadingEntry> {
    idx.items.iter().filter(|e| in_queue(e, q)).collect()
}

/// How many index entries [`queue_entries`] returns.
pub fn queue_count(idx: &ReadingIndex, q: QueueId) -> usize {
    idx.items.iter().filter(|e| in_queue(e, q)).count()
}

pub(super) struct QRow {
    title: String,
    sub: Option<String>,
    right: String,
    target: Target,
}

/// The selected queue's rows and total, or `None` when its feed is unavailable.
pub(super) fn queue_rows(input: &DashboardInput, q: QueueId) -> Option<Vec<QRow>> {
    if q == QueueId::Bookshelf {
        return Some(
            input
                .bookshelf
                .iter()
                .map(|b| QRow {
                    title: b.title.clone(),
                    sub: b.author.clone(),
                    right: b.percent.map_or(String::new(), |p| format!("{p}%")),
                    target: b.target(),
                })
                .collect(),
        );
    }
    let idx = input.reading.value()?;
    Some(
        queue_entries(idx, q)
            .into_iter()
            .filter(|e| !input.read.contains(&e.id))
            .map(|e| QRow {
                title: e.title.clone(),
                sub: e.publication.clone(),
                right: {
                    let mut r = e.minutes.map_or(String::new(), |m| format!("{m} min"));
                    if let Some(p) = input.progress.get(&e.id) {
                        if !r.is_empty() {
                            r.push_str(" · ");
                        }
                        r.push_str(&format!("{p}%"));
                    }
                    r
                },
                target: Target::ReadingRow(e.id.clone()),
            })
            .collect(),
    )
}

/// Tab counts in `QueueId::ALL` order; `None` while the reading index is unavailable.
pub(super) fn tab_counts(input: &DashboardInput) -> [Option<usize>; 4] {
    QueueId::ALL.map(|q| match q {
        QueueId::Bookshelf => Some(input.bookshelf.len()),
        q => input.reading.value().map(|i| {
            queue_entries(i, q)
                .iter()
                .filter(|e| !input.read.contains(&e.id))
                .count()
        }),
    })
}

/// Wrapped title lines (at most `n`, the last ellipsized).
pub(super) fn wrap_n(f: &Fonts, text: &str, px: f32, w: i32, n: usize) -> Vec<String> {
    let mut l = f.wrap(Weight::Medium, text, px, w);
    if l.len() > n {
        let tail = l[n - 1..].join(" ");
        l.truncate(n - 1);
        l.push(f.ellipsize(Weight::Medium, &tail, px, w));
    }
    l
}

/// A queue row measured for a `w`-wide column: its wrapped title lines, the ellipsized right-hand
/// value, and the height it takes (without the separator gap).
pub(super) struct RowLayout<'a> {
    lines: Vec<String>,
    right: String,
    /// The sub line; `None` in compact density.
    sub: Option<&'a str>,
    /// Height of the title lines alone (where the sub line starts).
    title_h: i32,
    height: i32,
}

pub(super) const ROW_PX: f32 = 28.0;
pub(super) const ROW_RIGHT_PX: f32 = 24.0;
/// Baseline of the first title line below the row's top.
pub(super) const ROW_ASC: i32 = (ROW_PX * 0.9) as i32;

/// Measure one list row. `compact` (density 0) is a single title line plus the right-hand value,
/// with no sub line.
pub(super) fn queue_row_layout<'a>(
    f: &Fonts,
    row: &'a QRow,
    w: i32,
    compact: bool,
) -> RowLayout<'a> {
    let right = f.ellipsize(Weight::Regular, &row.right, ROW_RIGHT_PX, 300);
    let rw = f.measure(Weight::Regular, &right, ROW_RIGHT_PX);
    let lines = wrap_n(
        f,
        &row.title,
        ROW_PX,
        w - rw - 20,
        if compact { 1 } else { 2 },
    );
    let sub = row.sub.as_deref().filter(|_| !compact);
    let title_h = (ROW_PX * 1.24) as i32 * lines.len().max(1) as i32;
    let height = title_h + if sub.is_some() { 28 } else { 0 } + 8;
    RowLayout {
        lines,
        right,
        sub,
        title_h,
        height,
    }
}

/// Draw a measured row at `y`.
pub(super) fn draw_queue_row(c: &mut Canvas, row: &RowLayout, x: i32, y: i32, w: i32) {
    let pitch = (ROW_PX * 1.24) as i32;
    for (i, l) in row.lines.iter().enumerate() {
        c.text(
            Weight::Medium,
            l,
            ROW_PX,
            x,
            y + pitch * i as i32 + ROW_ASC,
            INK,
        );
    }
    c.right(
        Weight::Regular,
        &row.right,
        ROW_RIGHT_PX,
        x + w,
        y + ROW_ASC,
        MID,
    );
    if let Some(s) = row.sub {
        c.fit(Weight::Regular, s, 22.0, x, y + row.title_h + 20, w, MID);
    }
}
pub(super) fn queues(c: &mut Canvas, input: &DashboardInput, r: Rect) {
    let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
    let sel = input.queue_tab;
    let compact = input.density == 0;
    let counts = tab_counts(input);
    let labels = QueueId::ALL.map(QueueId::label);
    let f = c.f;
    let tabs = seg_cells(
        &mut c.s,
        Rect::new(x, y, w as u32, TAB_H as u32),
        QueueId::ALL.len(),
        QueueId::ALL
            .iter()
            .position(|&q| q == sel)
            .unwrap_or(usize::MAX),
        false,
        |i| Target::Queue(QueueId::ALL[usize::from(i)]),
        |s, i, tab, on| {
            let (g, gc) = if on { (255, 255) } else { (INK, MID) };
            let cx = tab.x + tab.w as i32 / 2;
            let t = f.ellipsize(Weight::Bold, labels[i], 24.0, tab.w as i32 - 8);
            f.draw_center(s, Weight::Bold, &t, 24.0, cx, y + 30, g);
            let n = counts[i].map_or("–".to_string(), |n| n.to_string());
            f.draw_center(s, Weight::Regular, &n, 24.0, cx, y + 58, gc);
        },
    );
    c.targets.extend(tabs);

    let rows = queue_rows(input, sel);
    let total = rows.as_ref().map_or(0, Vec::len);
    let top = y + TAB_H + 14;
    let bottom = y + h - QUEUE_FOOT_H;
    let mut yy = top;
    let mut shown = 0;
    if let Some(rows) = &rows {
        for row in rows {
            let lay = queue_row_layout(c.f, row, w - 8, compact);
            let used = lay.height;
            // The separator ends 5 px below the row; it must end above the footer's gap.
            if yy + used + 5 > bottom {
                break;
            }
            draw_queue_row(c, &lay, x + 4, yy, w - 8);
            c.targets.push((
                Rect::new(x, yy - 6, w as u32, (used + 10) as u32),
                row.target.clone(),
            ));
            yy += used;
            c.fill(x, yy + 4, w, 1, FAINT);
            yy += 14;
            shown += 1;
        }
    }
    match &rows {
        None => {
            let reason = input.reading.reason();
            c.unavailable("reading queue", reason, x + 4, top, w - 8);
        }
        Some(rows) if rows.is_empty() => {
            c.text(Weight::Regular, "queue empty", 26.0, x + 4, top + 30, MID);
        }
        _ => {}
    }
    // Footer: range, feed note, and the single "open list" affordance.
    let fy = y + h - 5;
    let btn_w = 210;
    let range = if shown == 0 {
        format!("0 of {total}")
    } else {
        format!("1–{shown} of {total}")
    };
    let note = if sel == QueueId::Bookshelf {
        None
    } else {
        input.reading.note()
    };
    let foot = match note {
        Some(n) => format!("{range} · {n}"),
        None => range,
    };
    c.fit(Weight::Medium, &foot, 24.0, x, fy, w - btn_w - 20, MID);
    c.button(
        Rect::new(x + w - btn_w, fy - 40, btn_w as u32, 52),
        "open list ›",
        24.0,
        Target::Queue(sel),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use feeds::models::Queue;

    /// A wire queue name as the device deserializes it (unknown -> Backlog).
    fn wire_queue(s: &str) -> Queue {
        Queue::parse(s).unwrap_or(Queue::Backlog)
    }

    fn entry(id: &str, queue: Option<&str>) -> ReadingEntry {
        ReadingEntry {
            id: id.into(),
            title: id.into(),
            publication: None,
            minutes: None,
            fetched_at: "x".into(),
            rev: None,
            date: None,
            queue: queue.map(wire_queue),
            queues: vec![],
        }
    }
    #[test]
    fn queue_entries_group_by_tag_in_index_order() {
        let idx = ReadingIndex {
            items: vec![
                entry("a", Some("today")),
                entry("b", None),
                entry("c", Some("works")),
                entry("d", Some("weird")),
                entry("e", Some("today")),
                entry("f", Some("backlog")),
            ],
        };
        let ids = |q| {
            queue_entries(&idx, q)
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(QueueId::Today), ["a", "e"]);
        assert_eq!(ids(QueueId::Works), ["c"]);
        assert_eq!(ids(QueueId::Backlog), ["b", "d", "f"]);
        assert!(ids(QueueId::Bookshelf).is_empty());
        assert_eq!(queue_count(&idx, QueueId::Backlog), 3);
    }

    #[test]
    fn queue_membership_is_the_set_when_present() {
        let both = |id: &str, q: &[&str]| {
            let mut e = entry(id, q.first().copied());
            e.queues = q.iter().map(|s| wire_queue(s)).collect();
            e
        };
        let idx = ReadingIndex {
            items: vec![
                both("a", &["today", "works"]),
                both("b", &["works", "backlog"]),
                entry("c", Some("works")),
                // `queues` wins over a stale `queue`; an unknown member counts as Backlog.
                {
                    let mut e = both("d", &["weird"]);
                    e.queue = Some(Queue::Today);
                    e
                },
                both("e", &["today"]),
            ],
        };
        let ids = |q| {
            queue_entries(&idx, q)
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(QueueId::Today), ["a", "e"]);
        assert_eq!(ids(QueueId::Works), ["a", "b", "c"]);
        assert_eq!(ids(QueueId::Backlog), ["b", "d"]);
        for q in [QueueId::Today, QueueId::Works, QueueId::Backlog] {
            assert_eq!(queue_count(&idx, q), ids(q).len(), "{q:?} count = rows");
        }
    }
}
