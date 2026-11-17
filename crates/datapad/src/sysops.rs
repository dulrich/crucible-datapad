//! Takeover and restore of the stock UI (measured coexist recipe), behind [`SystemOps`] for host tests.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::config::UsbMode;
use crate::logf;

pub const PILLOW: &str = "com.lab126.pillow";
pub const POWERD: &str = "com.lab126.powerd";
/// Raw sysfs brightness; `0` is fully dark, any `flIntensity` write rewrites it (findings doc
/// `references/kindle-pw3-backlight-off-2026-11-13.md`).
pub const BACKLIGHT_BRIGHTNESS: &str = "/sys/class/backlight/max77696-bl/brightness";
pub const APPMGRD: &str = "com.lab126.appmgrd";
pub const HOME_APP: &str = "app://com.lab126.booklet.home";
pub const FB: &str = "/dev/fb0";
pub const FB_DUMP: &str = "/tmp/datapad-fb.dump";
pub const FBINK: &str = "/mnt/us/libkh/bin/fbink";
pub const TOUCH: &str = "/dev/input/event1";
/// Kernel suspend control; `mem` blocks until resume (spike `references/kindle-pw3-suspend-spike-2026-11-15.md`).
pub const POWER_STATE: &str = "/sys/power/state";
/// Loaded kernel modules; the Wi-Fi driver (`ath6kl_sdio`) is the last thing a radio-off teardown unloads.
pub const PROC_MODULES: &str = "/proc/modules";

/// Whether `/proc/modules` text lists the Wi-Fi driver: any line whose first whitespace field starts
/// with `ath6kl`. Only the first field counts: `cfg80211`'s line lists `ath6kl_sdio` as a user.
pub fn driver_loaded(modules: &str) -> bool {
    modules.lines().any(|l| {
        l.split_whitespace()
            .next()
            .is_some_and(|m| m.starts_with("ath6kl"))
    })
}

pub trait SystemOps {
    fn lipc_set(&mut self, publisher: &str, prop: &str, value: &str) -> Result<(), String>;
    fn lipc_get(&mut self, publisher: &str, prop: &str) -> Result<String, String>;
    /// `killall -<sig> <name>`, sig "STOP" or "CONT".
    fn killall(&mut self, sig: &str, name: &str) -> Result<(), String>;
    fn fb_save(&mut self) -> Result<(), String>;
    fn fb_restore(&mut self) -> Result<(), String>;
    /// `fbink -s`: full refresh of whatever is in the fb.
    fn fbink_full(&mut self) -> Result<(), String>;
    /// EVIOCGRAB the touch node (true) or release it (false).
    fn grab(&mut self, on: bool) -> Result<(), String>;
    /// Write the pre-session `flIntensity` snapshot atomically (real: [`LIGHT_FILE`]).
    fn light_snapshot_write(&mut self, level: u8) -> Result<(), String>;
    /// The snapshot, if a valid one exists.
    fn light_snapshot_read(&mut self) -> Option<u8>;
    /// Remove the snapshot (absent is fine).
    fn light_snapshot_remove(&mut self) -> Result<(), String>;
    /// Write `0` to the sysfs backlight brightness: fully dark (`flIntensity 0` leaves a faint glow).
    fn backlight_off(&mut self) -> Result<(), String>;
    /// Suspend to RAM (real: write `mem` to [`POWER_STATE`]); returns after resume.
    fn suspend(&mut self) -> Result<(), String>;
    /// Whether the Wi-Fi driver is loaded (real: [`PROC_MODULES`]); an unreadable file counts as loaded.
    fn wifi_driver_loaded(&mut self) -> bool;
    /// The Bookshelf list query's raw output (real: [`crate::bookshelf::run_query`], read-only
    /// `sqlite3` on `cc.db`). Fakes that never list books keep this default error.
    fn books_query(&mut self) -> Result<String, String> {
        Err("books_query: not available".into())
    }
}

fn step(name: &str, r: Result<(), String>) -> bool {
    match r {
        Ok(()) => {
            logf!("{name}: ok");
            true
        }
        Err(e) => {
            logf!("{name}: FAILED: {e}");
            false
        }
    }
}

/// Highest `flIntensity` the snapshot accepts (measured range 0..=25).
pub const FL_MAX: u8 = 25;

