//! Linux evdev access shared by the device session and the probe: the one `ioctl` declaration, ioctl
//! numbers, raw 16-byte `input_event` decode (32-bit ARM kernel 3.0.35 layout, decoded by hand: musl's
//! `timeval` is 64-bit and would mis-decode) and node enumeration.

use std::ffi::c_ulong;
use std::os::fd::RawFd;

extern "C" {
    fn ioctl(fd: i32, req: c_ulong, ...) -> i32;
}

const IOC_READ: u32 = 2;
const IOC_WRITE: u32 = 1;
pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const SYN_REPORT: u16 = 0;
pub const KEY_POWER: u16 = 116;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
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
/// `_IOW('E', 0x90, int)`.
pub const EVIOCGRAB: u32 = ioc(IOC_WRITE, b'E' as u32, 0x90, 4);

/// `EVIOCGRAB` the device on `fd` (grab when `on`, release otherwise); returns the raw `ioctl` result
/// (-1 on error, see `std::io::Error::last_os_error`).
pub fn grab(fd: RawFd, on: bool) -> i32 {
    // SAFETY: the request is fixed to `EVIOCGRAB`, which takes an int by value; no pointer is passed.
    unsafe { ioctl(fd, EVIOCGRAB as c_ulong, i32::from(on)) }
}

/// `ioctl(fd, req, buf)` for an `_IOC_READ` request (the `EVIOCG*` getters); returns the raw result.
/// A request that is not a pure read, or whose encoded size exceeds `buf.len()`, is refused with -1
/// before the call, so the kernel can never write past `buf`.
pub fn ioctl_read(fd: RawFd, req: u32, buf: &mut [u8]) -> i32 {
    let (dir, size) = (req >> 30, ((req >> 16) & 0x3fff) as usize);
    if dir != IOC_READ || size > buf.len() {
        return -1;
    }
    // SAFETY: `req` is a read request whose encoded size (checked above) is at most `buf.len()`, so
    // the kernel writes at most `buf.len()` bytes through the pointer.
    unsafe { ioctl(fd, req as c_ulong, buf.as_mut_ptr()) }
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
    fn eviocgrab_number() {
        assert_eq!(EVIOCGRAB, 0x4004_4590);
    }

    #[test]
    fn ioctl_read_refuses_oversize_or_non_read_requests() {
        let mut small = [0u8; 4];
        assert_eq!(ioctl_read(-1, eviocgbit(3, 8), &mut small), -1);
        assert_eq!(ioctl_read(-1, EVIOCGRAB, &mut small), -1);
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
