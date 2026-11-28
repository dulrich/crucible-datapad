//! The measurement subcommands. Screen drawing is generic over `screen::Screen` so it is host-testable.

use crate::evdev::{self, Nodes};
use crate::font::{draw_text, DEFAULT_SCALE};
use crate::log::{fmt_event, Log};
use ::evdev::{EV_ABS, EV_KEY};
use feeds::cache::now_secs;
use screen::{Rect, Screen, Surface, UpdateMode, Waveform, BLACK, WHITE};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);

/// Every named waveform crossed with both update modes, in log order.
pub fn waveform_plan() -> Vec<(&'static str, Waveform, UpdateMode)> {
    const NAMED: [(&str, Waveform); 10] = [
        ("INIT", Waveform::Init),
        ("DU", Waveform::Du),
        ("GC16", Waveform::Gc16),
        ("GC16_FAST", Waveform::Gc16Fast),
        ("A2", Waveform::A2),
        ("GL16", Waveform::Gl16),
        ("GL16_FAST", Waveform::Gl16Fast),
        ("DU4", Waveform::Du4),
        ("REAGL", Waveform::Reagl),
        ("REAGLD", Waveform::Reagld),
    ];
    let mut v = Vec::new();
    for (n, w) in NAMED {
        v.push((n, w, UpdateMode::Partial));
        v.push((n, w, UpdateMode::Full));
    }
    v
}

fn mode_name(m: UpdateMode) -> &'static str {
    match m {
        UpdateMode::Partial => "PARTIAL",
        UpdateMode::Full => "FULL",
    }
}

fn fill_patch(s: &mut Surface, r: Rect, kind: u32) {
    match kind % 4 {
        0 => s.fill_rect(r, BLACK),
        1 => {
            for i in 0..r.w {
                let g = (i as u64 * 255 / r.w.max(1) as u64) as u8;
                s.fill_rect(Rect::new(r.x + i as i32, r.y, 1, r.h), g);
            }
        }
        2 => s.fill_rect(r, WHITE),
        _ => {
            s.fill_rect(r, WHITE);
            for cy in 0..r.h.div_ceil(16) {
                for cx in 0..r.w.div_ceil(16) {
                    if (cx + cy) % 2 == 0 {
                        let (w, h) = (16.min(r.w - cx * 16), 16.min(r.h - cy * 16));
                        s.fill_rect(
                            Rect::new(r.x + cx as i32 * 16, r.y + cy as i32 * 16, w, h),
                            BLACK,
                        );
                    }
                }
            }
        }
    }
}

/// One timed update: send, wait, log raw values and elapsed ms (or the error).
fn timed_update<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    label: &str,
    rect: Rect,
    wf: Waveform,
    mode: UpdateMode,
    marker: u32,
) {
    let t = Instant::now();
    let desc = format!("{label} waveform={} mode={}", wf.to_raw(), mode_name(mode));
    match scr.send_update(rect, wf, mode, marker) {
        Err(e) => log.line(&format!("{desc} send_error={e}")),
        Ok(sent) => match scr.wait(marker, WAIT_TIMEOUT) {
            Ok(w) => log.line(&format!(
                "{desc} send_ret={sent} wait_raw={} wait_ms={} total_ms={}",
                w.raw,
                w.elapsed.as_millis(),
                t.elapsed().as_millis()
            )),
            Err(e) => log.line(&format!(
                "{desc} send_ret={sent} wait_error={e} total_ms={}",
                t.elapsed().as_millis()
            )),
        },
    }
}

