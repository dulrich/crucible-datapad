//! `datapad book-wait`: the detached waiter that starts the reader and relaunches datapad on close.

use std::time::Duration;

use crate::bookshelf::open::{context_is_book, reader_uri};
use crate::bookshelf::{
    BOOK_LOG, HOME_VIEW, LIBRARY_APP, LIBRARY_VIEW, OPEN_WAIT_MS, PIDFILE, POLL, PRESTART_MS,
    READER_APP, REISSUE_MS, SETTINGS_APP, SETTLE_MS,
};
use crate::log::line_to;
use crate::sysops::{SystemOps, APPMGRD};
use crate::waiter::{self, Step};

// ---- waiter -----------------------------------------------------------------------------------

/// One appmgrd poll, classified against the book's encoded path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Obs {
    /// The reader with this book ([`context_is_book`]).
    Reading,
    /// The reader with another context (another book).
    OtherBook,
    /// `KPPMainApp` in `KPP_HOME` (`library` false) or `KPP_LIBRARY` (true); `storage` is the
    /// volumd check, read only in the settle.
    Main {
        library: bool,
        storage: Option<bool>,
    },
    /// Stock Settings (opened from the reader; Back returns to the book).
    Settings,
    /// `KPPMainApp` with no view yet (a transition seen between apps), or a lipc error.
    Unknown,
    /// Any other app or `KPPMainApp` view (Store, ...).
    Elsewhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Before the first `start`: the restore's Home is settling.
    Prestart,
    Opening,
    Reading,
    Settle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Stay in (or move to) this phase; the bool says the phase changed (restart its clock).
    Poll(Phase, bool),
    /// Issue the first reader `start` and move to Opening (Prestart only).
    Start,
    /// Re-issue the reader `start` once (Opening only).
    Reissue,
    Exit,
    Launch,
}

/// The pure step: `prev` is the previous poll's observation (Prestart stability), `elapsed_ms` the
/// time spent in `phase`, `reissued` says the one re-issue is spent.
///
/// After the reader has shown this book: Home or Library → settle then relaunch; Settings or a
/// transient empty view → still reading; another book, another app → exit.
pub fn decide(phase: Phase, obs: Obs, prev: Obs, elapsed_ms: u64, reissued: bool) -> Next {
    match (phase, obs) {
        (Phase::Prestart, Obs::Reading) => Next::Poll(Phase::Reading, true),
        // Transition-aware: one Home poll may be the pre-restore state followed by empty views.
        (Phase::Prestart, Obs::Main { .. }) if obs == prev => Next::Start,
        (Phase::Prestart, _) if elapsed_ms >= PRESTART_MS => Next::Start,
        (Phase::Prestart, _) => Next::Poll(Phase::Prestart, false),
        (Phase::Opening, Obs::Reading) => Next::Poll(Phase::Reading, true),
        (Phase::Opening, _) if elapsed_ms >= OPEN_WAIT_MS => Next::Exit,
        (Phase::Opening, _) if elapsed_ms >= REISSUE_MS && !reissued => Next::Reissue,
        (Phase::Opening, _) => Next::Poll(Phase::Opening, false),
        (Phase::Reading, Obs::Reading | Obs::Unknown | Obs::Settings) => {
            Next::Poll(Phase::Reading, false)
        }
        (Phase::Reading, Obs::Main { .. }) => Next::Poll(Phase::Settle, true),
        (Phase::Reading, _) => Next::Exit,
        (
            Phase::Settle,
            Obs::Main {
                storage: Some(true),
                ..
            },
        ) if elapsed_ms >= SETTLE_MS => Next::Launch,
        (
            Phase::Settle,
            Obs::Main {
                storage: Some(false),
                ..
            },
        ) => Next::Exit,
        (Phase::Settle, Obs::Main { .. }) => Next::Poll(Phase::Settle, false),
        // The shape was lost during the settle.
        (Phase::Settle, _) => Next::Exit,
    }
}

