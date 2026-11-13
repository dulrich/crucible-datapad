//! The measurement subcommands. Screen drawing is generic over `screen::Screen` so it is host-testable.

use crate::evdev::{self, Nodes, EV_ABS, EV_KEY};
use crate::font::{draw_text, DEFAULT_SCALE};
use crate::log::{fmt_event, unix_secs, Log};
use screen::{Rect, Screen, Surface, UpdateMode, Waveform, BLACK, WHITE};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);

/// OTA precondition: both `~` backups exist and both live binaries are gone.
pub fn ota_check(root: &Path) -> Result<(), Vec<String>> {
    let bin = root.join("usr/bin");
    let mut bad = Vec::new();
    for n in ["otaupd", "otav3"] {
        if !bin.join(format!("{n}~")).exists() {
            bad.push(format!(
                "{} is missing (blocked backup expected)",
                bin.join(format!("{n}~")).display()
            ));
        }
        if bin.join(n).exists() {
            bad.push(format!(
                "{} still exists (OTA not blocked)",
                bin.join(n).display()
            ));
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(bad)
    }
}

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
        let wall = unix_secs();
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

    fn temp_root(tag: &str, files: &[&str]) -> std::path::PathBuf {
        let r = std::env::temp_dir().join(format!("probe-ota-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("usr/bin")).unwrap();
        for f in files {
            std::fs::write(r.join("usr/bin").join(f), b"x").unwrap();
        }
        r
    }

    #[test]
    fn ota_check_all_four_combinations() {
        let ok = temp_root("ok", &["otaupd~", "otav3~"]);
        assert!(ota_check(&ok).is_ok());
        let live = temp_root("live", &["otaupd~", "otav3~", "otaupd"]);
        let e = ota_check(&live).unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("otaupd"));
        let nobak = temp_root("nobak", &["otaupd~"]);
        assert_eq!(ota_check(&nobak).unwrap_err().len(), 1);
        let stock = temp_root("stock", &["otaupd", "otav3"]);
        assert_eq!(ota_check(&stock).unwrap_err().len(), 4);
        assert!(ota_check(Path::new("/tmp/nonexistent-root")).is_err());
    }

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
    fn suspend_gap_math() {
        assert_eq!(suspend_gap((100, 50.0), (160, 110.0)), 0.0);
        assert_eq!(suspend_gap((100, 50.0), (460, 110.0)), 300.0);
        assert_eq!(parse_uptime("123.45 67.8\n"), Some(123.45));
        assert_eq!(parse_uptime(""), None);
    }
}