/// Parse a `flIntensity` reading; anything outside `0..=FL_MAX` is invalid.
pub fn parse_level(s: &str) -> Option<u8> {
    s.trim().parse::<u8>().ok().filter(|v| *v <= FL_MAX)
}

/// Snapshot the pre-session `flIntensity` into the light file. Never fails the takeover: a failed read
/// or write is logged and light control is off for the session (returns false).
fn snapshot_light(ops: &mut dyn SystemOps) -> bool {
    let level = match ops.lipc_get(POWERD, "flIntensity") {
        Ok(s) => match parse_level(&s) {
            Some(v) => v,
            None => {
                logf!("light snapshot: flIntensity {s:?} invalid; light control off");
                return false;
            }
        },
        Err(e) => {
            logf!("light snapshot: read FAILED: {e}; light control off");
            return false;
        }
    };
    match ops.light_snapshot_write(level) {
        Ok(()) => {
            logf!("light snapshot: {level}");
            true
        }
        Err(e) => {
            logf!("light snapshot: write FAILED: {e}; light control off");
            false
        }
    }
}

/// Light handling. With `ok`: sets `flIntensity` to `level`, then on away or at level 0 (the dark
/// preset) also writes sysfs brightness 0 (fully dark; `flIntensity 0` alone leaves a faint glow); any
/// other level's `flIntensity` write turns the light back on. Failures are logged, never fatal.
/// Without `ok` (no valid snapshot) light control is off.
pub fn apply_away_light(ops: &mut dyn SystemOps, ok: bool, away: bool, level: u8) {
    if !ok {
        logf!("light {level}: skipped (no valid snapshot, control off)");
        return;
    }
    match ops.lipc_set(POWERD, "flIntensity", &level.to_string()) {
        Ok(()) => logf!("light: flIntensity {level}"),
        Err(e) => logf!("light: flIntensity {level} FAILED: {e}"),
    }
    if away || level == 0 {
        match ops.backlight_off() {
            Ok(()) => logf!("light: backlight off (sysfs)"),
            Err(e) => logf!("light: backlight off FAILED: {e}"),
        }
    }
}

/// Takeover, pinned order: remove any stale light snapshot → pillow disable → STOP awesome → [STOP volumd]
/// → preventScreenSaver 1 → light snapshot → save fb → grab touch. `volumd` is stopped only in
/// [`UsbMode::Button`] (frozen, it cannot export the drive while a host is plugged; restore CONTs it);
/// in [`UsbMode::Handback`] it stays live.
/// Stops at the first failure and returns it (the caller then restores); a failed light snapshot is not a
/// failure. `Ok(light_ok)`.
pub fn takeover(ops: &mut dyn SystemOps, mode: UsbMode) -> Result<bool, String> {
    // E2: a snapshot left by an earlier session must never be restored by this one.
    step("remove stale light snapshot", ops.light_snapshot_remove());
    let r = ops.lipc_set(PILLOW, "disableEnablePillow", "disable");
    step("pillow disable", r.clone());
    r?;
    let r = ops.killall("STOP", "awesome");
    step("STOP awesome", r.clone());
    r?;
    if mode == UsbMode::Button {
        let r = ops.killall("STOP", "volumd");
        step("STOP volumd", r.clone());
        r?;
    }
    let r = ops.lipc_set(POWERD, "preventScreenSaver", "1");
    step("preventScreenSaver 1", r.clone());
    r?;
    let light_ok = snapshot_light(ops);
    type Step = fn(&mut dyn SystemOps) -> Result<(), String>;
    let steps: [(&str, Step); 2] = [
        ("fb save", |o| o.fb_save()),
        ("grab touch", |o| o.grab(true)),
    ];
    for (name, f) in steps {
        let r = f(ops);
        step(name, r.clone());
        r?;
    }
    Ok(light_ok)
}

