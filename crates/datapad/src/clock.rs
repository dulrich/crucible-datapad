//! Local time via `localtime_r` (musl honours `TZ` and `/etc/localtime`); English names built here.

use std::ffi::{c_char, c_int, c_long};

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

extern "C" {
    // musl >= 1.2 on 32-bit targets: 64-bit time_t lives behind `__localtime64_r` (the bare name is the
    // time32 compat symbol). glibc/64-bit musl: plain `localtime_r` with a 64-bit time_t.
    #[cfg_attr(
        all(target_env = "musl", target_pointer_width = "32"),
        link_name = "__localtime64_r"
    )]
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    fn tzset();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    /// 1..=12
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday
    pub weekday: u32,
}

/// Sets `TZ` and re-reads it (glibc caches the zone after the first `localtime_r`; musl re-reads per call).
/// Call before spawning threads.
pub fn set_tz(tz: &str) {
    std::env::set_var("TZ", tz);
    // SAFETY: no arguments; only reads the environment and updates libc zone state.
    unsafe { tzset() };
}

pub fn local(unix: u64) -> Local {
    localtime(unix).0
}

/// Local time's offset from UTC at `unix`, in seconds east (the zone's `tm_gmtoff`, DST included);
/// 0 when the conversion fails.
pub fn utc_offset(unix: u64) -> i64 {
    localtime(unix).1
}

fn localtime(unix: u64) -> (Local, i64) {
    let t = unix as i64;
    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 1,
        tm_mon: 0,
        tm_year: 70,
        tm_wday: 4,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    // SAFETY: both pointers reference live locals; `Tm` matches musl/glibc `struct tm` layout; the
    // returned pointer (== &mut tm or null) is only null-checked.
    let r = unsafe { localtime_r(&t, &mut tm) };
    if r.is_null() {
        let epoch = Local {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            weekday: 4,
        };
        return (epoch, 0);
    }
    let l = Local {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1).clamp(1, 12) as u32,
        day: tm.tm_mday.max(1) as u32,
        hour: tm.tm_hour.max(0) as u32,
        minute: tm.tm_min.max(0) as u32,
        second: tm.tm_sec.max(0) as u32,
        weekday: tm.tm_wday.rem_euclid(7) as u32,
    };
    // `c_long` is i32 on the device (32-bit) and i64 on the host.
    #[allow(clippy::useless_conversion)]
    let off = i64::from(tm.tm_gmtoff);
    (l, off)
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// "14:05"
pub fn hhmm(l: &Local) -> String {
    format!("{:02}:{:02}", l.hour, l.minute)
}

/// "Thursday 12 November"
pub fn long_date(l: &Local) -> String {
    format!(
        "{} {} {}",
        DAYS[l.weekday as usize % 7],
        l.day,
        ui::MONTHS[(l.month as usize + 11) % 12]
    )
}

/// "2026-11-12"
pub fn iso_date(l: &Local) -> String {
    format!("{:04}-{:02}-{:02}", l.year, l.month, l.day)
}

/// Log timestamp "2026-11-12 14:05:09".
pub fn stamp() -> String {
    let l = local(feeds::cache::now_secs());
    format!(
        "{} {:02}:{:02}:{:02}",
        iso_date(&l),
        l.hour,
        l.minute,
        l.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let l = Local {
            year: 2026,
            month: 11,
            day: 12,
            hour: 9,
            minute: 5,
            second: 0,
            weekday: 4,
        };
        assert_eq!(hhmm(&l), "09:05");
        assert_eq!(long_date(&l), "Thursday 12 November");
        assert_eq!(iso_date(&l), "2026-11-12");
    }

    #[test]
    fn localtime_is_sane() {
        // 2026-11-12T12:00:00Z: any real time zone keeps the date within a day of the 12th.
        let l = local(1_794_484_800);
        assert_eq!((l.year, l.month), (2026, 11));
        assert!((11..=13).contains(&l.day), "{l:?}");
        // The only test that touches TZ (others build `Local` directly): POSIX strings need no zoneinfo.
        set_tz("CST6");
        assert_eq!(local(1_794_484_800).hour, 6, "CST6 is UTC-6");
        assert_eq!(utc_offset(1_794_484_800), -6 * 3600);
        set_tz("UTC0");
        assert_eq!(local(1_794_484_800).hour, 12);
        assert_eq!(utc_offset(1_794_484_800), 0);
    }
}