pub fn waveforms<S: Screen>(scr: &mut S, log: &mut Log, pause: Duration) -> Result<(), String> {
    let g = scr.geometry();
    let (w, h) = (g.width, g.height);
    let mut surf = Surface::new(w, h, WHITE);
    let full = Rect::new(0, 0, w, h);
    let label_h = 130u32;
    let patch = Rect::new(40, label_h as i32 + 10, w.saturating_sub(80), 300);
    let region = Rect::new(0, 0, w, label_h + 320);
    // Static grid of the four patch kinds below the test region.
    draw_text(&mut surf, "WAVEFORM TEST GRID", 20, 480, 3);
    let pw = w.saturating_sub(100) / 4;
    for k in 0..4u32 {
        fill_patch(
            &mut surf,
            Rect::new(20 + (k * (pw + 20)) as i32, 540, pw, 200),
            k,
        );
    }
    scr.present(&surf, full).map_err(|e| e.to_string())?;
    let mut marker = 100u32;
    timed_update(
        scr,
        log,
        "grid",
        full,
        Waveform::Gc16,
        UpdateMode::Full,
        marker,
    );
    let mut step = |scr: &mut S,
                    surf: &mut Surface,
                    log: &mut Log,
                    text: &str,
                    kind: u32,
                    wf: Waveform,
                    mode: UpdateMode,
                    tag: &str| {
        surf.fill_rect(Rect::new(0, 0, w, label_h), WHITE);
        draw_text(surf, text, 20, 10, 3);
        fill_patch(surf, patch, kind);
        marker += 1;
        let _ = scr.present(surf, region);
        timed_update(scr, log, tag, region, wf, mode, marker);
        sleep(pause);
    };
    let plan = waveform_plan();
    let n = plan.len();
    for (i, (name, wf, mode)) in plan.iter().enumerate() {
        let text = format!(
            "{name} {}\nSTEP {}/{n} RAW={}",
            mode_name(*mode),
            i + 1,
            wf.to_raw()
        );
        let tag = format!("step={} name={name}", i + 1);
        step(scr, &mut surf, log, &text, i as u32, *wf, *mode, &tag);
    }
    for i in 0..20u32 {
        let (name, wf) = if i < 10 {
            ("DU", Waveform::Du)
        } else {
            ("A2", Waveform::A2)
        };
        let text = format!("GHOST RUN {name} PARTIAL\nTOGGLE {}/20", i + 1);
        let kind = if i % 2 == 0 { 0 } else { 2 };
        step(
            scr,
            &mut surf,
            log,
            &text,
            kind,
            wf,
            UpdateMode::Partial,
            &format!("ghost={} name={name}", i + 1),
        );
    }
    step(
        scr,
        &mut surf,
        log,
        "GC16 FULL CLEAN-UP",
        2,
        Waveform::Gc16,
        UpdateMode::Full,
        "cleanup name=GC16",
    );
    Ok(())
}

/// Log one un-waited submit, with ms since the scenario start `t0`.
fn send_only<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    t0: Instant,
    tag: &str,
    rect: Rect,
    wf: Waveform,
    marker: u32,
) {
    let t = t0.elapsed().as_millis();
    match scr.send_update(rect, wf, UpdateMode::Partial, marker) {
        Ok(r) => log.line(&format!(
            "{tag} send marker={marker} waveform={} rect={},{},{}x{} send_ret={r} at_ms={t}",
            wf.to_raw(),
            rect.x,
            rect.y,
            rect.w,
            rect.h
        )),
        Err(e) => log.line(&format!(
            "{tag} send marker={marker} send_error={e} at_ms={t}"
        )),
    }
}

/// Wait on `marker` and log when it returned relative to `t0`, the wait's own duration and any error.
fn wait_only<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    t0: Instant,
    tag: &str,
    marker: u32,
    timeout: Duration,
) {
    let start = t0.elapsed().as_millis();
    match scr.wait(marker, timeout) {
        Ok(w) => log.line(&format!(
            "{tag} wait marker={marker} wait_raw={} wait_ms={} started_ms={start} returned_ms={}",
            w.raw,
            w.elapsed.as_millis(),
            t0.elapsed().as_millis()
        )),
        Err(e) => log.line(&format!(
            "{tag} wait marker={marker} wait_error={e} started_ms={start} returned_ms={}",
            t0.elapsed().as_millis()
        )),
    }
}

/// A numbered card: contrasting border, gray fill, black digit on its own white box.
fn card(s: &mut Surface, r: Rect, n: u32, gray: u8) {
    s.fill_rect(r, if gray < 128 { WHITE } else { BLACK });
    s.fill_rect(
        Rect::new(
            r.x + 6,
            r.y + 6,
            r.w.saturating_sub(12),
            r.h.saturating_sub(12),
        ),
        gray,
    );
    draw_text(s, &n.to_string(), r.x + 20, r.y + 20, 6);
}

