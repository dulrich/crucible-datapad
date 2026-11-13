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
    let _ = fs::create_dir_all(DIR);
    let path = PathBuf::from(DIR).join(format!("{name}.log"));
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        if let Ok(mut g) = LOG.lock() {
            *g = Some((path, f));
        }
    }
}

pub fn log(msg: &str) {
    let line = format!("{} [{}] {msg}\n", crate::clock::stamp(), std::process::id());
    // try_lock: never deadlock when the panic hook logs while a log call was in flight.
    let Ok(mut g) = LOG.try_lock() else {
        eprint!("{line}");
        return;
    };
    match g.as_mut() {
        Some((path, f)) => {
            if f.metadata().map(|m| m.len() > CAP).unwrap_or(false) {
                let mut old = path.clone().into_os_string();
                old.push(".1");
                let _ = fs::rename(&*path, &old);
                if let Ok(nf) = OpenOptions::new().create(true).append(true).open(&*path) {
                    *f = nf;
                }
            }
            let _ = f.write_all(line.as_bytes());
        }
        None => eprint!("{line}"),
    }
}

#[macro_export]
macro_rules! logf {
    ($($a:tt)*) => { $crate::log::log(&format!($($a)*)) };
}
