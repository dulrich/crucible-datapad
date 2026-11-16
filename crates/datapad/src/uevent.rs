//! Kernel uevent listener: a USB host connection (the `fsl-usb2-udc` platform device going `online`)
//! becomes `In::UsbHost`, so the session hands storage back to the host. A wall charger produces no
//! UDC `online` (measured, `references/device-logs/2026-11-15/usb-live*.log`), so it changes nothing.
//! The socket code is a std-only copy of `crates/probe/src/usb.rs` (datapad does not depend on probe),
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

/// True for exactly the host-connection uevent: `online@/devices/platform/fsl-usb2-udc` (the
/// datagram header is `action@devpath`; `offline`, other devpaths and garbage never match).
pub fn is_usb_host_online(buf: &[u8]) -> bool {
    let Some(header) = buf.split(|&b| b == 0).next() else {
        return false;
    };
    let Ok(header) = std::str::from_utf8(header) else {
        return false;
    };
    header
        .split_once('@')
        .is_some_and(|(action, devpath)| action == "online" && devpath == UDC_DEVPATH)
}

/// Bind the socket and call `on_host` for every host-connection event until it returns `false` or the
/// socket fails. A bind failure is logged once and the thread ends (no USB hand-back this session).
pub fn spawn(on_host: impl Fn() -> bool + Send + 'static) {
    let mut sock = match uevent_socket() {
        Ok(s) => s,
        Err(e) => {
            crate::logf!("uevent: {e}; no USB hand-back this session");
            return;
        }
    };
    crate::logf!("uevent: listening for {UDC_DEVPATH} online");
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match sock.read(&mut buf) {
                Ok(n) => {
                    if is_usb_host_online(&buf[..n]) && !on_host() {
                        return;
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
    use super::is_usb_host_online;

    const ONLINE: &[u8] = b"online@/devices/platform/fsl-usb2-udc\0ACTION=online\0DEVPATH=/devices/platform/fsl-usb2-udc\0SUBSYSTEM=platform\0DRIVER=fsl-usb2-udc\0";

    #[test]
    fn udc_online_is_a_host() {
        assert!(is_usb_host_online(ONLINE));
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
}
