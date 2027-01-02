//! Wi-Fi control behind a `Lipc` trait. Refuses to enable Wi-Fi unless the OTA check passes and
//! restores the prior `wirelessEnable` value on every path (success, error, connect timeout, panic).

use crate::ota::ota_check;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const CMD_PUBLISHER: &str = "com.lab126.cmd";
const WIRELESS_ENABLE: &str = "wirelessEnable";
const WIFID_PUBLISHER: &str = "com.lab126.wifid";
const CM_STATE: &str = "cmState";
const CONNECTED: &str = "CONNECTED";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_POLL: Duration = Duration::from_millis(500);

pub trait Lipc {
    fn get_prop(&self, publisher: &str, prop: &str) -> Result<String, String>;
    fn set_prop(&self, publisher: &str, prop: &str, value: &str) -> Result<(), String>;
}

/// Shells out to `lipc-get-prop` / `lipc-set-prop` through [`lipc_get`] / [`lipc_set`].
pub struct RealLipc;

impl Lipc for RealLipc {
    fn get_prop(&self, publisher: &str, prop: &str) -> Result<String, String> {
        lipc_get(publisher, prop)
    }

    fn set_prop(&self, publisher: &str, prop: &str, value: &str) -> Result<(), String> {
        lipc_set(publisher, prop, value)
    }
}

/// `lipc-get-prop <publisher> <prop>`, trimmed stdout. The one lipc runner, shared with datapad's
/// `RealOps`: stdin and stderr null, stdout captured.
pub fn lipc_get(publisher: &str, prop: &str) -> Result<String, String> {
    let out = lipc("lipc-get-prop", &[publisher, prop], Stdio::piped())?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// `lipc-set-prop <publisher> <prop> <value>`, all stdio null.
pub fn lipc_set(publisher: &str, prop: &str, value: &str) -> Result<(), String> {
    lipc("lipc-set-prop", &[publisher, prop, value], Stdio::null()).map(drop)
}

fn lipc(tool: &str, args: &[&str], stdout: Stdio) -> Result<Vec<u8>, String> {
    let o = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("{tool}: {e}"))?;
    if !o.status.success() {
        return Err(format!("{tool} {} exited {}", args.join(" "), o.status));
    }
    Ok(o.stdout)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiError {
    /// OTA check failed; Wi-Fi was never touched.
    OtaNotBlocked(Vec<String>),
    Lipc(String),
    /// Prior `wirelessEnable` was neither 0 nor 1.
    UnexpectedPrior(String),
    /// Never reached CONNECTED within the timeout.
    ConnectTimeout,
    /// The caller's cancel signal fired (before enabling, or during the connect wait).
    Cancelled,
}

impl std::fmt::Display for WifiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WifiError::OtaNotBlocked(b) => {
                write!(f, "OTA not blocked, refusing Wi-Fi: {}", b.join("; "))
            }
            WifiError::Lipc(s) => write!(f, "lipc: {s}"),
            WifiError::UnexpectedPrior(v) => write!(f, "unexpected wirelessEnable value {v:?}"),
            WifiError::ConnectTimeout => write!(f, "timed out waiting for CONNECTED"),
            WifiError::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for WifiError {}

#[derive(Debug, Clone, Copy)]
pub struct WifiOpts<'a> {
    pub timeout: Duration,
    pub poll: Duration,
    /// Checked before enabling the radio and around every connect poll; `None` = never cancelled.
    pub cancel: Option<&'a AtomicBool>,
}

impl WifiOpts<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::SeqCst))
    }
}

impl Default for WifiOpts<'_> {
    fn default() -> Self {
        WifiOpts {
            timeout: DEFAULT_TIMEOUT,
            poll: DEFAULT_POLL,
            cancel: None,
        }
    }
}

/// Restores the prior setting on drop (covers errors, timeouts and panics in `f`).
struct Restore<'a, L: Lipc> {
    lipc: &'a L,
    prior: &'a str,
}