/// Redraw the label band (waited, GC16 partial) so a photo shows which scenario is on screen.
fn overlap_label<S: Screen>(
    scr: &mut S,
    surf: &mut Surface,
    log: &mut Log,
    text: &str,
    marker: u32,
) {
    let band = Rect::new(0, 0, surf.width(), 130);
    surf.fill_rect(band, WHITE);
    draw_text(surf, text, 20, 10, 3);
    let _ = scr.present(surf, band);
    timed_update(
        scr,
        log,
        "label",
        band,
        Waveform::Gc16,
        UpdateMode::Partial,
        marker,
    );
}

/// Display-nowait spike: late waits on older markers after newer submits, un-waited overlapping
/// bursts, and waits on stale or never-sent markers. Leaves the final screen up for a photo and
/// writes the intended image to `expected` (PGM) when given.
pub fn overlap<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    pause: Duration,
    expected: Option<&std::path::Path>,
) -> Result<(), String> {
    let g = scr.geometry();
    let (w, h) = (g.width, g.height);
    let mut surf = Surface::new(w, h, WHITE);
    let full = Rect::new(0, 0, w, h);
    scr.present(&surf, full).map_err(|e| e.to_string())?;
    timed_update(
        scr,
        log,
        "clear",
        full,
        Waveform::Gc16,
        UpdateMode::Full,
        200,
    );
    let half = w.saturating_sub(120) / 2;
    let a = Rect::new(40, 160, half, 360);
    let b = Rect::new(80 + half as i32, 160, half, 360);

    // S1/S2: disjoint A, B, then A again; wait A1 late (after B and A2 were submitted).
    let cases = [
        ("S1 LATE WAIT SAME WF", Waveform::Gl16, Waveform::Gl16),
        ("S2 LATE WAIT DU THEN GL16", Waveform::Du, Waveform::Gl16),
    ];
    let mut m = 300u32;
    for (i, (name, wf1, wf2)) in cases.iter().enumerate() {
        overlap_label(
            scr,
            &mut surf,
            log,
            &format!("{name}\nEXPECT A=GRADIENT B=CHECKER"),
            m,
        );
        let tag = format!("s{}", i + 1);
        let t0 = Instant::now();
        let (ma1, mb, ma2) = (m + 1, m + 2, m + 3);
        fill_patch(&mut surf, a, 0);
        let _ = scr.present(&surf, a);
        send_only(scr, log, t0, &format!("{tag} A1"), a, *wf1, ma1);
        fill_patch(&mut surf, b, 3);
        let _ = scr.present(&surf, b);
        send_only(scr, log, t0, &format!("{tag} B"), b, *wf2, mb);
        fill_patch(&mut surf, a, 1);
        let _ = scr.present(&surf, a);
        send_only(scr, log, t0, &format!("{tag} A2"), a, *wf2, ma2);
        wait_only(scr, log, t0, &format!("{tag} A1"), ma1, WAIT_TIMEOUT);
        wait_only(scr, log, t0, &format!("{tag} B"), mb, WAIT_TIMEOUT);
        wait_only(scr, log, t0, &format!("{tag} A2"), ma2, WAIT_TIMEOUT);
        sleep(pause);
        // reset A and B to white for the next case; the last case stays up for the photo
        if i + 1 < cases.len() {
            surf.fill_rect(Rect::new(0, 140, w, 400), WHITE);
            let _ = scr.present(&surf, Rect::new(0, 140, w, 400));
            timed_update(
                scr,
                log,
                &format!("{tag} reset"),
                Rect::new(0, 140, w, 400),
                Waveform::Gc16,
                UpdateMode::Partial,
                m + 4,
            );
        }
        m += 10;
    }

    // S3/S4: eight overlapping cards, no wait between submits; then wait every marker in order.
    let bursts = [
        ("S3 BURST GL16 X8 NO WAIT", [Waveform::Gl16; 2]),
        (
            "S4 BURST DU/GL16 X8 NO WAIT",
            [Waveform::Du, Waveform::Gl16],
        ),
    ];
    let top = 560i32;
    let area_h = h.saturating_sub(top as u32 + 20) / 2;
    for (j, (name, wfs)) in bursts.iter().enumerate() {
        overlap_label(
            scr,
            &mut surf,
            log,
            &format!("{name}\nEXPECT CARDS 1-8 STACKED, 8 ON TOP"),
            m,
        );
        let tag = format!("s{}", j + 3);
        let y = top + (j as u32 * area_h) as i32;
        let cw = w.saturating_sub(80 + 7 * 70).min(area_h.saturating_sub(40));
        let t0 = Instant::now();
        for k in 0..8u32 {
            let r = Rect::new(40 + (k * 70) as i32, y + (k * 8) as i32, cw, cw);
            let gray = [BLACK, 200, 64, WHITE, 140, 30, 230, 100][k as usize];
            card(&mut surf, r, k + 1, gray);
            let _ = scr.present(&surf, r);
            let wf = wfs[(k % 2) as usize];
            send_only(
                scr,
                log,
                t0,
                &format!("{tag} card{}", k + 1),
                r,
                wf,
                m + 1 + k,
            );
        }
        for k in 0..8u32 {
            wait_only(
                scr,
                log,
                t0,
                &format!("{tag} card{}", k + 1),
                m + 1 + k,
                WAIT_TIMEOUT,
            );
        }
        sleep(pause);
        m += 20;
    }

    // S5: wait on a long-completed marker, then on one never sent.
    overlap_label(
        scr,
        &mut surf,
        log,
        "S5 STALE / UNSENT MARKER WAITS\nPHOTOGRAPH THE SCREEN NOW",
        m,
    );
    let t0 = Instant::now();
    wait_only(scr, log, t0, "s5 stale", 301, Duration::from_secs(2));
    wait_only(scr, log, t0, "s5 unsent", 9999, Duration::from_secs(2));
    if let Some(p) = expected {
        match surf.write_pgm(p) {
            Ok(()) => log.line(&format!("expected image {}", p.display())),
            Err(e) => log.line(&format!("expected image error={e}")),
        }
    }
    Ok(())
}

