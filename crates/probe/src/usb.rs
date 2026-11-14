//! `datapad-probe usb`: what a cable plug produces (uevents, sysfs, lipc) while volumd is SIGSTOPped, and
//! (opt-in) whether letting volumd run exports `/mnt/us`. EL-1: the live log, cwd and (via the launcher)
//! the executable stay off `/mnt/us`; the log is copied into the log dir only once storage is back.

use crate::log::Log;
use crate::sysx::{changed, killall, lipc_get, run_timeout};
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

pub const LIVE_LOG: &str = "/tmp/datapad-usb.log";
const POWERD: &str = "com.lab126.powerd";
const VOLUMD: &str = "com.lab126.volumd";
const MNT: &str = "/mnt/us";

#[repr(C)]
struct SockaddrNl {
    family: u16,
    pad: u16,
    pid: u32,
    groups: u32,
}

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn bind(fd: i32, addr: *const c_void, len: u32) -> i32;
}

const AF_NETLINK: i32 = 16;
const SOCK_DGRAM: i32 = 2;
const SOCK_NONBLOCK: i32 = 0o4000;
const SOCK_CLOEXEC: i32 = 0o2000000;
const NETLINK_KOBJECT_UEVENT: i32 = 15;

/// Kernel uevent netlink socket (multicast group 1), non-blocking.
fn uevent_socket() -> Result<File, String> {
    // SAFETY: plain socket(2) call with constant arguments; the result is checked below.
    let fd = unsafe {
        socket(
            AF_NETLINK,
            SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC,
            NETLINK_KOBJECT_UEVENT,
        )
    };
    if fd < 0 {
        return Err(format!("socket: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: `fd` is a freshly created descriptor nothing else owns.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let addr = SockaddrNl {
        family: AF_NETLINK as u16,
        pad: 0,
        pid: 0,
        groups: 1,
    };
    // SAFETY: `addr` is a live repr(C) sockaddr_nl and the length passed is its size.
    let r = unsafe {
        bind(
            std::os::fd::AsRawFd::as_raw_fd(&owned),
            std::ptr::from_ref(&addr).cast(),
            std::mem::size_of::<SockaddrNl>() as u32,
        )
    };
    if r < 0 {
        return Err(format!("bind: {}", std::io::Error::last_os_error()));
    }
    Ok(File::from(owned))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Uevent {
    pub header: String,
    pub vars: Vec<(String, String)>,
}

impl Uevent {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.vars
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
}

/// Parse a kernel uevent datagram: `action@devpath\0KEY=VAL\0...`.
pub fn parse_uevent(buf: &[u8]) -> Option<Uevent> {
    let mut parts = buf
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned());
    let header = parts.next()?;
    if !header.contains('@') {
        return None;
    }
    let vars = parts
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    Some(Uevent { header, vars })
}

/// `Some(true)` for a cable-plug signal, `Some(false)` for an unplug, `None` for anything else.
pub fn plug_signal(u: &Uevent) -> Option<bool> {
    if let Some(s) = u.get("USB_STATE") {
        return match s {
            "CONNECTED" | "CONFIGURED" => Some(true),
            "DISCONNECTED" => Some(false),
            _ => None,
        };
    }
    if u.get("SUBSYSTEM") == Some("power_supply") {
        let name = u.get("POWER_SUPPLY_NAME").unwrap_or("").to_lowercase();
        if name.contains("usb") || name.contains("charger") || name.contains("ac") {
            return match u.get("POWER_SUPPLY_ONLINE") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            };
        }
    }
    None
}

/// True when `mount_point` is a mount target in `/proc/mounts` text.
pub fn mounted(proc_mounts: &str, mount_point: &str) -> bool {
    proc_mounts
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(mount_point))
}

fn mnt_mounted() -> bool {
    std::fs::read_to_string("/proc/mounts").is_ok_and(|t| mounted(&t, MNT))
}

fn read_trim(p: &str) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
}

/// One line summarising every readable USB/charger sysfs node.
fn sysfs_snapshot() -> String {
    let mut parts = Vec::new();
    for dir in ["/sys/class/power_supply", "/sys/class/udc"] {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let n = p
                .file_name()
                .map_or(String::new(), |s| s.to_string_lossy().into());
            for f in ["online", "present", "status", "state", "type"] {
                if let Some(v) = read_trim(&format!("{}/{f}", p.display())) {
                    parts.push(format!("{n}/{f}={v}"));
                }
            }
        }
    }
    if let Some(v) = read_trim("/sys/class/android_usb/android0/state") {
        parts.push(format!("android_usb={v}"));
    }
    parts.join(" ")
}

fn volumd_props(log: &mut Log, why: &str) {
    match run_timeout("lipc-probe", &["-v", VOLUMD], Duration::from_secs(4)) {
        Ok(t) => log.line(&format!(
            "{why}: lipc-probe -v {VOLUMD}: {}",
            t.replace('\n', " | ")
        )),
        Err(e) => log.line(&format!("{why}: lipc-probe -v {VOLUMD}: {e}")),
    }
    for p in ["userstoreIsAvailable", "userstoreIsMounted", "usbState"] {
        let r = lipc_get(VOLUMD, p);
        log.line(&format!("{why}: {VOLUMD} {p} -> {r:?}"));
    }
}

fn powerd_charging() -> String {
    lipc_get(POWERD, "isCharging").unwrap_or_else(|e| format!("<{e}>"))
}

/// Copy the live log into `dir` (only when `/mnt/us` is mounted).
fn copy_log(dir: &str, stamp: u64, log: &mut Log) {
    if !mnt_mounted() {
        log.line("copy log: /mnt/us not mounted, deferred");
        return;
    }
    let dest = format!("{dir}/usb-{stamp}.log");
    let r = std::fs::create_dir_all(dir).and_then(|()| std::fs::copy(LIVE_LOG, &dest));
    log.line(&format!("copy log -> {dest}: {r:?}"));
}