impl<L: Lipc> Drop for Restore<'_, L> {
    fn drop(&mut self) {
        let _ = self
            .lipc
            .set_prop(CMD_PUBLISHER, WIRELESS_ENABLE, self.prior);
    }
}

/// Run `f` with Wi-Fi connected. OTA check first (no lipc write if it fails), then read the prior
/// `wirelessEnable`, enable it if off, wait for CONNECTED, run `f`, restore the prior value.
pub fn with_wifi<L: Lipc, T>(
    lipc: &L,
    ota_root: &Path,
    opts: WifiOpts<'_>,
    f: impl FnOnce() -> T,
) -> Result<T, WifiError> {
    ota_check(ota_root).map_err(WifiError::OtaNotBlocked)?;
    let prior = lipc
        .get_prop(CMD_PUBLISHER, WIRELESS_ENABLE)
        .map_err(WifiError::Lipc)?;
    let prior = prior.trim().to_string();
    if prior != "0" && prior != "1" {
        return Err(WifiError::UnexpectedPrior(prior));
    }
    if opts.cancelled() {
        return Err(WifiError::Cancelled);
    }
    let _guard = if prior == "0" {
        // Arm the restore before enabling: a failed or partial set is still undone.
        let g = Restore {
            lipc,
            prior: &prior,
        };
        lipc.set_prop(CMD_PUBLISHER, WIRELESS_ENABLE, "1")
            .map_err(WifiError::Lipc)?;
        Some(g)
    } else {
        None
    };
    wait_connected(lipc, opts)?;
    Ok(f())
}