pub const TAKEOVER_TEXT: &str = "DATAPAD TAKEOVER OK\nTAP TO RESTORE";

pub fn takeover_screen<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    timeout: Duration,
    nodes: &mut Nodes,
) -> Result<(), String> {
    let g = scr.geometry();
    let mut surf = Surface::new(g.width, g.height, WHITE);
    draw_text(
        &mut surf,
        TAKEOVER_TEXT,
        40,
        g.height as i32 / 3,
        DEFAULT_SCALE,
    );
    let full = Rect::new(0, 0, g.width, g.height);
    scr.present(&surf, full).map_err(|e| e.to_string())?;
    timed_update(
        scr,
        log,
        "takeover",
        full,
        Waveform::Gc16,
        UpdateMode::Full,
        1,
    );
    log.line(&format!(
        "waiting up to {}s for EV_KEY/EV_ABS",
        timeout.as_secs()
    ));
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        let (evs, errs) = nodes.poll();
        for e in errs {
            log.line(&e);
        }
        if let Some((n, e)) = evs.iter().find(|(_, e)| e.typ == EV_KEY || e.typ == EV_ABS) {
            log.line(&format!("ended by input: {}", fmt_event(n, e)));
            return Ok(());
        }
        sleep(POLL);
    }
    log.line("ended by timeout");
    Ok(())
}