/// Read appmgrd (and, in the settle, volumd via [`waiter::volumd`]).
pub fn observe(ops: &mut dyn SystemOps, enc: &str, phase: Phase, log: &dyn Fn(&str)) -> Obs {
    let mut get = |k: &str| match ops.lipc_get(APPMGRD, k) {
        Ok(v) => Some(v.trim().to_string()),
        Err(e) => {
            log(&format!("book-wait: {k}: {e}"));
            None
        }
    };
    let (Some(app), Some(ctx), Some(view)) =
        (get("activeApp"), get("activeContext"), get("activeView"))
    else {
        return Obs::Unknown;
    };
    let obs = if app == READER_APP {
        if context_is_book(&ctx, enc) {
            Obs::Reading
        } else {
            Obs::OtherBook
        }
    } else if app == SETTINGS_APP {
        Obs::Settings
    } else if app == LIBRARY_APP && (view == LIBRARY_VIEW || view == HOME_VIEW) {
        let storage =
            (phase == Phase::Settle).then(|| waiter::volumd(ops, log) == waiter::Vol::Back);
        Obs::Main {
            library: view == LIBRARY_VIEW,
            storage,
        }
    } else if app == LIBRARY_APP && view.is_empty() {
        Obs::Unknown
    } else {
        Obs::Elsewhere
    };
    if !matches!(obs, Obs::Reading) || phase != Phase::Reading {
        log(&format!(
            "book-wait: {phase:?} app={app} ctx={ctx} view={view} -> {obs:?}"
        ));
    }
    obs
}

/// The waiting loop: true means relaunch, false means exit leaving the stock UI.
pub fn wait(
    ops: &mut dyn SystemOps,
    enc: &str,
    now_ms: &mut dyn FnMut() -> u64,
    sleep: &mut dyn FnMut(Duration),
    log: &dyn Fn(&str),
) -> bool {
    let mut reissued = false;
    let mut prev = Obs::Unknown;
    let uri = reader_uri(enc);
    log(&format!(
        "book-wait: waiting up to {PRESTART_MS} ms for Home to settle, then starting {uri}"
    ));
    waiter::poll_loop(Phase::Prestart, POLL, now_ms, sleep, |phase, elapsed| {
        let obs = observe(ops, enc, phase, log);
        let next = decide(phase, obs, prev, elapsed(), reissued);
        prev = obs;
        match next {
            Next::Start => {
                let why = if matches!(obs, Obs::Main { .. }) {
                    "Home settled"
                } else {
                    "settle bound reached"
                };
                match ops.lipc_set(APPMGRD, "start", &uri) {
                    Ok(()) => log(&format!("book-wait: {why}; start {uri}: ok")),
                    Err(e) => log(&format!("book-wait: {why}; start {uri}: FAILED: {e}")),
                }
                log("book-wait: Prestart -> Opening");
                Step::Enter(Phase::Opening)
            }
            Next::Exit => {
                log(&format!(
                    "book-wait: {phase:?} ended by {obs:?}; not relaunching"
                ));
                Step::Done(false)
            }
            Next::Launch => {
                log(&format!(
                    "book-wait: back to {obs:?} (settled), storage live; relaunching"
                ));
                Step::Done(true)
            }
            Next::Reissue => {
                reissued = true;
                match ops.lipc_set(APPMGRD, "start", &uri) {
                    Ok(()) => log(&format!("book-wait: re-issued start {uri}")),
                    Err(e) => log(&format!("book-wait: re-issue start FAILED: {e}")),
                }
                Step::Stay
            }
            Next::Poll(p, true) => {
                log(&format!("book-wait: {phase:?} -> {p:?}"));
                Step::Enter(p)
            }
            Next::Poll(_, false) => Step::Stay,
        }
    })
}

