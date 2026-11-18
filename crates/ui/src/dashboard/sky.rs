use super::*;

/// Waxing (`Some(true)`) or waning from the phase key, else from the moon's age; `None` if unknown.
pub(super) fn moon_waxing(a: &Astronomy) -> Option<bool> {
    if let Some(k) = a.moon_phase.as_deref() {
        if k.contains("waxing") || k.starts_with("first") {
            return Some(true);
        }
        if k.contains("waning") || k.starts_with("last") || k.starts_with("third") {
            return Some(false);
        }
    }
    a.moon_age_days.map(|d| d < 14.765)
}

/// The first phase event at or after `now_key` (`YYYY-MM-DDTHH:MM`); with no `now_key` the earliest
/// event. Events without a parseable ISO time are skipped.
pub(super) fn next_moon_event<'a>(a: &'a Astro, now_key: Option<&str>) -> Option<&'a MoonEvent> {
    a.moon_events
        .iter()
        .filter_map(|e| {
            let t = e.time.as_deref()?;
            let valid = t.as_bytes().get(10) == Some(&b'T') && clock_minutes(t).is_some();
            valid.then(|| t.get(..16)).flatten().map(|k| (k, e))
        })
        .filter(|(k, _)| now_key.is_none_or(|n| *k >= n))
        .min_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, e)| e)
}

/// `"Full moon Tue 24 · 08:54"`.
pub(super) fn event_line(e: &MoonEvent) -> (String, String) {
    let name = e.phase.as_deref().map_or("Next phase".into(), event_name);
    let t = e.time.as_deref().unwrap_or("");
    let day = t
        .get(8..10)
        .and_then(|d| d.parse::<u32>().ok())
        .zip(weekday(t))
        .map(|(d, w)| format!(" {w} {d}"))
        .unwrap_or_default();
    let clock = clock_minutes(t).map_or(String::new(), |m| hm(m as i32));
    (format!("{name}{day}"), clock)
}

/// Moon block: phase text starts this far right of the block's left edge (beside the disc).
pub(super) const MOON_TEXT_X: i32 = 76;
pub(super) const MOON_NAME_PX: f32 = 24.0;
pub(super) const MOON_EVENT_PX: f32 = 26.0;

/// Width of the sun arc and of the moon block in a `w`-wide sun & moon section.
pub(super) fn sun_moon_cols(w: i32) -> (i32, i32) {
    let wa = if w < 800 { w * 54 / 100 } else { w * 58 / 100 };
    (wa, w - wa - 24)
}

// ---------- sun and moon ----------

/// Moon disc: lit part bright, the rest dark; `waxing` lights the right side.
pub(super) fn moon_disc(c: &mut Canvas, cx: i32, cy: i32, r: i32, illum: f64, waxing: bool) {
    c.disk(cx, cy, r + 3, INK);
    let f = (illum / 100.0).clamp(0.0, 1.0);
    for dy in -r..=r {
        let hw = ((r * r - dy * dy) as f64).sqrt();
        let term = hw * (1.0 - 2.0 * f);
        for dx in -(hw as i32)..=(hw as i32) {
            let x = dx as f64;
            let lit = if waxing { x >= term } else { x <= -term };
            c.fill(cx + dx, cy + dy, 1, 1, if lit { 0xF6 } else { 0x58 });
        }
    }
}

pub(super) fn sun_moon(c: &mut Canvas, input: &DashboardInput, r: Rect, now_min: Option<i32>) {
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let note = match &input.astro {
        Feed::Stale(_) => input.astro.note(),
        _ => None,
    };
    c.section_title(x, y, w, "Sun & moon", note.as_deref());
    let body = Rect::new(x, y + SECTION_TITLE_H, r.w, r.h - SECTION_TITLE_H as u32);
    let (bx, by, bh) = (body.x, body.y, body.h as i32);
    let Some((astro, a)) = input.astro.value().and_then(|a| Some((a, a.today()?))) else {
        let reason = input.astro.reason();
        c.unavailable("sun & moon", reason, bx, by, w);
        return;
    };
    let (wa, wm) = sun_moon_cols(w);
    sun_arc(c, bx, by, wa, bh, a, now_min);
    // `now` for the next-phase lookup: the astro document's day 0 date plus the clock.
    let date = astro.today_date().or_else(|| {
        input
            .weather
            .value()
            .and_then(|f| f.days.first())
            .map(|d| d.date.as_str())
    });
    let now_key = date
        .zip(now_min)
        .and_then(|(d, m)| Some(format!("{}T{}", d.get(..10)?, hm(m))));
    moon_block(c, bx + wa + 24, by, wm, astro, a, now_key.as_deref());
}