fn wait_connected<L: Lipc>(lipc: &L, opts: WifiOpts<'_>) -> Result<(), WifiError> {
    let start = Instant::now();
    loop {
        if opts.cancelled() {
            return Err(WifiError::Cancelled);
        }
        let st = lipc
            .get_prop(WIFID_PUBLISHER, CM_STATE)
            .map_err(WifiError::Lipc)?;
        if st.trim() == CONNECTED {
            return Ok(());
        }
        if start.elapsed() >= opts.timeout {
            return Err(WifiError::ConnectTimeout);
        }
        sleep(opts.poll);
        if opts.cancelled() {
            return Err(WifiError::Cancelled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ota::tests::temp_root;
    use std::cell::RefCell;

    struct Fake {
        enable: RefCell<String>,
        state: String,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(enable: &str, state: &str) -> Fake {
            Fake {
                enable: RefCell::new(enable.into()),
                state: state.into(),
                calls: RefCell::new(Vec::new()),
            }
        }
        fn sets(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .filter(|c| c.starts_with("set"))
                .cloned()
                .collect()
        }
    }

    impl Lipc for Fake {
        fn get_prop(&self, p: &str, k: &str) -> Result<String, String> {
            self.calls.borrow_mut().push(format!("get {p} {k}"));
            Ok(if k == WIRELESS_ENABLE {
                self.enable.borrow().clone()
            } else {
                self.state.clone()
            })
        }
        fn set_prop(&self, p: &str, k: &str, v: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("set {p} {k} {v}"));
            *self.enable.borrow_mut() = v.into();
            Ok(())
        }
    }

    const FAST: WifiOpts<'static> = WifiOpts {
        timeout: Duration::from_millis(30),
        poll: Duration::from_millis(2),
        cancel: None,
    };

    fn ok_root(tag: &str) -> std::path::PathBuf {
        temp_root(tag, &["otaupd~", "otav3~"])
    }

    #[test]
    fn refuses_when_ota_not_blocked() {
        let l = Fake::new("0", "CONNECTED");
        let root = temp_root("wifi-stock", &["otaupd", "otav3"]);
        let r = with_wifi(&l, &root, FAST, || panic!("must not run"));
        assert!(matches!(r, Err(WifiError::OtaNotBlocked(b)) if b.len() == 4));
        assert!(l.calls.borrow().is_empty(), "no lipc call at all");
    }

    #[test]
    fn enables_runs_and_restores() {
        let l = Fake::new("0", "CONNECTED");
        let r = with_wifi(&l, &ok_root("wifi-a"), FAST, || 7).unwrap();
        assert_eq!(r, 7);
        assert_eq!(
            l.sets(),
            [
                "set com.lab126.cmd wirelessEnable 1",
                "set com.lab126.cmd wirelessEnable 0"
            ]
        );
        assert_eq!(*l.enable.borrow(), "0");
    }

    #[test]
    fn restores_when_f_returns_error() {
        let l = Fake::new("0", "CONNECTED");
        let r = with_wifi(&l, &ok_root("wifi-b"), FAST, || Err::<(), &str>("boom")).unwrap();
        assert_eq!(r, Err("boom"));
        assert_eq!(*l.enable.borrow(), "0");
    }

    #[test]
    fn restores_when_f_panics() {
        let l = Fake::new("0", "CONNECTED");
        let root = ok_root("wifi-p");
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_wifi(&l, &root, FAST, || panic!("f panicked"))
        }));
        assert!(r.is_err());
        assert_eq!(*l.enable.borrow(), "0");
    }

    #[test]
    fn restores_on_connect_timeout() {
        let l = Fake::new("0", "CONNECTING");
        let r = with_wifi(&l, &ok_root("wifi-c"), FAST, || ());
        assert_eq!(r, Err(WifiError::ConnectTimeout));
        assert_eq!(*l.enable.borrow(), "0");
        assert_eq!(l.sets().len(), 2);
    }

    #[test]
    fn already_on_is_a_noop_enable_and_stays_on() {
        let l = Fake::new("1", "CONNECTED");
        with_wifi(&l, &ok_root("wifi-d"), FAST, || ()).unwrap();
        assert!(l.sets().is_empty());
        assert_eq!(*l.enable.borrow(), "1");
    }

    #[test]
    fn already_on_but_not_connected_times_out_without_writes() {
        let l = Fake::new("1", "DISCONNECTED");
        let r = with_wifi(&l, &ok_root("wifi-e"), FAST, || ());
        assert_eq!(r, Err(WifiError::ConnectTimeout));
        assert!(l.sets().is_empty());
    }

    #[test]
    fn unexpected_prior_value_is_rejected_untouched() {
        let l = Fake::new("maybe", "CONNECTED");
        let r = with_wifi(&l, &ok_root("wifi-f"), FAST, || ());
        assert_eq!(r, Err(WifiError::UnexpectedPrior("maybe".into())));
        assert!(l.sets().is_empty());
    }

    #[test]
    fn cancel_during_connect_wait_returns_promptly_and_restores_prior() {
        let l = Fake::new("0", "CONNECTING");
        let cancel = AtomicBool::new(false);
        let opts = WifiOpts {
            timeout: Duration::from_secs(30),
            poll: Duration::from_millis(5),
            cancel: Some(&cancel),
        };
        let t = Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                sleep(Duration::from_millis(40));
                cancel.store(true, Ordering::SeqCst);
            });
            with_wifi(&l, &ok_root("wifi-x"), opts, || panic!("must not run"))
        });
        assert_eq!(r, Err(WifiError::Cancelled));
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "well under the 30 s timeout"
        );
        assert_eq!(
            l.sets(),
            [
                "set com.lab126.cmd wirelessEnable 1",
                "set com.lab126.cmd wirelessEnable 0"
            ]
        );
        assert_eq!(*l.enable.borrow(), "0");
    }

    #[test]
    fn cancel_before_enabling_never_writes() {
        let l = Fake::new("0", "CONNECTED");
        let cancel = AtomicBool::new(true);
        let opts = WifiOpts {
            cancel: Some(&cancel),
            ..FAST
        };
        let r = with_wifi(&l, &ok_root("wifi-y"), opts, || panic!("must not run"));
        assert_eq!(r, Err(WifiError::Cancelled));
        assert!(l.sets().is_empty(), "no set at all, in particular no 1");
    }
}
