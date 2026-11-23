use super::*;

// ---------- weather ----------

pub(super) fn weather(c: &mut Canvas, input: &DashboardInput, r: Rect, wide: bool) {
    c.targets.push((r, Target::Card(CardId::Weather)));
    let (x, y, w) = (r.x, r.y, r.w as i32);
    let Some(fc) = input.weather.value() else {
        let reason = input.weather.reason();
        c.unavailable("weather", reason, x, y + 10, w);
        return;
    };
    let now = fc.now.as_ref();
    let temp = n0(now.and_then(|n| n.temp));
    let tw = c.text(Weight::Bold, &temp, 88.0, x, y + 80, INK);
    let lx = x + tw.max(150) + 16;
    // The days column (portrait) starts at x + 400; the condition text stays left of it.
    let lmax = if wide {
        w - (lx - x)
    } else {
        400 - (lx - x) - 12
    };
    if let Some(l) = now.and_then(|n| n.label.as_deref()) {
        c.fit(Weight::Medium, l, 32.0, lx, y + 52, lmax, INK);
    }
    let mut note = input.weather.note();
    if let (None, Some(f)) = (&note, input.weather.value()) {
        if f.stale {
            note = Some("stale".to_string());
        }
    }
    let loc = fc.location.as_ref().and_then(|l| l.name.clone());
    let sub = match (loc, note) {
        (Some(l), Some(n)) => Some(format!("{l} · {n}")),
        (Some(l), None) => Some(l),
        (None, n) => n,
    };
    if let Some(s) = sub {
        c.fit(Weight::Regular, &s, 22.0, lx, y + 84, lmax, MID);
    }
    // The attribution stays with the forecast, under the temperature.
    c.fit(
        Weight::Regular,
        "Weather data by Open-Meteo.com",
        18.0,
        x,
        y + 106,
        if wide { w } else { 388 },
        0x70,
    );
    // Multi-day row: today and the next four days.
    let (dx, dy, dw) = if wide {
        (x, y + 112, w)
    } else {
        (x + 400, y + 4, w - 400)
    };
    let cw = dw / 5;
    for (i, d) in fc.days.iter().take(5).enumerate() {
        let cx = dx + cw * i as i32 + cw / 2;
        if i > 0 {
            c.fill(dx + cw * i as i32, dy + 4, 2, 100, FAINT);
        }
        let name = weekday(&d.date).unwrap_or_else(|| d.date.get(5..).unwrap_or(&d.date));
        c.center(Weight::Bold, name, 24.0, cx, dy + 28, MID);
        c.fit_center(
            Weight::Medium,
            &format!("{} / {}", n0(d.hi), n0(d.lo)),
            28.0,
            cx,
            dy + 64,
            cw - 8,
            INK,
        );
        c.fit_center(
            Weight::Regular,
            &format!("{} rain", pct0(d.precip_chance)),
            22.0,
            cx,
            dy + 92,
            cw - 8,
            MID,
        );
    }
}
