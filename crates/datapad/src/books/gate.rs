//! The store gate (USB hand-back coordination): the write gate, the in-use pin and the guarded step.

use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Held for the duration of every store mutation step.
static STORE_GATE: Mutex<()> = Mutex::new(());

/// Held across every `lru.json` read-modify-write (the main loop's touch and the net worker's
/// touches and eviction share the file). Taken before [`step`]'s store gate, never inside it.
static LRU_LOCK: Mutex<()> = Mutex::new(());

/// Serialise one `lru.json` read-modify-write (poison-tolerant).
pub(super) fn lru_lock() -> MutexGuard<'static, ()> {
    plock(&LRU_LOCK)
}

/// The `(id, rev)` the session is reading: never superseded-deleted or evicted.
static IN_USE: Mutex<Option<(String, String)>> = Mutex::new(None);

fn plock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pin (or unpin) the book revision in use.
pub fn set_in_use(p: Option<(String, String)>) {
    *plock(&IN_USE) = p;
}

pub(super) fn in_use() -> Option<(String, String)> {
    plock(&IN_USE).clone()
}

/// Take the store gate, polling `try_lock` for at most `wait`; `None` on expiry (poison-tolerant).
pub fn gate_wait(wait: Duration) -> Option<MutexGuard<'static, ()>> {
    let deadline = Instant::now() + wait;
    loop {
        match STORE_GATE.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// One store mutation: gate held, hand-back checked first.
pub(super) fn step<T>(f: impl FnOnce() -> std::io::Result<T>) -> Result<T, String> {
    let _g = plock(&STORE_GATE);
    // Refused (handed back): `Err("storage handed back to USB")`, the step not run.
    crate::lifecycle::guarded_write(f)
        .map_err(|r| r.to_string())?
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_wait_is_bounded() {
        let g = gate_wait(Duration::from_millis(500)).unwrap();
        let t = Instant::now();
        assert!(gate_wait(Duration::from_millis(60)).is_none());
        assert!(t.elapsed() >= Duration::from_millis(55));
        drop(g);
        assert!(gate_wait(Duration::from_millis(500)).is_some());
    }
}
