//! `datapad-probe sleep`: what powerd does once `preventScreenSaver` is 0 with a known frame on the
//! panel, and (opt-in) what a suspend does to the frame, the clocks, event0 and the framebuffer.

use crate::evdev::Nodes;
use crate::font::draw_text;
use crate::log::{fmt_event, Log};
use crate::sysx::{
    changed, classify_gap, fb_checksum, lipc_get, lipc_set, run_timeout, Clocks, GapKind,
};
use ::evdev::{EV_KEY, KEY_POWER};
use screen::{Rect, Screen, Surface, UpdateMode, Waveform, BLACK, WHITE};
use std::time::{Duration, Instant};

const POWERD: &str = "com.lab126.powerd";
const FB: &str = "/dev/fb0";
/// Candidate screensaver-image locations, listed read-only.
const SS_DIRS: [&str; 6] = [
    "/usr/share/blanket/screensaver",
    "/usr/share/blanket",
    "/mnt/us/screensaver",
    "/mnt/us/linkss",
    "/mnt/us/system/screensaver",
    "/var/local/screensaver",
];
/// Read-only powerd props logged at start and on every state change.
const PROPS: [&str; 4] = ["state", "isCharging", "battLevel", "preventScreenSaver"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Run `powerd_test -p` (simulates a power-button press inside powerd).
    PowerdTest,
    /// Write `mem` to `/sys/power/state` (a bare kernel suspend, bypassing powerd).
    Sysfs,
    /// Request nothing; the user presses the power key (or powerd idles into suspend).
    Natural,
}

pub fn parse_method(s: &str) -> Result<Method, String> {
    match s {
        "powerd-test" => Ok(Method::PowerdTest),
        "sysfs" => Ok(Method::Sysfs),
        "natural" => Ok(Method::Natural),
        o => Err(format!(
            "--method must be powerd-test, sysfs or natural, got {o:?}"
        )),
    }
}

pub struct Opts {
    pub seconds: u64,
    pub suspend: bool,
    pub method: Method,
    pub wake_wait: u64,
    /// Arm every `/sys/class/rtc/rtc*/wakealarm` this many seconds ahead before each suspend (0 = off).
    pub rtc_wake: u64,
    /// Suspend cycles to run back to back (drain measurement); at least 1.
    pub cycles: u64,
    /// Keep `preventScreenSaver` at its original value (the product holds 1) instead of setting 0.
    pub keep_prevent: bool,
}

/// Restores `preventScreenSaver` to its pre-run value on every exit path (including unwinding).
struct Restore {
    original: Option<String>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        if let Some(v) = &self.original {
            let r = lipc_set(POWERD, "preventScreenSaver", v);
            println!("restore: preventScreenSaver {v} -> {r:?}");
        }
    }
}

