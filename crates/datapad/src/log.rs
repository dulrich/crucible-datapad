//! Append-only log at `/mnt/us/datapad/logs/<name>.log`, rotated to `.1` past ~1 MB. Falls back to stderr.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

pub const DIR: &str = "/mnt/us/datapad/logs";
const CAP: u64 = 1024 * 1024;
/// How long a line waits for another thread's line; a write takes a few ms.
const LOCK_WAIT: Duration = Duration::from_millis(500);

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
    let Some(mut g) = lock_within(&LOG, LOCK_WAIT) else {
        eprint!("{line}");
        return;
    };
    append(&mut g, &line);
}

/// Take the lock, waiting at most `wait` for another thread. Bounded, so that the panic hook never
/// deadlocks when it logs while a log call was in flight on its own thread; `None` then.
fn lock_within<T>(m: &Mutex<T>, wait: Duration) -> Option<MutexGuard<'_, T>> {
    let t = Instant::now();
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::WouldBlock) if t.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return None,
        }
    }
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
    fn a_line_waits_for_another_thread_but_not_forever() {
        let m = Mutex::new(());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let held = m.lock().unwrap();
            s.spawn(|| {
                tx.send(()).unwrap();
                assert!(lock_within(&m, Duration::from_secs(60)).is_some());
            });
            rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(20));
            drop(held);
        });
        let _held = m.lock().unwrap();
        assert!(lock_within(&m, Duration::from_millis(10)).is_none());
    }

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