pub fn run(enc: &str) -> i32 {
    let log = |m: &str| line_to(BOOK_LOG, m);
    waiter::run(
        PIDFILE,
        "book-wait",
        "book-wait",
        &log,
        &log,
        |ops, now_ms, sleep, log| wait(ops, enc, now_ms, sleep, log),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookshelf::test_support::Mgr;
    use std::cell::{Cell, RefCell};

    const ENC: &str = "/mnt/us/documents/Politics_%20A.mobi";

    fn home() -> (&'static str, String, &'static str) {
        (
            LIBRARY_APP,
            "KPP_HOME:0:app://com.lab126.KPPMainApp?view=KPP_HOME".into(),
            "KPP_HOME",
        )
    }
    fn lib() -> (&'static str, String, &'static str) {
        (
            LIBRARY_APP,
            "KPP_LIBRARY:0:app://com.lab126.KPPMainApp?view=KPP_LIBRARY".into(),
            LIBRARY_VIEW,
        )
    }
    fn reading(enc: &str) -> (&'static str, String, &'static str) {
        (
            READER_APP,
            format!(":1:app://com.lab126.booklet.reader{enc}"),
            "",
        )
    }

    /// Runs the loop on a fake clock; returns (relaunch, re-issued starts, polls).
    fn sim(
        script: Vec<(&'static str, String, &'static str)>,
        storage_back: bool,
    ) -> (bool, usize, usize) {
        let mut m = Mgr {
            polls: script.into(),
            cur: home(),
            storage_back,
            ..Mgr::default()
        };
        let t = Cell::new(0u64);
        let n = RefCell::new(0usize);
        let go = wait(
            &mut m,
            ENC,
            &mut || t.get(),
            &mut |d| {
                *n.borrow_mut() += 1;
                assert!(*n.borrow() < 10_000, "runaway");
                t.set(t.get() + d.as_millis() as u64);
            },
            &|_| {},
        );
        (go, m.sets.len(), m.gets)
    }

    fn pre_restore_home() -> (&'static str, String, &'static str) {
        (
            LIBRARY_APP,
            ":0:app://com.lab126.KPPMainApp".into(),
            HOME_VIEW,
        )
    }
    fn home_loading() -> (&'static str, String, &'static str) {
        (
            LIBRARY_APP,
            ":0:app://com.lab126.KPPMainApp?view=KPP_HOME".into(),
            "",
        )
    }
    fn settings() -> (&'static str, String, &'static str) {
        (
            SETTINGS_APP,
            ":5:app://com.lab126.booklet.settings".into(),
            "",
        )
    }
    /// The reader back from Settings: this book's path followed by a query (watch.log line 13).
    fn reading_query(enc: &str) -> (&'static str, String, &'static str) {
        (
            READER_APP,
            format!(
                ":1:app://com.lab126.booklet.reader{enc}?readerHandlerId=0&path=%2fmnt%2fus%2fdocuments%2fx&cdeType=EBOK"
            ),
            "",
        )
    }

    #[test]
    fn never_opens_exits_after_start_and_one_reissue() {
        let (go, sets, polls) = sim(vec![home()], true);
        assert!(!go);
        assert_eq!(sets, 2, "the settled start, then one re-issue");
        // 2 Prestart polls (stable Home at 1 s), then 20 Opening polls to the 20 s cap.
        assert_eq!(polls, 22);
    }

    #[test]
    fn settled_home_starts_on_the_second_poll() {
        let mut m = Mgr {
            polls: vec![home(), home(), reading(ENC), lib()].into(),
            cur: home(),
            storage_back: true,
            ..Mgr::default()
        };
        let t = Cell::new(0u64);
        let started_at = Cell::new(None::<u64>);
        let go = wait(
            &mut m,
            ENC,
            &mut || t.get(),
            &mut |d| t.set(t.get() + d.as_millis() as u64),
            &|l| {
                if l.contains("Home settled; start") {
                    started_at.set(Some(t.get()));
                }
            },
        );
        assert!(go);
        assert_eq!(m.sets.len(), 1);
        assert_eq!(started_at.get(), Some(1_000));
        let main = Obs::Main {
            library: false,
            storage: None,
        };
        assert_eq!(decide(Phase::Prestart, main, main, 0, false), Next::Start);
        assert_eq!(
            decide(Phase::Prestart, main, Obs::Unknown, 0, false),
            Next::Poll(Phase::Prestart, false)
        );
        assert_eq!(
            decide(
                Phase::Prestart,
                Obs::Unknown,
                Obs::Unknown,
                PRESTART_MS,
                false
            ),
            Next::Start
        );
    }

    /// The 0.7.0 book log: Home before the restore, then empty views (the start would be lost),
    /// the reader, then `← Home` → relaunch.
    #[test]
    fn book_log_race_then_home_relaunches() {
        let mut s = vec![pre_restore_home()];
        s.extend(vec![home_loading(); 10]);
        s.push(reading(ENC));
        s.push(reading(ENC));
        s.push((
            LIBRARY_APP,
            "KPP_HOME:0:app://com.lab126.KPPMainApp?view=KPP_HOME".into(),
            HOME_VIEW,
        ));
        let mut m = Mgr {
            polls: s.into(),
            cur: home(),
            storage_back: true,
            ..Mgr::default()
        };
        let t = Cell::new(0u64);
        let starts = RefCell::new(Vec::<u64>::new());
        let go = wait(
            &mut m,
            ENC,
            &mut || t.get(),
            &mut |d| t.set(t.get() + d.as_millis() as u64),
            &|l| {
                if l.contains("start app://") && !l.contains("FAILED") {
                    starts.borrow_mut().push(t.get());
                }
            },
        );
        assert!(go, "Home after reading relaunches");
        // The lone Home poll is not stable: start at the 5 s bound, re-issue 4 s later (9 s in all).
        assert_eq!(*starts.borrow(), [PRESTART_MS, PRESTART_MS + REISSUE_MS]);
        assert_eq!(m.sets.len(), 2);
    }

    #[test]
    fn not_active_soon_reissues_then_opens() {
        let mut s = vec![home(); 6];
        s.push(reading(ENC));
        s.push(lib());
        let (go, sets, _) = sim(s, true);
        assert!(go);
        assert_eq!(sets, 2, "start at 1 s, re-issue at 5 s");
        assert_eq!(
            decide(
                Phase::Opening,
                Obs::Elsewhere,
                Obs::Elsewhere,
                REISSUE_MS,
                false
            ),
            Next::Reissue
        );
        assert_eq!(
            decide(
                Phase::Opening,
                Obs::Elsewhere,
                Obs::Elsewhere,
                REISSUE_MS,
                true
            ),
            Next::Poll(Phase::Opening, false)
        );
    }

    #[test]
    fn opens_then_library_relaunches_after_settle() {
        let (go, sets, polls) = sim(vec![home(), reading(ENC), reading(ENC), lib()], true);
        assert!(go);
        assert_eq!(sets, 0, "the reader was already up: no start needed");
        assert!(polls >= 5, "settled ({polls})");
    }

    #[test]
    fn opens_then_home_relaunches() {
        assert!(sim(vec![reading(ENC), home()], true).0);
    }

    #[test]
    fn library_scheme_file_context_counts_as_reading() {
        let file = (READER_APP, format!(":1:file://{ENC}"), "");
        assert!(sim(vec![file, lib()], true).0);
    }

    /// watch.log lines 10-16: Settings from inside the reader (history moving between Library,
    /// reader and Settings URIs), Back to the book with a query-suffixed context, Settings again,
    /// then `← Home` → relaunch.
    #[test]
    fn settings_detour_then_home_relaunches() {
        let s = vec![
            reading(ENC),
            settings(),
            settings(),
            settings(),
            reading_query(ENC),
            settings(),
            settings(),
            settings(),
            reading_query(ENC),
            home(),
        ];
        assert!(sim(s, true).0);
        assert_eq!(
            decide(Phase::Reading, Obs::Settings, Obs::Reading, 0, false),
            Next::Poll(Phase::Reading, false)
        );
        // Settings during the settle loses the shape.
        assert_eq!(
            decide(Phase::Settle, Obs::Settings, Obs::Reading, 0, false),
            Next::Exit
        );
    }

    #[test]
    fn book_match_is_the_path_up_to_the_query() {
        assert!(context_is_book(&reading_query(ENC).1, ENC));
        assert!(context_is_book(&format!(":1:file://{ENC}"), ENC));
        let other =
            format!(":1:app://com.lab126.booklet.reader/mnt/us/documents/Other.kfx?path={ENC}");
        assert!(!context_is_book(&other, ENC), "the query never matches");
        assert!(
            !sim(
                vec![reading(ENC), settings(), (READER_APP, other, "")],
                true
            )
            .0
        );
    }

    #[test]
    fn other_book_context_exits() {
        assert!(
            !sim(
                vec![reading(ENC), reading("/mnt/us/documents/Other.kfx")],
                true
            )
            .0
        );
    }

    #[test]
    fn home_or_library_but_storage_exported_exits() {
        assert!(!sim(vec![reading(ENC), lib()], false).0);
        assert!(!sim(vec![reading(ENC), home()], false).0);
    }

    #[test]
    fn shape_lost_during_settle_exits() {
        let store = ("com.lab126.store", "x".into(), "");
        assert!(!sim(vec![reading(ENC), lib(), store], true).0);
        assert_eq!(
            decide(Phase::Settle, Obs::Unknown, Obs::Unknown, 0, true),
            Next::Exit
        );
        assert_eq!(
            decide(
                Phase::Settle,
                Obs::Main {
                    library: true,
                    storage: Some(true)
                },
                Obs::Unknown,
                SETTLE_MS - 1,
                true
            ),
            Next::Poll(Phase::Settle, false)
        );
    }

    #[test]
    fn another_app_while_reading_exits_but_a_transition_does_not() {
        let other = ("com.lab126.store", "x".into(), "");
        assert!(!sim(vec![reading(ENC), other], true).0);
        let transition = (LIBRARY_APP, ":0:app://com.lab126.KPPMainApp".into(), "");
        assert!(sim(vec![reading(ENC), transition, lib()], true).0);
    }
}
