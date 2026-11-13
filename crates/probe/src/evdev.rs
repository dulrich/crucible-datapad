//! Linux evdev access: ioctl numbers, raw 16-byte `input_event` decode (32-bit ARM kernel 3.0.35
//! layout, decoded by hand: musl's `timeval` is 64-bit and would mis-decode), node enumeration.

use std::ffi::c_ulong;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

extern "C" {
    fn ioctl(fd: i32, req: c_ulong, ...) -> i32;
}

const IOC_READ: u32 = 2;
const O_NONBLOCK: i32 = 0o4000;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const EVENT_SIZE: usize = 16;

/// asm-generic `_IOC(dir, type, nr, size)`.
pub const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u32 {
    (dir << 30) | (size << 16) | (ty << 8) | nr
}
pub const fn eviocgname(len: u32) -> u32 {
    ioc(IOC_READ, b'E' as u32, 0x06, len)
}
pub const fn eviocgbit(ev: u32, len: u32) -> u32 {
    ioc(IOC_READ, b'E' as u32, 0x20 + ev, len)
}
pub const fn eviocgabs(abs: u32) -> u32 {
    ioc(IOC_READ, b'E' as u32, 0x40 + abs, 24)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawEvent {
    pub sec: u32,
    pub usec: u32,
    pub typ: u16,
    pub code: u16,
    pub value: i32,
}

/// Decode `u32 sec, u32 usec, u16 type, u16 code, i32 value` (little-endian).
pub fn decode_event(b: &[u8; EVENT_SIZE]) -> RawEvent {
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    RawEvent {
        sec: u32_at(0),
        usec: u32_at(4),
        typ: u16::from_le_bytes([b[8], b[9]]),
        code: u16::from_le_bytes([b[10], b[11]]),
        value: u32_at(12) as i32,
    }
}

/// `struct input_absinfo`: six little-endian i32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbsInfo {
    pub value: i32,
    pub min: i32,
    pub max: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

pub fn decode_absinfo(b: &[u8; 24]) -> AbsInfo {
    let f = |i: usize| i32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    AbsInfo {
        value: f(0),
        min: f(1),
        max: f(2),
        fuzz: f(3),
        flat: f(4),
        resolution: f(5),
    }
}

/// Indices of set bits in a little-endian bitmap.
pub fn set_bits(map: &[u8]) -> Vec<u32> {
    (0..map.len() as u32 * 8)
        .filter(|i| map[(i / 8) as usize] >> (i % 8) & 1 == 1)
        .collect()
}

pub fn ev_name(ev: u32) -> String {
    match ev {
        0 => "EV_SYN".into(),
        1 => "EV_KEY".into(),
        2 => "EV_REL".into(),
        3 => "EV_ABS".into(),
        4 => "EV_MSC".into(),
        5 => "EV_SW".into(),
        0x11 => "EV_LED".into(),
        0x12 => "EV_SND".into(),
        0x14 => "EV_REP".into(),
        0x15 => "EV_FF".into(),
        0x16 => "EV_PWR".into(),
        n => format!("EV_0x{n:x}"),
    }
}

/// Sorted `/dev/input/event*` paths.
pub fn event_nodes() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("/dev/input")
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("event"))
                .map(|n| format!("/dev/input/{n}"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Human-readable capability lines for one node (name, EV bits, ABS axes).
pub fn describe(path: &str, f: &File) -> Vec<String> {
    let fd = f.as_raw_fd();
    let mut out = Vec::new();
    let mut name = [0u8; 256];
    // SAFETY: EVIOCGNAME(256) writes at most 256 bytes into `name`, which is 256 bytes long.
    let n = unsafe { ioctl(fd, eviocgname(256) as c_ulong, name.as_mut_ptr()) };
    let name = if n > 0 {
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf8_lossy(&name[..end]).into_owned()
    } else {
        format!("<EVIOCGNAME failed: {}>", std::io::Error::last_os_error())
    };
    out.push(format!("node {path} name=\"{name}\""));
    let mut evbits = [0u8; 4];
    // SAFETY: EVIOCGBIT(0, 4) writes at most 4 bytes into `evbits`.
    let r = unsafe { ioctl(fd, eviocgbit(0, 4) as c_ulong, evbits.as_mut_ptr()) };
    if r < 0 {
        out.push(format!(
            "  EVIOCGBIT(0) failed: {}",
            std::io::Error::last_os_error()
        ));
        return out;
    }
    let evs = set_bits(&evbits);
    let names: Vec<String> = evs.iter().map(|&e| ev_name(e)).collect();
    out.push(format!("  caps: {}", names.join(" ")));
    if evs.contains(&(EV_ABS as u32)) {
        let mut absbits = [0u8; 8];
        // SAFETY: EVIOCGBIT(EV_ABS, 8) writes at most 8 bytes into `absbits`.
        let r = unsafe {
            ioctl(
                fd,
                eviocgbit(EV_ABS as u32, 8) as c_ulong,
                absbits.as_mut_ptr(),
            )
        };
        if r >= 0 {
            for axis in set_bits(&absbits) {
                let mut raw = [0u8; 24];
                // SAFETY: EVIOCGABS writes one 24-byte `struct input_absinfo` into `raw`.
                let r = unsafe { ioctl(fd, eviocgabs(axis) as c_ulong, raw.as_mut_ptr()) };
                if r < 0 {
                    out.push(format!(
                        "  abs 0x{axis:02x}: EVIOCGABS failed: {}",
                        std::io::Error::last_os_error()
                    ));
                } else {
                    let a = decode_absinfo(&raw);
                    out.push(format!(
                        "  abs 0x{axis:02x}: value={} min={} max={} fuzz={} flat={} res={}",
                        a.value, a.min, a.max, a.fuzz, a.flat, a.resolution
                    ));
                }
            }
        }
    }
    out
}

/// All event nodes opened non-blocking for polling.
pub struct Nodes {
    pub files: Vec<(String, File)>,
}

impl Nodes {
    pub fn open_all() -> (Nodes, Vec<String>) {
        let mut files = Vec::new();
        let mut errs = Vec::new();
        for p in event_nodes() {
            match OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(&p)
            {
                Ok(f) => files.push((p, f)),
                Err(e) => errs.push(format!("open {p}: {e}")),
            }
        }
        (Nodes { files }, errs)
    }

    /// Drain every node once; returns `(node path, event)` pairs. Read errors other than
    /// would-block are returned as strings.
    pub fn poll(&mut self) -> (Vec<(String, RawEvent)>, Vec<String>) {
        let mut evs = Vec::new();
        let mut errs = Vec::new();
        let mut buf = [0u8; EVENT_SIZE * 64];
        for (path, f) in &mut self.files {
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for rec in buf[..n].as_chunks::<EVENT_SIZE>().0 {
                            evs.push((path.clone(), decode_event(rec)));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        errs.push(format!("read {path}: {e}"));
                        break;
                    }
                }
            }
        }
        (evs, errs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers() {
        assert_eq!(eviocgname(256), 0x8100_4506);
        assert_eq!(eviocgbit(0, 4), 0x8004_4520);
        assert_eq!(eviocgbit(3, 8), 0x8008_4523);
        assert_eq!(eviocgabs(0), 0x8018_4540);
        assert_eq!(eviocgabs(0x35), 0x8018_4575);
    }

    #[test]
    fn decodes_16_byte_event_with_negative_value() {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&1_700_000_000u32.to_le_bytes());
        b[4..8].copy_from_slice(&250_000u32.to_le_bytes());
        b[8..10].copy_from_slice(&3u16.to_le_bytes());
        b[10..12].copy_from_slice(&0x35u16.to_le_bytes());
        b[12..16].copy_from_slice(&(-5i32).to_le_bytes());
        let e = decode_event(&b);
        assert_eq!(
            e,
            RawEvent {
                sec: 1_700_000_000,
                usec: 250_000,
                typ: 3,
                code: 0x35,
                value: -5
            }
        );
    }

    #[test]
    fn decodes_absinfo_and_bits() {
        let mut b = [0u8; 24];
        for (i, v) in [7i32, -1, 1071, 4, 0, 12].iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let a = decode_absinfo(&b);
        assert_eq!(
            (a.value, a.min, a.max, a.fuzz, a.flat, a.resolution),
            (7, -1, 1071, 4, 0, 12)
        );
        assert_eq!(set_bits(&[0b0000_1011, 0x01]), vec![0, 1, 3, 8]);
    }
}
