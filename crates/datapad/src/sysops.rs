//! Takeover and restore of the stock UI (measured coexist recipe), behind [`SystemOps`] for host tests.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::logf;

pub const PILLOW: &str = "com.lab126.pillow";
pub const POWERD: &str = "com.lab126.powerd";
pub const APPMGRD: &str = "com.lab126.appmgrd";
pub const HOME_APP: &str = "app://com.lab126.booklet.home";
pub const FB: &str = "/dev/fb0";
pub const FB_DUMP: &str = "/tmp/datapad-fb.dump";
pub const FBINK: &str = "/mnt/us/libkh/bin/fbink";
pub const TOUCH: &str = "/dev/input/event1";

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

/// Takeover, pinned order: pillow disable → STOP awesome → STOP volumd → preventScreenSaver 1 → save fb
/// → grab touch. Stops at the first failure and returns it (the caller then restores).
pub fn takeover(ops: &mut dyn SystemOps) -> Result<(), String> {
    let r = ops.lipc_set(PILLOW, "disableEnablePillow", "disable");
    if !step("pillow disable", r.clone()) {
        return r;
    }
    for name in ["awesome", "volumd"] {
        let r = ops.killall("STOP", name);
        if !step(&format!("STOP {name}"), r.clone()) {
            return r;
        }
    }
    type Step = fn(&mut dyn SystemOps) -> Result<(), String>;
    let steps: [(&str, Step); 3] = [
        ("preventScreenSaver 1", |o| {
            o.lipc_set(POWERD, "preventScreenSaver", "1")
        }),
        ("fb save", |o| o.fb_save()),
        ("grab touch", |o| o.grab(true)),
    ];
    for (name, f) in steps {
        let r = f(ops);
        if !step(name, r.clone()) {
            return r;
        }
    }
    Ok(())
}

/// Restore, pinned order, every step attempted even after failures; runs at most once per `done` flag.
/// Returns false when it had already run. Touch release goes first so the thawed UI gets input.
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

extern "C" {
    fn ioctl(fd: i32, req: std::ffi::c_ulong, ...) -> i32;
}

/// `_IOW('E', 0x90, int)`.
const EVIOCGRAB: u32 = (1 << 30) | (4 << 16) | ((b'E' as u32) << 8) | 0x90;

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
        // SAFETY: EVIOCGRAB takes an int by value; the fd is owned by a live 'static File.
        let r = unsafe { ioctl(f.as_raw_fd(), EVIOCGRAB as std::ffi::c_ulong, on as i32) };
        if r < 0 {
            Err(format!("EVIOCGRAB {on}: {}", io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[derive(Default)]
    pub struct Fake {
        pub calls: Vec<String>,
        pub fail: Vec<String>,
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
    }

    impl SystemOps for Fake {
        fn lipc_set(&mut self, p: &str, k: &str, v: &str) -> Result<(), String> {
            self.rec(format!("set {p} {k} {v}"))
        }
        fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
            self.rec(format!("get {p} {k}")).map(|_| "active".into())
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

    #[test]
    fn takeover_order() {
        let mut f = Fake::default();
        takeover(&mut f).unwrap();
        assert_eq!(
            f.calls,
            [
                "set com.lab126.pillow disableEnablePillow disable",
                "killall -STOP awesome",
                "killall -STOP volumd",
                "set com.lab126.powerd preventScreenSaver 1",
                "fb save",
                "grab true",
            ]
        );
    }

    #[test]
    fn takeover_stops_at_first_failure() {
        let mut f = Fake {
            fail: vec!["killall -STOP volumd".into()],
            ..Fake::default()
        };
        assert!(takeover(&mut f).is_err());
        assert_eq!(f.calls.len(), 3);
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
    fn eviocgrab_number() {
        assert_eq!(EVIOCGRAB, 0x4004_4590);
    }
}
