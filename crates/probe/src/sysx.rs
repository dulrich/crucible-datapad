//! Shared helpers for the sleep and USB probes: bounded external commands, the three kernel clocks,
//! a framebuffer region checksum, and the pure decision logic around them (host-tested).

use std::ffi::c_long;
use std::io::{Read, Seek, SeekFrom};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run `cmd args`, capture stdout+stderr, kill it after `limit` (a SIGSTOPped lipc peer can hang a get).
pub fn run_timeout(cmd: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn {cmd}: {e}"))?;
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let h1 = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let h2 = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = err.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let t = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if t.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{cmd} timed out after {limit:?}"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break Err(format!("wait {cmd}: {e}")),
        }
    };
    let mut text = h1.join().unwrap_or_default();
    text.push_str(&h2.join().unwrap_or_default());
    let text = text.trim().to_string();
    match status {
        Ok(st) if st.success() => Ok(text),
        Ok(st) => Err(format!(
            "{cmd} {}: exit {:?}: {text}",
            args.join(" "),
            st.code()
        )),
        Err(e) => Err(e),
    }
}

const LIPC_LIMIT: Duration = Duration::from_secs(3);

pub fn lipc_get(service: &str, prop: &str) -> Result<String, String> {
    run_timeout("lipc-get-prop", &[service, prop], LIPC_LIMIT)
}

pub fn lipc_set(service: &str, prop: &str, val: &str) -> Result<String, String> {
    run_timeout("lipc-set-prop", &[service, prop, val], LIPC_LIMIT)
}

/// `killall -<sig> <name>`.
pub fn killall(sig: &str, name: &str) -> Result<String, String> {
    run_timeout("killall", &[&format!("-{sig}"), name], LIPC_LIMIT)
}

#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: c_long,
}

// musl 1.2 32-bit LE layout: 8-byte sec, 4-byte nsec, 4 bytes trailing padding; 64-bit hosts: 8 + 8.
const _: () = assert!(std::mem::size_of::<Timespec>() == 16);

extern "C" {
    // musl >= 1.2 on 32-bit targets: the bare `clock_gettime` is the time32 compat entry (32-bit sec);
    // the 64-bit time_t entry is `__clock_gettime64`. glibc/64-bit musl: plain `clock_gettime`.
    #[cfg_attr(
        all(target_env = "musl", target_pointer_width = "32"),
        link_name = "__clock_gettime64"
    )]
    fn clock_gettime(clk: i32, ts: *mut Timespec) -> i32;
}

const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const CLOCK_BOOTTIME: i32 = 7;

// `c_long` is i32 on the armv7 target and i64 on the host, so the widening is needed on one of them.
#[allow(clippy::useless_conversion)]
fn clock_ms(id: i32) -> Option<i64> {
    let mut ts = Timespec { sec: 0, nsec: 0 };
    // SAFETY: `ts` is a live repr(C) timespec (64-bit time_t, long nsec); the link name
    // above selects the libc entry whose ABI uses exactly this 64-bit-time_t layout, and the call fills it.
    let r = unsafe { clock_gettime(id, &mut ts) };
    (r == 0).then(|| ts.sec * 1000 + i64::from(ts.nsec) / 1_000_000)
}

/// The three clocks in milliseconds; `boot` is None when CLOCK_BOOTTIME is unsupported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub real: i64,
    pub mono: i64,
    pub boot: Option<i64>,
}

impl Clocks {
    pub fn now() -> Clocks {
        Clocks {
            real: clock_ms(CLOCK_REALTIME).unwrap_or(0),
            mono: clock_ms(CLOCK_MONOTONIC).unwrap_or(0),
            boot: clock_ms(CLOCK_BOOTTIME),
        }
    }

    /// `real=+Xms mono=+Yms boot=+Zms` deltas since `prev`.
    pub fn delta_str(&self, prev: &Clocks) -> String {
        let boot = self
            .boot
            .zip(prev.boot)
            .map_or("n/a".to_string(), |(n, p)| format!("{}", n - p));
        format!(
            "real_ms={} monotonic_ms={} boottime_ms={boot}",
            self.real - prev.real,
            self.mono - prev.mono
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapKind {
    /// Nothing unusual between the two samples.
    None,
    /// A wall or boot clock ran ahead of CLOCK_MONOTONIC by more than the slack: the monotonic clock
    /// stopped while the others advanced, which is what a suspend looks like.
    Suspend,
    /// Every clock jumped together: the process was stalled but the machine was not suspended.
    Stall,
}

/// Classify the gap between two samples taken `expected_ms` apart; `slack_ms` is the tolerance.
pub fn classify_gap(prev: &Clocks, now: &Clocks, expected_ms: i64, slack_ms: i64) -> GapKind {
    let mono = now.mono - prev.mono;
    let real = now.real - prev.real;
    let boot = now.boot.zip(prev.boot).map(|(n, p)| n - p);
    let ahead = |d: i64| d - mono > slack_ms;
    if ahead(real) || boot.is_some_and(ahead) {
        GapKind::Suspend
    } else if mono > expected_ms + slack_ms {
        GapKind::Stall
    } else {
        GapKind::None
    }
}

/// FNV-1a 64.
pub fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Checksum `rows` framebuffer rows starting at row `y0`, read through a plain file read of `path`.
pub fn fb_checksum(path: &str, stride: u32, y0: u32, rows: u32) -> Result<u64, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    f.seek(SeekFrom::Start(u64::from(y0) * u64::from(stride)))
        .map_err(|e| format!("seek {path}: {e}"))?;
    let mut buf = vec![0u8; (rows * stride) as usize];
    f.read_exact(&mut buf)
        .map_err(|e| format!("read {path}: {e}"))?;
    Ok(fnv1a(&buf))
}

/// True (and `prev` updated) when `cur` differs from the previous value; the first value counts.
pub fn changed(prev: &mut Option<String>, cur: &str) -> bool {
    if prev.as_deref() == Some(cur) {
        false
    } else {
        *prev = Some(cur.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(real: i64, mono: i64, boot: i64) -> Clocks {
        Clocks {
            real,
            mono,
            boot: Some(boot),
        }
    }

    #[test]
    fn gap_classification() {
        let a = c(0, 0, 0);
        assert_eq!(
            classify_gap(&a, &c(500, 500, 500), 500, 2000),
            GapKind::None
        );
        assert_eq!(
            classify_gap(&a, &c(60_000, 600, 60_000), 500, 2000),
            GapKind::Suspend
        );
        assert_eq!(
            classify_gap(&a, &c(9000, 9000, 9000), 500, 2000),
            GapKind::Stall
        );
    }

    #[test]
    fn change_detection_and_hash() {
        let mut p = None;
        assert!(changed(&mut p, "ready"));
        assert!(!changed(&mut p, "ready"));
        assert!(changed(&mut p, "screenSaver"));
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(fnv1a(b"a"), fnv1a(b"b"));
    }
}