pub(super) fn sun_arc(
    c: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    a: &Astronomy,
    now_min: Option<i32>,
) {
    let mins = |s: &Option<String>| s.as_deref().and_then(clock_minutes).map(|m| m as i32);
    let (rise, set) = (mins(&a.sunrise), mins(&a.sunset));
    let (Some(rise), Some(set)) = (rise, set) else {
        // Partial data: per-field lines instead of the arc.
        let lines = [
            ("Sunrise", rise),
            ("Sunset", set),
            ("Dawn", mins(&a.civil_dawn)),
            ("Dusk", mins(&a.civil_dusk)),
        ];
        for (i, (l, v)) in lines.iter().enumerate() {
            let t = format!("{l} {}", v.map_or("–".to_string(), hm));
            c.fit(Weight::Medium, &t, 26.0, x, y + 34 + 38 * i as i32, w, INK);
        }
        return;
    };
    let rx = (w / 2 - 34) as f64;
    let cx = x + w / 2;
    let base = y + h - 98;
    let ry = (base - y - 48) as f64;
    c.fill(cx - rx as i32 - 26, base, 2 * rx as i32 + 52, 3, MID);
    let span = (set - rise).max(1) as f64;
    // Progress along the arc: nothing before sunrise, all of it after sunset.
    let prog = now_min.map(|n| ((n - rise) as f64 / span).clamp(0.0, 1.0));
    let in_daylight = now_min.is_some_and(|n| n >= rise && n <= set);
    // Solid (elapsed) part of the arc: none before sunrise, all of it after sunset.
    let solid_to = match (now_min, prog) {
        (Some(n), Some(p)) if n >= rise => p,
        _ => -1.0,
    };
    let pt = |f: f64| -> (i32, i32) {
        (
            cx + (-(PI * f).cos() * rx).round() as i32,
            base - ((PI * f).sin() * ry).round() as i32,
        )
    };
    for i in 0..=240 {
        let f = i as f64 / 240.0;
        let (px, py) = pt(f);
        if f <= solid_to {
            c.fill(px - 3, py - 3, 7, 7, INK);
        } else if i % 5 < 3 {
            c.fill(px - 2, py - 2, 4, 4, MID);
        }
    }
    for ex in [cx - rx as i32, cx + rx as i32] {
        c.ring(ex, base + 1, 11, 5, INK);
    }
    // Solar noon: a tick at the apex.
    let (nx, ny) = pt(0.5);
    c.fill(nx - 1, ny - 24, 3, 18, INK);
    if let Some(n) = mins(&a.solar_noon) {
        c.center(
            Weight::Medium,
            &format!("Noon {}", hm(n)),
            22.0,
            nx,
            ny - 30,
            MID,
        );
    }
    c.center(
        Weight::Regular,
        &format!(
            "{} h {:02} m of daylight",
            (set - rise) / 60,
            (set - rise) % 60
        ),
        22.0,
        cx,
        base - 14,
        MID,
    );
    // "Now" marker only while the sun is up.
    if let (true, Some(n), Some(p)) = (in_daylight, now_min, prog) {
        let (mx, my) = pt(p);
        c.disk(mx, my, 19, 255);
        c.disk(mx, my, 15, INK);
        c.disk(mx, my, 6, 255);
        let t = format!("Now {}", hm(n));
        let tw = c.f.measure(Weight::Bold, &t, 24.0);
        if my <= base - 86 {
            // High on the arc: the label sits under the marker, inside the arc.
            let lx = (mx - tw * 3 / 5).clamp(x, x + w - tw);
            c.text(Weight::Bold, &t, 24.0, lx, my + 46, INK);
        } else if my <= base - 40 {
            // Mid height: beside the marker, on the inner side.
            if mx - 26 - tw >= x && mx > cx {
                c.right(Weight::Bold, &t, 24.0, mx - 26, my + 9, INK);
            } else {
                c.text(Weight::Bold, &t, 24.0, mx + 26, my + 9, INK);
            }
        }
        // Near the horizon the marker stands alone (a label would cross the daylight line).
    }
    let lx = cx - rx as i32 - 11;
    let rr = cx + rx as i32 + 11;
    c.text(Weight::Regular, "Sunrise", 20.0, lx, base + 32, MID);
    c.text(Weight::Bold, &hm(rise), 30.0, lx, base + 64, INK);
    c.right(Weight::Regular, "Sunset", 20.0, rr, base + 32, MID);
    c.right(Weight::Bold, &hm(set), 30.0, rr, base + 64, INK);
    if let Some(d) = mins(&a.civil_dawn) {
        c.text(
            Weight::Regular,
            &format!("Dawn {}", hm(d)),
            22.0,
            lx,
            base + 90,
            MID,
        );
    }
    if let Some(d) = mins(&a.civil_dusk) {
        c.right(
            Weight::Regular,
            &format!("Dusk {}", hm(d)),
            22.0,
            rr,
            base + 90,
            MID,
        );
    }
}