pub fn input<S: Screen>(scr: &mut S, log: &mut Log, seconds: u64) -> Result<(), String> {
    let (mut nodes, errs) = Nodes::open_all();
    for e in errs {
        log.line(&e);
    }
    for (p, f) in &nodes.files {
        for l in evdev::describe(p, f) {
            log.line(&l);
        }
    }
    let g = scr.geometry();
    let mut surf = Surface::new(g.width, g.height, WHITE);
    draw_text(
        &mut surf,
        "TAP TOP-LEFT,\nTHEN BOTTOM-RIGHT,\nTHEN PRESS POWER",
        40,
        g.height as i32 / 4,
        4,
    );
    let full = Rect::new(0, 0, g.width, g.height);
    scr.present(&surf, full).map_err(|e| e.to_string())?;
    timed_update(
        scr,
        log,
        "prompt",
        full,
        Waveform::Gc16,
        UpdateMode::Full,
        1,
    );
    log.line(&format!(
        "recording {seconds}s from {} nodes",
        nodes.files.len()
    ));
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut count = 0u64;
    while Instant::now() < end {
        let (evs, errs) = nodes.poll();
        for e in errs {
            log.line(&e);
        }
        for (n, e) in evs {
            count += 1;
            log.line(&fmt_event(&n, &e));
        }
        sleep(POLL);
    }
    log.line(&format!("recorded {count} events"));
    Ok(())
}

pub fn parse_uptime(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse().ok()
}

/// Seconds the wall clock advanced beyond uptime between two samples (positive suggests suspend).
pub fn suspend_gap(prev: (u64, f64), now: (u64, f64)) -> f64 {
    (now.0 as f64 - prev.0 as f64) - (now.1 - prev.1)
}

pub fn sample(log: &mut Log, minutes: u64) {
    let mut prev: Option<(u64, f64)> = None;
    for i in 0..=minutes {
        let wall = now_secs();
        let up = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| parse_uptime(&s));
        let mut caps = Vec::new();
        if let Ok(d) = std::fs::read_dir("/sys/class/power_supply") {
            for e in d.filter_map(|e| e.ok()) {
                if let Ok(c) = std::fs::read_to_string(e.path().join("capacity")) {
                    caps.push(format!("{}={}", e.file_name().to_string_lossy(), c.trim()));
                }
            }
        }
        let gap = match (prev, up) {
            (Some(p), Some(u)) => format!("{:.1}", suspend_gap(p, (wall, u))),
            _ => "n/a".into(),
        };
        log.line(&format!(
            "sample {i}/{minutes} wall={wall} uptime={} capacity=[{}] wall_minus_uptime_delta_s={gap}",
            up.map_or("n/a".into(), |u| format!("{u:.2}")),
            caps.join(" ")
        ));
        if let Some(u) = up {
            prev = Some((wall, u));
        }
        if i < minutes {
            sleep(Duration::from_secs(60));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screen::Software;

    #[test]
    fn plan_covers_every_waveform_and_mode() {
        let p = waveform_plan();
        assert_eq!(p.len(), 20);
        for raw in 0..10 {
            for m in [UpdateMode::Partial, UpdateMode::Full] {
                assert!(p.iter().any(|(_, w, pm)| w.to_raw() == raw && *pm == m));
            }
        }
    }

    #[test]
    fn waveforms_run_on_software_backend() {
        let mut s = Software::new(200, 800);
        let mut log = Log::stdout_only();
        waveforms(&mut s, &mut log, Duration::ZERO).unwrap();
        // grid + 20 plan + 20 ghost + cleanup
        assert_eq!(s.updates().len(), 42);
    }

    #[test]
    fn overlap_runs_on_software_backend() {
        let mut s = Software::new(1072, 1448);
        let mut log = Log::stdout_only();
        overlap(&mut s, &mut log, Duration::ZERO, None).unwrap();
        // clear + S1 (label + 3 + reset) + S2 (label + 3) + 2 x (label + 8) + S5 label
        assert_eq!(s.updates().len(), 1 + 5 + 4 + 2 * 9 + 1);
        let markers: Vec<u32> = s.updates().iter().map(|u| u.marker).collect();
        let mut dedup = markers.clone();
        dedup.sort_unstable();
        dedup.dedup();
        assert_eq!(dedup.len(), markers.len(), "markers are unique");
    }

    #[test]
    fn suspend_gap_math() {
        assert_eq!(suspend_gap((100, 50.0), (160, 110.0)), 0.0);
        assert_eq!(suspend_gap((100, 50.0), (460, 110.0)), 300.0);
        assert_eq!(parse_uptime("123.45 67.8\n"), Some(123.45));
        assert_eq!(parse_uptime(""), None);
    }
}
