//! Kernel uevent listener: a USB host connection (the `fsl-usb2-udc` platform device going `online`, and
//! back `offline`) becomes `In::UsbLink(online)`: in handback mode `online` hands storage back, in
//! button mode the edge updates the dashboard USB control. A wall charger produces no
//! UDC `online` (measured on device), so it changes nothing.
//! The socket code is a std-only copy of the probe crate's USB listener (datapad does not depend on probe),
//! blocking because it runs on its own thread.

use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};

/// The UDC platform device whose `online` uevent is the host-connection signal.
pub const UDC_DEVPATH: &str = "/devices/platform/fsl-usb2-udc";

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
const SOCK_CLOEXEC: i32 = 0o2000000;
const NETLINK_KOBJECT_UEVENT: i32 = 15;

/// Kernel uevent netlink socket (multicast group 1), blocking.
fn uevent_socket() -> Result<File, String> {
    // SAFETY: plain socket(2) call with constant arguments; the result is checked below.
    let fd = unsafe {
        socket(
            AF_NETLINK,
            SOCK_DGRAM | SOCK_CLOEXEC,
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

/// The UDC link edge in a uevent datagram: `Some(true)` for `online@/devices/platform/fsl-usb2-udc`,
/// `Some(false)` for `offline@` the same devpath (the header is `action@devpath`); other actions,
/// devpaths and garbage are `None`.
pub fn udc_edge(buf: &[u8]) -> Option<bool> {
    let header = buf.split(|&b| b == 0).next()?;
    let header = std::str::from_utf8(header).ok()?;
    match header.split_once('@')? {
        ("online", d) if d == UDC_DEVPATH => Some(true),
        ("offline", d) if d == UDC_DEVPATH => Some(false),
        _ => None,
    }
}

/// The charger power-supply devpath suffix whose `change` carries `POWER_SUPPLY_PRESENT`.
const CHARGER_SUFFIX: &str = "/power_supply/max77696-charger";

/// The charger-present edge in a uevent datagram: a `change@<devpath>` whose devpath ends with
/// `/power_supply/max77696-charger` and that carries `POWER_SUPPLY_PRESENT=1|0` among its NUL-separated
/// fields is `Some(present)`. The battery's periodic `change`, the UIC, the platform `add`/`remove` of
/// `max77696-charger.0`, a missing or garbled `PRESENT` and garbage are `None`.
pub fn charger_edge(buf: &[u8]) -> Option<bool> {
    let mut fields = buf.split(|&b| b == 0);
    let header = std::str::from_utf8(fields.next()?).ok()?;
    match header.split_once('@')? {
        ("change", d) if d.ends_with(CHARGER_SUFFIX) => {}
        _ => return None,
    }
    fields.find_map(|f| match f {
        b"POWER_SUPPLY_PRESENT=1" => Some(true),
        b"POWER_SUPPLY_PRESENT=0" => Some(false),
        _ => None,
    })
}

/// One edge the listener reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// The UDC link: `online` true, `offline` false.
    Udc(bool),
    /// The charger: present (a cable with power) true, absent false.
    Charger(bool),
}

/// The edge a datagram carries, if any.
pub fn edge(buf: &[u8]) -> Option<Edge> {
    udc_edge(buf)
        .map(Edge::Udc)
        .or_else(|| charger_edge(buf).map(Edge::Charger))
}

/// True for exactly the host-connection uevent (`online`).
#[cfg(test)]
pub fn is_usb_host_online(buf: &[u8]) -> bool {
    udc_edge(buf) == Some(true)
}

/// Bind the socket and call `on_edge` for every UDC `online`/`offline` and charger present/absent event until it
/// returns `false` or the socket fails. A bind failure is logged once and the thread ends (no USB hand-back and no
/// power-source edges this session).
pub fn spawn(on_edge: impl Fn(Edge) -> bool + Send + 'static) {
    let mut sock = match uevent_socket() {
        Ok(s) => s,
        Err(e) => {
            crate::logf!("uevent: {e}; no USB hand-back or power edges this session");
            return;
        }
    };
    crate::logf!("uevent: listening for {UDC_DEVPATH} online/offline and charger present/absent");
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match sock.read(&mut buf) {
                Ok(n) => {
                    if let Some(e) = edge(&buf[..n]) {
                        if !on_edge(e) {
                            return;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    crate::logf!("uevent: read failed: {e}");
                    return;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{charger_edge, edge, is_usb_host_online, udc_edge, Edge};

    const ONLINE: &[u8] = b"online@/devices/platform/fsl-usb2-udc\0ACTION=online\0DEVPATH=/devices/platform/fsl-usb2-udc\0SUBSYSTEM=platform\0DRIVER=fsl-usb2-udc\0";

    #[test]
    fn udc_online_is_a_host() {
        assert!(is_usb_host_online(ONLINE));
        assert_eq!(udc_edge(ONLINE), Some(true));
        let offline = b"offline@/devices/platform/fsl-usb2-udc\0ACTION=offline\0";
        assert_eq!(udc_edge(offline), Some(false));
        assert_eq!(udc_edge(b"offline@/devices/platform/other\0"), None);
        assert_eq!(udc_edge(b"bind@/devices/platform/fsl-usb2-udc\0"), None);
    }

    #[test]
    fn everything_else_is_nothing() {
        let offline = b"offline@/devices/platform/fsl-usb2-udc\0ACTION=offline\0";
        assert!(!is_usb_host_online(offline));
        let other = b"online@/devices/platform/other-udc\0ACTION=online\0";
        assert!(!is_usb_host_online(other));
        let android = b"change@/devices/virtual/android_usb/android0\0USB_STATE=CONNECTED\0";
        assert!(!is_usb_host_online(android));
        let psy = b"change@/devices/platform/mxc_charger\0SUBSYSTEM=power_supply\0POWER_SUPPLY_ONLINE=1\0";
        assert!(!is_usb_host_online(psy));
        for g in [&b""[..], b"\0", b"garbage", b"online@", b"\xff\xfe@x\0"] {
            assert!(!is_usb_host_online(g));
        }
    }

    // Captured on device (power spike, 2026-11-23): kernel netlink payloads, NUL-separated.
    const CHARGER_ON: &[u8] = b"change@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0/power_supply/max77696-charger\0ACTION=change\0DEVPATH=/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0/power_supply/max77696-charger\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=max77696-charger\0POWER_SUPPLY_PRESENT=1\0POWER_SUPPLY_ONLINE=1\0SEQNUM=114380\0";
    const CHARGER_OFF: &[u8] = b"change@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0/power_supply/max77696-charger\0ACTION=change\0DEVPATH=/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0/power_supply/max77696-charger\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=max77696-charger\0POWER_SUPPLY_PRESENT=0\0POWER_SUPPLY_ONLINE=0\0SEQNUM=114391\0";
    const BATTERY: &[u8] = b"change@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-battery.0/power_supply/max77696-battery\0ACTION=change\0DEVPATH=/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-battery.0/power_supply/max77696-battery\0SUBSYSTEM=power_supply\0POWER_SUPPLY_NAME=max77696-battery\0POWER_SUPPLY_PRESENT=1\0POWER_SUPPLY_CAPACITY=87\0SEQNUM=114381\0";

    #[test]
    fn charger_present_and_absent() {
        assert_eq!(charger_edge(CHARGER_ON), Some(true));
        assert_eq!(charger_edge(CHARGER_OFF), Some(false));
        assert_eq!(edge(CHARGER_ON), Some(Edge::Charger(true)));
        assert_eq!(edge(CHARGER_OFF), Some(Edge::Charger(false)));
        assert_eq!(edge(ONLINE), Some(Edge::Udc(true)));
        assert_eq!(charger_edge(ONLINE), None);
    }

    #[test]
    fn charger_ignores_battery_uic_and_platform_events() {
        // The battery reports PRESENT=1 too, every ~30 s: its devpath decides.
        assert_eq!(charger_edge(BATTERY), None);
        let uic = b"change@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-uic.0/power_supply/max77696-uic\0POWER_SUPPLY_PRESENT=1\0";
        assert_eq!(charger_edge(uic), None);
        let remove = b"remove@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0\0ACTION=remove\0DEVPATH=/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0\0SUBSYSTEM=platform\0POWER_SUPPLY_PRESENT=0\0";
        assert_eq!(charger_edge(remove), None);
        let add = b"add@/devices/platform/imx-i2c.0/i2c-0/0-003c/max77696-charger.0\0ACTION=add\0";
        assert_eq!(charger_edge(add), None);
        // The right devpath with another action is not an edge either.
        let added = b"add@/devices/x/power_supply/max77696-charger\0POWER_SUPPLY_PRESENT=1\0";
        assert_eq!(charger_edge(added), None);
    }

    #[test]
    fn charger_truncated_and_garbage_are_nothing() {
        let hdr = b"change@/devices/x/max77696-charger.0/power_supply/max77696-charger\0";
        assert_eq!(charger_edge(hdr), None, "no PRESENT field");
        let junk = b"change@/devices/x/power_supply/max77696-charger\0POWER_SUPPLY_PRESENT=2\0";
        assert_eq!(charger_edge(junk), None);
        let empty = b"change@/devices/x/power_supply/max77696-charger\0POWER_SUPPLY_PRESENT=\0";
        assert_eq!(charger_edge(empty), None);
        // A payload cut inside the PRESENT value (no 0/1 yet) or inside the header.
        assert_eq!(
            charger_edge(&CHARGER_ON[..CHARGER_ON.len() - 40]),
            None,
            "cut before PRESENT"
        );
        assert_eq!(charger_edge(&CHARGER_ON[..30]), None, "cut in the header");
        for g in [&b""[..], b"\0", b"garbage", b"change@", b"\xff\xfe@x\0"] {
            assert_eq!(charger_edge(g), None);
            assert_eq!(edge(g), None);
        }
    }
}