fn draw_frame<S: Screen>(scr: &mut S, log: &mut Log, tag: &str) -> Result<(), String> {
    let g = scr.geometry();
    let mut surf = Surface::new(g.width, g.height, WHITE);
    draw_text(&mut surf, "SLEEP PROBE FRAME", 20, 20, 4);
    draw_text(&mut surf, tag, 20, 120, 3);
    surf.fill_rect(Rect::new(0, 200, g.width, 100), BLACK);
    let full = Rect::new(0, 0, g.width, g.height);
    scr.present(&surf, full).map_err(|e| e.to_string())?;
    scr.send_update(full, Waveform::Gc16, UpdateMode::Full, 7001)
        .map_err(|e| e.to_string())?;
    let w = scr
        .wait(7001, Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    log.line(&format!(
        "frame drawn ({tag}) wait_ms={}",
        w.elapsed.as_millis()
    ));
    Ok(())
}

/// Checksum of the fixed region (the black bar, rows 200..300).
fn region_sum(stride: u32) -> String {
    match fb_checksum(FB, stride, 200, 100) {
        Ok(h) => format!("{h:016x}"),
        Err(e) => format!("ERR({e})"),
    }
}

/// Arms each RTC wake alarm `secs` ahead of its own clock, logging every step (probe: never fatal).
fn arm_rtc(log: &mut Log, secs: u64) {
    let Ok(dir) = std::fs::read_dir("/sys/class/rtc") else {
        log.line("rtc: no /sys/class/rtc");
        return;
    };
    let mut rtcs: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    rtcs.sort();
    for p in rtcs {
        let rd = |n: &str| std::fs::read_to_string(p.join(n)).map(|s| s.trim().to_string());
        let alarm = p.join("wakealarm");
        let now = rd("since_epoch");
        let armed = match now.as_ref().ok().and_then(|s| s.parse::<u64>().ok()) {
            Some(t) => std::fs::write(&alarm, "0")
                .and_then(|()| std::fs::write(&alarm, (t + secs).to_string()))
                .map_err(|e| e.to_string()),
            None => Err("no since_epoch".to_string()),
        };
        log.line(&format!(
            "rtc {}: name={:?} since_epoch={now:?} arm +{secs}s -> {armed:?} wakealarm={:?} wakeup={:?}",
            p.display(),
            rd("name"),
            rd("wakealarm"),
            rd("device/power/wakeup"),
        ));
    }
}

fn props_line() -> String {
    PROPS
        .iter()
        .map(|p| {
            format!(
                "{p}={}",
                lipc_get(POWERD, p).unwrap_or_else(|e| format!("<{e}>"))
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn list_dirs(log: &mut Log) {
    for d in SS_DIRS {
        match std::fs::read_dir(d) {
            Err(e) => log.line(&format!("screensaver dir {d}: {e}")),
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .flatten()
                    .map(|e| {
                        let sz = e.metadata().map_or(0, |m| m.len());
                        format!("{}({sz})", e.file_name().to_string_lossy())
                    })
                    .collect();
                names.sort();
                log.line(&format!(
                    "screensaver dir {d}: {} entries: {}",
                    names.len(),
                    names.join(" ")
                ));
            }
        }
    }
}

fn drain_events(nodes: &mut Nodes, log: &mut Log) -> bool {
    let (evs, errs) = nodes.poll();
    let mut power = false;
    for e in errs {
        log.line(&e);
    }
    for (node, ev) in evs {
        if ev.typ == EV_KEY && ev.code == KEY_POWER {
            power = true;
            log.line(&format!("POWER KEY {}", fmt_event(&node, &ev)));
        }
    }
    power
}

pub fn run<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    nodes: &mut Nodes,
    o: &Opts,
) -> Result<(), String> {
    let stride = scr.geometry().stride;
    log.line(&format!(
        "sleep probe: observe {}s, suspend={} method={:?} wake_wait={}s rtc_wake={}s cycles={} keep_prevent={}",
        o.seconds, o.suspend, o.method, o.wake_wait, o.rtc_wake, o.cycles, o.keep_prevent
    ));
    list_dirs(log);
    match run_timeout("lipc-probe", &["-v", POWERD], Duration::from_secs(5)) {
        Ok(t) => log.line(&format!("lipc-probe -v {POWERD}:\n{t}")),
        Err(e) => log.line(&format!("lipc-probe -v {POWERD}: {e}")),
    }
    let original = lipc_get(POWERD, "preventScreenSaver").ok();
    log.line(&format!("preventScreenSaver original={original:?}"));
    let _restore = Restore { original };

    draw_frame(scr, log, "phase A: observe")?;
    let base = region_sum(stride);
    log.line(&format!("baseline region checksum {base}"));
    if o.keep_prevent {
        log.line("keep-prevent: preventScreenSaver left as it was");
    } else {
        let r = lipc_set(POWERD, "preventScreenSaver", "0");
        log.line(&format!("set preventScreenSaver 0 -> {r:?}"));
    }

    // Phase A: poll powerd state once a second.
    let mut prev_state = None;
    let t0 = Instant::now();
    let mut last_sum = base.clone();
    while t0.elapsed() < Duration::from_secs(o.seconds) {
        let state = lipc_get(POWERD, "state").unwrap_or_else(|e| format!("<{e}>"));
        let sum = region_sum(stride);
        if changed(&mut prev_state, &state) {
            log.line(&format!(
                "TRANSITION state={state} region={sum} overwritten={} | {}",
                sum != base,
                props_line()
            ));
        } else if sum != last_sum {
            log.line(&format!(
                "region checksum changed {last_sum} -> {sum} (state={state})"
            ));
        }
        last_sum = sum;
        drain_events(nodes, log);
        std::thread::sleep(Duration::from_secs(1));
    }
    log.line(&format!(
        "phase A end: final {} region={} overwritten={}",
        props_line(),
        last_sum,
        last_sum != base
    ));

    if o.suspend {
        let n = o.cycles.max(1);
        for c in 1..=n {
            log.line(&format!("== cycle {c}/{n} | {}", props_line()));
            suspend_phase(scr, log, nodes, o, stride)?;
        }
        log.line(&format!("== cycles done | {}", props_line()));
    } else {
        log.line("suspend not requested (pass --suspend 1)");
    }
    Ok(())
}

fn suspend_phase<S: Screen>(
    scr: &mut S,
    log: &mut Log,
    nodes: &mut Nodes,
    o: &Opts,
    stride: u32,
) -> Result<(), String> {
    draw_frame(scr, log, "phase B: before suspend")?;
    let before = region_sum(stride);
    log.line(&format!("pre-suspend region checksum {before}"));
    if o.rtc_wake > 0 {
        arm_rtc(log, o.rtc_wake);
    }
    let req_clocks = Clocks::now();
    let req_at = Instant::now();
    log.line(&format!(
        "suspend request via {:?}; clocks real={} mono={} boot={:?}",
        o.method, req_clocks.real, req_clocks.mono, req_clocks.boot
    ));
    match o.method {
        Method::PowerdTest => {
            let r = run_timeout("powerd_test", &["-p"], Duration::from_secs(5));
            log.line(&format!("ran `powerd_test -p` -> {r:?}"));
        }
        Method::Sysfs => {
            let t = Instant::now();
            let r = std::fs::write("/sys/power/state", "mem");
            log.line(&format!(
                "wrote `mem` to /sys/power/state -> {r:?} (write blocked {} ms)",
                t.elapsed().as_millis()
            ));
        }
        Method::Natural => log.line("no request issued: press the power key to suspend"),
    }
    // From the request, not from now: a sysfs write blocks through the whole suspend and resume.
    let mut prev = req_clocks;
    let mut prev_state = None;
    let mut resumed: Option<Clocks> = None;
    while req_at.elapsed() < Duration::from_secs(o.wake_wait) {
        std::thread::sleep(Duration::from_millis(500));
        let now = Clocks::now();
        drain_events(nodes, log);
        match classify_gap(&prev, &now, 500, 3000) {
            GapKind::None => {}
            kind => {
                log.line(&format!(
                    "GAP {kind:?}: {} (mono advanced={})",
                    now.delta_str(&prev),
                    now.mono - prev.mono > 3500
                ));
                log.line(&format!(
                    "since request: {} wake_wall_s={}",
                    now.delta_str(&req_clocks),
                    (now.real - req_clocks.real) / 1000
                ));
                if kind == GapKind::Suspend {
                    resumed = Some(now);
                }
            }
        }
        prev = now;
        let state = lipc_get(POWERD, "state").unwrap_or_else(|e| format!("<{e}>"));
        if changed(&mut prev_state, &state) {
            log.line(&format!("state={state} | {}", props_line()));
        }
        if resumed.is_some() {
            break;
        }
    }
    let Some(woke) = resumed else {
        log.line("no suspend observed (no clock gap) within the wake wait");
        return Ok(());
    };
    // Post-resume checks.
    let (mut nodes2, errs) = Nodes::open_all();
    log.line(&format!(
        "post-resume: event nodes reopened={} errors={errs:?}",
        nodes2.files.len()
    ));
    let key_seen = {
        let t = Instant::now();
        let mut seen = false;
        while t.elapsed() < Duration::from_secs(5) && !seen {
            seen = drain_events(nodes, log) | drain_events(&mut nodes2, log);
            std::thread::sleep(Duration::from_millis(100));
        }
        seen
    };
    log.line(&format!(
        "post-resume: power key delivered within 5 s = {key_seen} (a key queued before this point is logged above)"
    ));
    let after = region_sum(stride);
    log.line(&format!(
        "post-resume region checksum {after} before={before} image_kept={}",
        after == before
    ));
    let g = scr.geometry();
    let r = scr
        .send_update(
            Rect::new(0, 320, g.width, 60),
            Waveform::Du,
            UpdateMode::Partial,
            7002,
        )
        .map_err(|e| e.to_string())
        .and_then(|_| {
            scr.wait(7002, Duration::from_secs(5))
                .map(|w| w.elapsed.as_millis())
                .map_err(|e| e.to_string())
        });
    log.line(&format!("post-resume fb update (DU partial) -> {r:?}"));
    log.line(&format!(
        "time to wake: wall {} s since request; resumed-sample real={} ; {}",
        (woke.real - req_clocks.real) / 1000,
        woke.real,
        props_line()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_parsing_is_strict() {
        assert_eq!(parse_method("sysfs"), Ok(Method::Sysfs));
        assert_eq!(parse_method("powerd-test"), Ok(Method::PowerdTest));
        assert!(parse_method("SYSFS").is_err());
    }
}
