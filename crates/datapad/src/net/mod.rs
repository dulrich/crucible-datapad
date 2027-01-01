//! The device network worker: the only Wi-Fi user of the session.
//!
//! - Pure policy (host-tested): the job [`Queue`] (Refresh dedupe, Fetch priority, prefetch dedupe),
//!   the mark-read [`Outbox`] (toggle rule, versioned flush settle), the stale-by-rev rule
//!   ([`needs_fetch`]) and prefetch selection ([`prefetch_ids`]).
//! - The worker thread ([`NetHandle::spawn`]) blocks until a job is queued, opens one Wi-Fi window
//!   ([`Wifi`]), flushes the outbox first, drains the queue in priority order, lingers for more
//!   jobs (longer while an online view is shown, [`NetHandle::set_browsing`]), then closes the window. I/O is behind [`Net`] so the loop runs on host with fakes.
//! - Shutdown: [`NetHandle`] is owned by `event_loop::session()`; dropping it (every return path) sets the
//!   stop flag, wakes the worker and **joins** it, so `with_wifi`'s guard has restored the prior
//!   `wirelessEnable` before `lifecycle::finish()` runs. Stop is checked between requests and in the
//!   linger wait: the join waits for at most one in-flight request or the Wi-Fi connect wait,
//!   plus the restore. A plain request ends by its per-call timeout (15 s in `store.rs`, 30 s in
//!   `away/fetch.rs`); a tunnelled one ([`Transport`]) sees the stop flag itself, in its handshake, connect
//!   and body, and ends within 1 s. The tunnel is dropped before the radio is restored. The panic-hook path (`finish()` from the hook) cannot
//!   join the worker; that risk is unchanged from before (a panic mid-window may leave Wi-Fi on).

use std::sync::{Mutex, MutexGuard};

/// Poison-tolerant lock: a panicked holder never wedges the session.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

mod outbox;
mod queue;
mod radio;
#[cfg(test)]
mod test_support;
mod transport;
mod worker;

pub use outbox::{flush, Outbox};
pub use queue::{needs_fetch, prefetch_ids, Job, Queue};
pub use radio::{
    bounded_exit, is_wedge, radio_on_by_window, BrowseErr, Fetched, Net, NetDone, RealWifi, Wifi,
};
pub use transport::Transport;
pub use worker::NetHandle;
