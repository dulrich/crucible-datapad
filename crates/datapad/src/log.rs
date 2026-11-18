//! Append-only log at `/mnt/us/datapad/logs/<name>.log`, rotated to `.1` past ~1 MB. Falls back to stderr.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

pub const DIR: &str = "/mnt/us/datapad/logs";
const CAP: u64 = 1024 * 1024;

static LOG: Mutex<Option<(PathBuf, File)>> = Mutex::new(None);

/// Open `<DIR>/<name>.log` for appending. Errors leave logging on stderr.
pub fn init(name: &str) {
    // Refused (handed back): return early, logging stays on stderr.
    let _ = crate::lifecycle::guarded_write(|| {
        let _ = fs::create_dir_all(DIR);
        let path = PathBuf::from(DIR).join(format!("{name}.log"));
        if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
            if let Ok(mut g) = LOG.lock() {
                *g = Some((path, f));
            }
        }
    });
}

/// One line to a `/tmp` log at `path` (append, best effort): the hand-back and waiter logs, which
/// stay live after the hand-back because they never touch `/mnt/us`.
pub fn line_to(path: &str, msg: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(
            f,
            "{} [{}] {msg}",
            crate::clock::stamp(),
            std::process::id()
        );
    }
}

pub fn log(msg: &str) {
    let line = format!("{} [{}] {msg}\n", crate::clock::stamp(), std::process::id());
    // try_lock: never deadlock when the panic hook logs while a log call was in flight.
    let Ok(mut g) = LOG.try_lock() else {
        eprint!("{line}");
        return;
    };
    append(&mut g, &line);
}

/// Write one line to the open log (rotating past the cap), or stderr when none is open. Silent once
/// storage was handed back to USB: neither the rotation `rename` nor the write touches `/mnt/us`.
fn append(slot: &mut Option<(PathBuf, File)>, line: &str) {
    match slot.as_mut() {
        // Refused (handed back): return early, the line is dropped.
        Some((path, f)) => {
            let _ = crate::lifecycle::guarded_write(|| {
                if f.metadata().map(|m| m.len() > CAP).unwrap_or(false) {
                    let mut old = path.clone().into_os_string();
                    old.push(".1");
                    let _ = fs::rename(&*path, &old);
                    if let Ok(nf) = OpenOptions::new().create(true).append(true).open(&*path) {
                        *f = nf;
                    }
                }
                let _ = f.write_all(line.as_bytes());
            });
        }
        None => eprint!("{line}"),
    }
}
#[macro_export]
macro_rules! logf {
    ($($a:tt)*) => { $crate::log::log(&format!($($a)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_silences_write_and_rotation() {
        let d = std::env::temp_dir().join(format!("datapad-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let path = d.join("t.log");
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let mut slot = Some((path.clone(), f));
        append(&mut slot, "one\n");
        let marker = d.join("marker");
        crate::lifecycle::test_marker(&marker);
        std::fs::write(&marker, b"").unwrap();
        // Oversize file: a rotation would rename it; silenced, it must stay untouched.
        slot.as_mut().unwrap().1.set_len(CAP + 10).unwrap();
        append(&mut slot, "two\n");
        assert!(!d.join("t.log.1").exists());
        assert_eq!(fs::metadata(&path).unwrap().len(), CAP + 10);
        fs::remove_file(&marker).unwrap();
        append(&mut slot, "three\n");
        assert!(d.join("t.log.1").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