/// Restore, pinned order, every step attempted even after failures; runs at most once per `done` flag.
/// Returns false when it had already run. Touch release goes first so the thawed UI gets input; the
/// light goes back (only from a valid snapshot of this session, which is then removed) right after
/// preventScreenSaver 0.
pub fn restore(ops: &mut dyn SystemOps, done: &AtomicBool) -> bool {
    if done.swap(true, Ordering::SeqCst) {
        return false;
    }
    logf!("restore: begin");
    step("release touch", ops.grab(false));
    step(
        "preventScreenSaver 0",
        ops.lipc_set(POWERD, "preventScreenSaver", "0"),
    );
    // The lipc flIntensity write below also undoes `backlight_off` (measured, findings doc
    // references/kindle-pw3-backlight-off-2026-11-13.md); no separate knob-undo write is needed.
    match ops.light_snapshot_read() {
        Some(v) => {
            step(
                &format!("light restore {v}"),
                ops.lipc_set(POWERD, "flIntensity", &v.to_string()),
            );
            step("remove light snapshot", ops.light_snapshot_remove());
        }
        None => logf!("light restore: no snapshot, skipped"),
    }
    step("fb restore", ops.fb_restore());
    step("fbink -s", ops.fbink_full());
    step("CONT awesome", ops.killall("CONT", "awesome"));
    step("CONT volumd", ops.killall("CONT", "volumd"));
    step(
        "pillow enable",
        ops.lipc_set(PILLOW, "disableEnablePillow", "enable"),
    );
    step("appmgrd home", ops.lipc_set(APPMGRD, "start", HOME_APP));
    logf!("restore: done");
    true
}

// ---- real implementation ----

/// The grabbed touch node, opened once per process; the input thread reads a clone of it.
static TOUCH_FILE: OnceLock<File> = OnceLock::new();

pub fn touch_file() -> Option<&'static File> {
    TOUCH_FILE.get()
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let s = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if s.success() {
        Ok(())
    } else {
        Err(format!("{cmd} {} exited {s}", args.join(" ")))
    }
}

fn copy(from: &str, to: &str) -> Result<(), String> {
    let mut src = File::open(from).map_err(|e| format!("open {from}: {e}"))?;
    let mut dst = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(to != FB)
        .open(to)
        .map_err(|e| format!("open {to}: {e}"))?;
    let n = io::copy(&mut src, &mut dst).map_err(|e| format!("copy {from} -> {to}: {e}"))?;
    if n == 0 {
        return Err(format!("copy {from} -> {to}: 0 bytes"));
    }
    Ok(())
}

/// Pre-session `flIntensity` snapshot, shared with the watchdog through the file only.
pub const LIGHT_FILE: &str = "/tmp/datapad.light";

pub fn read_light_file(path: &Path) -> Option<u8> {
    parse_level(&std::fs::read_to_string(path).ok()?)
}

pub fn remove_light_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

pub struct RealOps;

impl SystemOps for RealOps {
    fn lipc_set(&mut self, publisher: &str, prop: &str, value: &str) -> Result<(), String> {
        run("lipc-set-prop", &[publisher, prop, value])
    }

    fn lipc_get(&mut self, publisher: &str, prop: &str) -> Result<String, String> {
        let o = Command::new("lipc-get-prop")
            .args([publisher, prop])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("lipc-get-prop: {e}"))?;
        if !o.status.success() {
            return Err(format!(
                "lipc-get-prop {publisher} {prop} exited {}",
                o.status
            ));
        }
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn killall(&mut self, sig: &str, name: &str) -> Result<(), String> {
        run("killall", &[&format!("-{sig}"), name])
    }

    fn fb_save(&mut self) -> Result<(), String> {
        copy(FB, FB_DUMP)
    }

    fn fb_restore(&mut self) -> Result<(), String> {
        match std::fs::metadata(FB_DUMP) {
            Ok(m) if m.len() > 0 => copy(FB_DUMP, FB),
            _ => Err(format!("{FB_DUMP} missing or empty")),
        }
    }

    fn fbink_full(&mut self) -> Result<(), String> {
        run(FBINK, &["-s"])
    }