/// SIGCONTs volumd on every exit path (including unwinding).
struct ContVolumd;

impl Drop for ContVolumd {
    fn drop(&mut self) {
        let r = killall("CONT", "volumd");
        println!("restore: CONT volumd -> {r:?}");
    }
}

pub struct Opts {
    pub seconds: u64,
    pub export: bool,
    pub log_dir: String,
}

pub fn run(o: &Opts, stamp: u64) -> Result<(), String> {
    std::env::set_current_dir("/").map_err(|e| format!("chdir /: {e}"))?;
    let mut log = Log::create_at(LIVE_LOG).map_err(|e| format!("log {LIVE_LOG}: {e}"))?;
    let _cont = ContVolumd;
    let exe = std::env::current_exe();
    log.line(&format!(
        "usb probe: {}s export={} exe={exe:?} cwd=/ log={LIVE_LOG} (copied to {} when {MNT} is mounted)",
        o.seconds, o.export, o.log_dir
    ));
    log.line(&format!("{MNT} mounted at start: {}", mnt_mounted()));
    log.line(&format!("sysfs: {}", sysfs_snapshot()));
    volumd_props(&mut log, "start");
    let mut sock = uevent_socket().inspect_err(|e| log.line(&format!("uevent socket: {e}")))?;
    log.line("uevent socket bound; plug and unplug the cable now");

    let t0 = Instant::now();
    let mut buf = [0u8; 8192];
    let mut plugged = false;
    let mut prev_sys = None;
    let mut prev_chg = None;
    let mut prev_mnt = mnt_mounted();
    let mut last_poll = Instant::now() - Duration::from_secs(10);
    let mut unplug_deadline: Option<Instant> = None;
    while t0.elapsed() < Duration::from_secs(o.seconds) {
        let mut signal = None;
        loop {
            match sock.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let Some(u) = parse_uevent(&buf[..n]) else {
                        continue;
                    };
                    let sig = plug_signal(&u);
                    let flat: String = u
                        .vars
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    log.line(&format!("UEVENT {} {flat} plug_signal={sig:?}", u.header));
                    signal = sig.or(signal);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    log.line(&format!("uevent read: {e}"));
                    break;
                }
            }
        }
        if last_poll.elapsed() >= Duration::from_secs(2) {
            last_poll = Instant::now();
            let s = sysfs_snapshot();
            if changed(&mut prev_sys, &s) {
                log.line(&format!("sysfs changed: {s}"));
            }
            let c = powerd_charging();
            let first = prev_chg.is_none();
            if changed(&mut prev_chg, &c) {
                log.line(&format!("powerd isCharging={c}"));
                if !first && signal.is_none() {
                    signal = Some(c.trim() == "1");
                }
            }
        }
        let m = mnt_mounted();
        if m != prev_mnt {
            log.line(&format!("{MNT} mounted: {prev_mnt} -> {m}"));
            prev_mnt = m;
            if m {
                copy_log(&o.log_dir, stamp, &mut log);
            }
        }
        if let Some(p) = signal.filter(|&p| p != plugged) {
            plugged = p;
            log.line(&format!(
                "CABLE {}",
                if p { "PLUGGED" } else { "UNPLUGGED" }
            ));
            volumd_props(&mut log, if p { "after plug" } else { "after unplug" });
            if p && o.export {
                let r = killall("CONT", "volumd");
                log.line(&format!("export=1: CONT volumd -> {r:?}"));
                unplug_deadline = None;
            } else if !p && o.export {
                // volumd must keep running to remount storage; re-STOP only once it is back.
                unplug_deadline = Some(Instant::now() + Duration::from_secs(30));
            }
        }
        if let Some(d) = unplug_deadline {
            if mnt_mounted() || Instant::now() >= d {
                log.line(&format!(
                    "unplug recovery: {MNT} mounted={} -> re-STOP volumd {:?}",
                    mnt_mounted(),
                    killall("STOP", "volumd")
                ));
                unplug_deadline = None;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    log.line(&format!(
        "run end: {MNT} mounted={} sysfs: {}",
        mnt_mounted(),
        sysfs_snapshot()
    ));
    volumd_props(&mut log, "end");
    let r = killall("CONT", "volumd");
    log.line(&format!("exit: CONT volumd -> {r:?}"));
    copy_log(&o.log_dir, stamp, &mut log);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uevent_and_plug_parsing() {
        let raw = b"change@/devices/platform/usb\0ACTION=change\0SUBSYSTEM=android_usb\0USB_STATE=CONFIGURED\0";
        let u = parse_uevent(raw).unwrap();
        assert_eq!(u.get("SUBSYSTEM"), Some("android_usb"));
        assert_eq!(plug_signal(&u), Some(true));
        let off = parse_uevent(b"change@/x\0USB_STATE=DISCONNECTED\0").unwrap();
        assert_eq!(plug_signal(&off), Some(false));
        let ps = parse_uevent(
            b"change@/p\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=usb\0POWER_SUPPLY_ONLINE=1\0",
        )
        .unwrap();
        assert_eq!(plug_signal(&ps), Some(true));
        assert!(parse_uevent(b"garbage\0A=b\0").is_none());
    }

    #[test]
    fn mount_detection() {
        let m = "/dev/x /mnt/us vfat rw 0 0\ntmpfs /tmp tmpfs rw 0 0\n";
        assert!(mounted(m, "/mnt/us"));
        assert!(!mounted(m, "/mnt"));
    }
}