pub(super) fn moon_block(
    c: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    astro: &Astro,
    a: &Astronomy,
    now_key: Option<&str>,
) {
    let waxing = moon_waxing(a);
    if let Some(il) = a.moon_illumination {
        moon_disc(c, x + 34, y + 52, 30, il, waxing.unwrap_or(true));
    }
    let name = a.moon_phase.as_deref().map_or("Moon".into(), cap_words);
    c.fit(
        Weight::Bold,
        &name,
        MOON_NAME_PX,
        x + MOON_TEXT_X,
        y + 46,
        w - MOON_TEXT_X,
        INK,
    );
    let lit = a
        .moon_illumination
        .map(|i| format!("{} lit", pct0(Some(i))));
    let dir = waxing.map(|w| if w { "waxing" } else { "waning" });
    let sub = match (lit, dir) {
        (Some(l), Some(d)) => Some(format!("{l} · {d}")),
        (Some(l), None) => Some(l),
        (None, Some(d)) => Some(d.to_string()),
        (None, None) => None,
    };
    if let Some(s) = sub {
        c.fit(
            Weight::Regular,
            &s,
            22.0,
            x + MOON_TEXT_X,
            y + 76,
            w - MOON_TEXT_X,
            MID,
        );
    }
    let t = |s: &Option<String>| {
        s.as_deref()
            .and_then(clock_minutes)
            .map_or("–".to_string(), |m| hm(m as i32))
    };
    c.fit(
        Weight::Medium,
        &format!("Moonrise {}", t(&a.moonrise)),
        24.0,
        x,
        y + 140,
        w,
        INK,
    );
    c.fit(
        Weight::Medium,
        &format!("Moonset {}", t(&a.moonset)),
        24.0,
        x,
        y + 170,
        w,
        INK,
    );
    if let Some(e) = next_moon_event(astro, now_key) {
        let (name, clock) = event_line(e);
        c.fit(Weight::Bold, &name, MOON_EVENT_PX, x, y + 214, w, INK);
        if !clock.is_empty() {
            c.text(Weight::Regular, &clock, 22.0, x, y + 242, MID);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moon_helpers() {
        let mut a = Astronomy {
            moon_phase: Some("first-quarter".into()),
            ..Astronomy::default()
        };
        assert_eq!(moon_waxing(&a), Some(true));
        a.moon_phase = Some("waning-crescent".into());
        assert_eq!(moon_waxing(&a), Some(false));
        a.moon_phase = None;
        assert_eq!(moon_waxing(&a), None);
        a.moon_age_days = Some(20.0);
        assert_eq!(moon_waxing(&a), Some(false));
        assert_eq!(cap_words("first-quarter"), "First quarter");

        let astro = Astro {
            moon_events: vec![
                MoonEvent {
                    phase: Some("last-quarter".into()),
                    time: Some("2026-12-01T10:00".into()),
                },
                MoonEvent {
                    phase: Some("new".into()),
                    time: Some("garbage".into()),
                },
                MoonEvent {
                    phase: Some("full".into()),
                    time: Some("2026-11-24T08:54".into()),
                },
            ],
            ..Astro::default()
        };
        let e = next_moon_event(&astro, Some("2026-11-17T15:20")).unwrap();
        assert_eq!(
            event_line(e),
            ("Full moon Tue 24".to_string(), "08:54".to_string())
        );
        let e = next_moon_event(&astro, Some("2026-11-24T09:00")).unwrap();
        assert_eq!(e.phase.as_deref(), Some("last-quarter"));
        assert!(next_moon_event(&astro, Some("2027-01-01T00:00")).is_none());
        assert!(next_moon_event(&astro, None).is_some());
    }
}