    fn grab(&mut self, on: bool) -> Result<(), String> {
        let f = if on {
            if TOUCH_FILE.get().is_none() {
                let f = File::open(TOUCH).map_err(|e| format!("open {TOUCH}: {e}"))?;
                let _ = TOUCH_FILE.set(f);
            }
            TOUCH_FILE.get()
        } else {
            match TOUCH_FILE.get() {
                Some(f) => Some(f),
                None => return Ok(()), // never grabbed in this process (e.g. the watchdog)
            }
        };
        let Some(f) = f else {
            return Err("touch node unavailable".into());
        };
        let r = evdev::grab(f.as_raw_fd(), on);
        if r < 0 {
            Err(format!("EVIOCGRAB {on}: {}", io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    fn light_snapshot_write(&mut self, level: u8) -> Result<(), String> {
        let p = Path::new(LIGHT_FILE);
        feeds::cache::write_atomic(p, format!("{level}\n").as_bytes())
            .map_err(|e| format!("write {}: {e}", p.display()))
    }

    fn light_snapshot_read(&mut self) -> Option<u8> {
        read_light_file(Path::new(LIGHT_FILE))
    }

    fn light_snapshot_remove(&mut self) -> Result<(), String> {
        remove_light_file(Path::new(LIGHT_FILE))
    }

    fn backlight_off(&mut self) -> Result<(), String> {
        std::fs::write(BACKLIGHT_BRIGHTNESS, "0")
            .map_err(|e| format!("write {BACKLIGHT_BRIGHTNESS}: {e}"))
    }

    fn suspend(&mut self) -> Result<(), String> {
        std::fs::write(POWER_STATE, "mem").map_err(|e| format!("write {POWER_STATE}: {e}"))
    }

    fn wifi_driver_loaded(&mut self) -> bool {
        match std::fs::read_to_string(PROC_MODULES) {
            Ok(t) => driver_loaded(&t),
            Err(e) => {
                logf!("read {PROC_MODULES}: {e}; counting the wi-fi driver as loaded");
                true
            }
        }
    }

    fn books_query(&mut self) -> Result<String, String> {
        crate::bookshelf::run_query()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Records calls; `fail` lists calls that error; `values` answers `lipc_get` by prop (else
    /// "active"); `snapshot` is the in-memory light file.
    #[derive(Default)]
    pub struct Fake {
        pub calls: Vec<String>,
        pub fail: Vec<String>,
        pub values: Vec<(&'static str, &'static str)>,
        pub snapshot: Option<u8>,
        /// What `wifi_driver_loaded` reports (a call listed in `fail` reports loaded).
        pub driver_loaded: bool,
        /// What `books_query` answers (`None`: an error).
        pub books: Option<String>,
    }

    impl Fake {
        fn rec(&mut self, c: String) -> Result<(), String> {
            let failed = self.fail.contains(&c);
            self.calls.push(c.clone());
            if failed {
                Err(format!("{c} failed"))
            } else {
                Ok(())
            }
        }
        fn lit(level: &'static str) -> Fake {
            Fake {
                values: vec![("flIntensity", level)],
                ..Fake::default()
            }
        }
    }

    impl SystemOps for Fake {
        fn lipc_set(&mut self, p: &str, k: &str, v: &str) -> Result<(), String> {
            self.rec(format!("set {p} {k} {v}"))
        }
        fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
            self.rec(format!("get {p} {k}"))?;
            let v = self.values.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
            Ok(v.unwrap_or("active").into())
        }
        fn killall(&mut self, s: &str, n: &str) -> Result<(), String> {
            self.rec(format!("killall -{s} {n}"))
        }
        fn fb_save(&mut self) -> Result<(), String> {
            self.rec("fb save".into())
        }
        fn fb_restore(&mut self) -> Result<(), String> {
            self.rec("fb restore".into())
        }
        fn fbink_full(&mut self) -> Result<(), String> {
            self.rec("fbink -s".into())
        }
        fn grab(&mut self, on: bool) -> Result<(), String> {
            self.rec(format!("grab {on}"))
        }
        fn light_snapshot_write(&mut self, level: u8) -> Result<(), String> {
            self.rec(format!("snapshot write {level}"))?;
            self.snapshot = Some(level);
            Ok(())
        }
        fn light_snapshot_read(&mut self) -> Option<u8> {
            self.snapshot
        }
        fn light_snapshot_remove(&mut self) -> Result<(), String> {
            self.rec("snapshot remove".into())?;
            self.snapshot = None;
            Ok(())
        }
        fn backlight_off(&mut self) -> Result<(), String> {
            self.rec("backlight off".into())
        }
        fn suspend(&mut self) -> Result<(), String> {
            self.rec("suspend".into())
        }
        fn wifi_driver_loaded(&mut self) -> bool {
            self.rec("wifi driver".into()).is_err() || self.driver_loaded
        }
        fn books_query(&mut self) -> Result<String, String> {
            self.books.clone().ok_or_else(|| "no books".to_string())
        }
    }

    pub const RESTORE: [&str; 8] = [
        "grab false",
        "set com.lab126.powerd preventScreenSaver 0",
        "fb restore",
        "fbink -s",
        "killall -CONT awesome",
        "killall -CONT volumd",
        "set com.lab126.pillow disableEnablePillow enable",
        "set com.lab126.appmgrd start app://com.lab126.booklet.home",
    ];

    /// RESTORE with the light steps after preventScreenSaver 0.
    fn restore_with_light(v: u8) -> Vec<String> {
        let mut r: Vec<String> = RESTORE.iter().map(|s| s.to_string()).collect();
        r.insert(2, format!("set com.lab126.powerd flIntensity {v}"));
        r.insert(3, "snapshot remove".into());
        r
    }

    #[test]
    fn proc_modules_parsing() {
        let loaded = "ath6kl_sdio 123456 0 - Live 0x0\ncfg80211 200000 1 ath6kl_sdio, Live 0x0\n";
        assert!(driver_loaded(loaded));
        // cfg80211 lists ath6kl_sdio as a user only: the driver itself is gone.
        assert!(!driver_loaded(
            "cfg80211 200000 1 ath6kl_sdio, Live 0x0\nmmc_core 1 0 - Live 0x0\n"
        ));
        assert!(!driver_loaded(""));
    }

    #[test]
    fn takeover_order() {
        let mut f = Fake::lit("7");
        assert_eq!(takeover(&mut f, UsbMode::Handback), Ok(true));
        assert_eq!(
            f.calls,
            [
                "snapshot remove",
                "set com.lab126.pillow disableEnablePillow disable",
                "killall -STOP awesome",
                "set com.lab126.powerd preventScreenSaver 1",
                "get com.lab126.powerd flIntensity",
                "snapshot write 7",
                "fb save",
                "grab true",
            ]
        );
    }

    #[test]
    fn takeover_stops_at_first_failure() {
        let mut f = Fake {
            fail: vec!["set com.lab126.powerd preventScreenSaver 1".into()],
            ..Fake::default()
        };
        assert!(takeover(&mut f, UsbMode::Handback).is_err());
        assert_eq!(f.calls.len(), 4);
        assert!(
            !f.calls.iter().any(|c| c.contains("volumd")),
            "volumd never stopped"
        );
    }

    #[test]
    fn button_mode_stops_volumd_after_awesome_and_restore_conts_it() {
        let mut f = Fake::lit("7");
        assert_eq!(takeover(&mut f, UsbMode::Button), Ok(true));
        assert_eq!(
            f.calls[2..4],
            ["killall -STOP awesome", "killall -STOP volumd"]
        );
        assert_eq!(f.calls.len(), 9);
        // A failure after the STOP: the caller restores, which CONTs volumd.
        let mut f = Fake {
            fail: vec!["fb save".into()],
            ..Fake::lit("7")
        };
        assert!(takeover(&mut f, UsbMode::Button).is_err());
        assert!(f.calls.contains(&"killall -STOP volumd".to_string()));
        f.calls.clear();
        restore(&mut f, &AtomicBool::new(false));
        assert!(f.calls.contains(&"killall -CONT volumd".to_string()));
        // STOP volumd failing fails the takeover like STOP awesome.
        let mut f = Fake {
            fail: vec!["killall -STOP volumd".into()],
            ..Fake::default()
        };
        assert!(takeover(&mut f, UsbMode::Button).is_err());
        assert_eq!(f.calls.len(), 4);
    }

    #[test]
    fn restore_order_and_idempotent() {
        let mut f = Fake::default();
        let done = AtomicBool::new(false);
        assert!(restore(&mut f, &done));
        assert_eq!(f.calls, RESTORE);
        assert!(!restore(&mut f, &done));
        assert_eq!(f.calls.len(), RESTORE.len());
    }

    #[test]
    fn restore_continues_after_failures() {
        let mut f = Fake {
            fail: vec!["fb restore".into(), "killall -CONT awesome".into()],
            ..Fake::default()
        };
        assert!(restore(&mut f, &AtomicBool::new(false)));
        assert_eq!(f.calls, RESTORE);
    }

    #[test]
    fn e2a_stale_snapshot_never_restored() {
        let mut f = Fake {
            snapshot: Some(20),
            fail: vec!["set com.lab126.pillow disableEnablePillow disable".into()],
            ..Fake::lit("7")
        };
        assert!(takeover(&mut f, UsbMode::Handback).is_err());
        assert_eq!(
            f.calls[0], "snapshot remove",
            "stale removal is the first action"
        );
        f.calls.clear();
        restore(&mut f, &AtomicBool::new(false));
        assert_eq!(f.calls, RESTORE);
        assert!(!f.calls.iter().any(|c| c.contains("flIntensity")));
    }

    #[test]
    fn e2b_failed_snapshot_disables_light_and_restore_skips_it() {
        for mut f in [
            Fake::lit("26"),
            Fake::lit("dim"),
            Fake {
                fail: vec!["get com.lab126.powerd flIntensity".into()],
                ..Fake::default()
            },
        ] {
            assert_eq!(
                takeover(&mut f, UsbMode::Handback),
                Ok(false),
                "session continues"
            );
            assert!(!f.calls.iter().any(|c| c.starts_with("snapshot write")));
            assert_eq!(f.calls.last().map(String::as_str), Some("grab true"));
            f.calls.clear();
            restore(&mut f, &AtomicBool::new(false));
            assert_eq!(f.calls, RESTORE);
        }
    }

    #[test]
    fn e2c_partial_takeover_restores_snapshot() {
        let mut f = Fake {
            fail: vec!["fb save".into()],
            ..Fake::lit("12")
        };
        assert!(takeover(&mut f, UsbMode::Handback).is_err());
        f.calls.clear();
        restore(&mut f, &AtomicBool::new(false));
        assert_eq!(f.calls, restore_with_light(12));
    }

    #[test]
    fn e2d_normal_restore_then_watchdog_restore_skips_light() {
        let mut f = Fake::lit("3");
        assert_eq!(takeover(&mut f, UsbMode::Handback), Ok(true));
        f.calls.clear();
        assert!(restore(&mut f, &AtomicBool::new(false)));
        assert_eq!(f.calls, restore_with_light(3));
        assert_eq!(f.snapshot, None);
        // The watchdog's own restore (fresh flag) after the primary's.
        f.calls.clear();
        assert!(restore(&mut f, &AtomicBool::new(false)));
        assert_eq!(f.calls, RESTORE);
    }

    #[test]
    fn away_light_sets_intensity_then_backlight_off() {
        let mut f = Fake::default();
        apply_away_light(&mut f, true, true, 0);
        assert_eq!(
            f.calls,
            ["set com.lab126.powerd flIntensity 0", "backlight off"]
        );
    }

    #[test]
    fn level_zero_is_fully_off_when_not_away() {
        let mut f = Fake::default();
        apply_away_light(&mut f, true, false, 0);
        assert_eq!(
            f.calls,
            ["set com.lab126.powerd flIntensity 0", "backlight off"]
        );
    }

    #[test]
    fn back_light_sets_intensity_only() {
        let mut f = Fake::default();
        apply_away_light(&mut f, true, false, 7);
        assert_eq!(f.calls, ["set com.lab126.powerd flIntensity 7"]);
    }

    #[test]
    fn light_without_snapshot_does_nothing() {
        let mut f = Fake::default();
        apply_away_light(&mut f, false, true, 0);
        apply_away_light(&mut f, false, false, 7);
        assert!(f.calls.is_empty());
    }

    #[test]
    fn away_light_failure_is_not_fatal_and_still_goes_dark() {
        let mut f = Fake {
            fail: vec!["set com.lab126.powerd flIntensity 0".into()],
            ..Fake::default()
        };
        apply_away_light(&mut f, true, true, 0);
        assert_eq!(
            f.calls,
            ["set com.lab126.powerd flIntensity 0", "backlight off"]
        );
    }

    #[test]
    fn restore_after_away_undoes_dark_via_snapshot() {
        let mut f = Fake::lit("5");
        assert_eq!(takeover(&mut f, UsbMode::Handback), Ok(true));
        apply_away_light(&mut f, true, true, 0);
        f.calls.clear();
        assert!(restore(&mut f, &AtomicBool::new(false)));
        assert_eq!(f.calls, restore_with_light(5));
    }

    #[test]
    fn light_file_atomic_round_trip() {
        let d = std::env::temp_dir().join(format!("datapad-light-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("datapad.light");
        assert_eq!(read_light_file(&p), None);
        assert_eq!(remove_light_file(&p), Ok(()), "absent is fine");
        feeds::cache::write_atomic(&p, b"9\n").unwrap();
        assert_eq!(read_light_file(&p), Some(9));
        std::fs::write(&p, b"99").unwrap();
        assert_eq!(read_light_file(&p), None, "out of range is no snapshot");
        remove_light_file(&p).unwrap();
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
