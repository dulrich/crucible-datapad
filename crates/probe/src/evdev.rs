//! Probe-side evdev use: capability description and non-blocking polling of every event node. Decode,
//! ioctl numbers and node enumeration live in the shared `evdev` crate.

use ::evdev::{
    decode_absinfo, decode_event, ev_name, event_nodes, eviocgabs, eviocgbit, eviocgname,
    ioctl_read, set_bits, RawEvent, EVENT_SIZE, EV_ABS,
};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

const O_NONBLOCK: i32 = 0o4000;

/// Human-readable capability lines for one node (name, EV bits, ABS axes).
pub fn describe(path: &str, f: &File) -> Vec<String> {
    let fd = f.as_raw_fd();
    let mut out = Vec::new();
    let mut name = [0u8; 256];
    let n = ioctl_read(fd, eviocgname(256), &mut name);
    let name = if n > 0 {
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        String::from_utf8_lossy(&name[..end]).into_owned()
    } else {
        format!("<EVIOCGNAME failed: {}>", std::io::Error::last_os_error())
    };
    out.push(format!("node {path} name=\"{name}\""));
    let mut evbits = [0u8; 4];
    let r = ioctl_read(fd, eviocgbit(0, 4), &mut evbits);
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
        let r = ioctl_read(fd, eviocgbit(EV_ABS as u32, 8), &mut absbits);
        if r >= 0 {
            for axis in set_bits(&absbits) {
                let mut raw = [0u8; 24];
                let r = ioctl_read(fd, eviocgabs(axis), &mut raw);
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
