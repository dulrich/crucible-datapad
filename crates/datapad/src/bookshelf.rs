//! The Bookshelf: the stock library's book list (`/var/local/cc.db`, read-only via the on-device
//! `sqlite3`), the hand-off of one book to the stock reader, and `datapad book-wait`, the detached
//! waiter that issues the reader start once the restore's Home has settled and relaunches datapad
//! when the reader closes back to Home or the Library.
//!
//! Output escaping: every text field is selected as `hex(...)` (uppercase hex of its UTF-8 bytes),
//! so a `|` or newline in a title or in `j_credits` can never split a row or a field; the numeric
//! fields are plain. Rows are `|`-separated (sqlite3's default list mode), one per line.
//!
//! The waiter logs only to [`BOOK_LOG`] and never writes `/mnt/us`; its pidfile is its own
//! ([`PIDFILE`]), so a live USB `relaunch-wait` and a book waiter never block each other.

use std::sync::Mutex;
use std::time::Duration;

use ui::BookEntry;

use crate::clock;
use crate::relaunch;
use crate::sysops::{SystemOps, APPMGRD};

pub const DB: &str = "/var/local/cc.db";
pub const SQLITE: &str = "/usr/bin/sqlite3";
pub const READER_APP: &str = "com.lab126.booklet.reader";
pub const READER_URI: &str = "app://com.lab126.booklet.reader";
pub const LIBRARY_APP: &str = "com.lab126.KPPMainApp";
pub const LIBRARY_VIEW: &str = "KPP_LIBRARY";
pub const HOME_VIEW: &str = "KPP_HOME";
/// Stock Settings, opened from inside the reader (Back returns to the book).
pub const SETTINGS_APP: &str = "com.lab126.booklet.settings";
pub const PIDFILE: &str = "/tmp/datapad-book-wait.pid";
/// Live book hand-off log (`/tmp`: the waiter never writes `/mnt/us` while the user reads).
pub const BOOK_LOG: &str = "/tmp/datapad-book.log";
pub const POLL: Duration = Duration::from_secs(1);
/// Before the first `start`: wait at most this long for the restore's Home to settle (the same
/// non-empty `KPPMainApp` view on two consecutive polls); a start issued mid-transition is lost.
pub const PRESTART_MS: u64 = 5_000;
/// Opening cap (from the start): the reader with this book never became active → exit, no relaunch.
pub const OPEN_WAIT_MS: u64 = 20_000;
/// Not active this long after the start → re-issue the same `start` once.
pub const REISSUE_MS: u64 = 4_000;
/// `cc.db` busy timeout per query (the stock UI holds it just after a reader close).
pub const BUSY_TIMEOUT_MS: u64 = 1_000;
/// Query attempts while the database reports locked, and the pause between them.
pub const LOCK_ATTEMPTS: usize = 3;
pub const LOCK_RETRY_GAP: Duration = Duration::from_millis(500);
/// The Library shape (and storage) must hold this long before the relaunch.
pub const SETTLE_MS: u64 = 1_000;

/// Mime types the stock reader opens (spike v1/v2).
pub const MIMES: [&str; 4] = [
    "application/x-kfx-ebook",
    "application/x-mobipocket-ebook",
    "application/x-mobi8-ebook",
    "application/pdf",
];

/// The fixed list query: hex text fields (see the module doc), handled mimes under
/// `/mnt/us/documents/`, most recently opened first.
pub const QUERY: &str = "SELECT hex(p_location), hex(coalesce(p_titles_0_nominal,'')), \
hex(coalesce(j_credits,'')), coalesce(p_lastAccess,''), coalesce(p_percentFinished,''), p_mimeType \
FROM Entries WHERE p_mimeType IN ('application/x-kfx-ebook','application/x-mobipocket-ebook',\
'application/x-mobi8-ebook','application/pdf') AND p_location LIKE '/mnt/us/documents/%' \
ORDER BY p_lastAccess DESC;";

/// One line to [`BOOK_LOG`] (append, best effort).
pub fn book_log(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(BOOK_LOG)
    {
        let _ = writeln!(f, "{} [{}] {msg}", clock::stamp(), std::process::id());
    }
}

// ---- list -------------------------------------------------------------------------------------

/// Whether a failed `sqlite3 -readonly` run means the option itself is unsupported (then the
/// caller retries once with a `file:...?mode=ro` URI; any other failure is final).
pub fn readonly_rejected(success: bool, stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    !success && (e.contains("unknown option") || (e.contains("readonly") && e.contains("option")))
}

/// The SQL argument: a busy timeout (plain SQL, so no `-cmd` support is needed; its one-field
/// echo row is dropped by [`parse`]), then [`QUERY`].
pub fn sql_arg() -> String {
    format!("PRAGMA busy_timeout={BUSY_TIMEOUT_MS}; {QUERY}")
}

/// The argv of the two read-only attempts: `-readonly`, then the `mode=ro` URI.
pub fn sqlite_args(fallback: bool) -> Vec<String> {
    if fallback {
        vec![format!("file:{DB}?mode=ro"), sql_arg()]
    } else {
        vec!["-readonly".into(), DB.into(), sql_arg()]
    }
}

/// Whether a failed query is the transient lock (SQLITE_BUSY: exit status 5 or the message).
pub fn is_locked(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("database is locked") || e.contains("exit status: 5")
}

/// `RealOps::books_query`: run the query read-only, falling back once (never a writable open).
pub fn run_query() -> Result<String, String> {
    let once = |fallback: bool| {
        std::process::Command::new(SQLITE)
            .args(sqlite_args(fallback))
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("{SQLITE}: {e}"))
    };
    let mut o = once(false)?;
    if readonly_rejected(o.status.success(), &String::from_utf8_lossy(&o.stderr)) {
        crate::logf!("bookshelf: sqlite3 -readonly unsupported; retrying with mode=ro");
        o = once(true)?;
    }
    if !o.status.success() {
        return Err(format!(
            "sqlite3 exited {}: {}",
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn unhex(s: &str) -> Option<String> {
    let b = s.trim().as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let v = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let bytes: Option<Vec<u8>> = b
        .chunks(2)
        .map(|p| Some(v(p[0])? << 4 | v(p[1])?))
        .collect();
    String::from_utf8(bytes?).ok()
}

/// The first credit's name (`[{"name":{"display":..}}]`, or a plain string name); best effort.
pub fn first_author(credits: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(credits).ok()?;
    let name = v.as_array()?.first()?.get("name")?;
    let s = name
        .get("display")
        .and_then(|d| d.as_str())
        .or_else(|| name.as_str())?
        .trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// Parse the query output; malformed rows and unhandled mimes are dropped.
pub fn parse(out: &str) -> Vec<BookEntry> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.trim_end_matches('\r').split('|').collect();
            if f.len() != 6 || !MIMES.contains(&f[5].trim()) {
                return None;
            }
            let path = unhex(f[0])?;
            if !path.starts_with("/mnt/us/documents/") {
                return None;
            }
            let title = unhex(f[1])
                .map(|t| t.replace(['\n', '\r'], " ").trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(&path).to_string());
            let author = unhex(f[2]).and_then(|c| first_author(&c));
            let percent = f[4]
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|p| p.is_finite())
                .map(|p| p.clamp(0.0, 100.0).round() as u8);
            Some(BookEntry {
                title,
                author,
                path,
                last_access: f[3].trim().parse().ok(),
                percent,
                book: None,
            })
        })
        .collect()
}

/// Read the list through `ops`: the books, or the error (the session logs it once and shows a note).
/// A locked database is retried up to [`LOCK_ATTEMPTS`] times (each query also waits
/// [`BUSY_TIMEOUT_MS`] inside sqlite3).
pub fn load(ops: &mut dyn SystemOps) -> Result<Vec<BookEntry>, String> {
    load_with(ops, &mut std::thread::sleep)
}

pub fn load_with(
    ops: &mut dyn SystemOps,
    sleep: &mut dyn FnMut(Duration),
) -> Result<Vec<BookEntry>, String> {
    let mut attempt = 1;
    loop {
        match ops.books_query() {
            Ok(o) => return Ok(parse(&o)),
            Err(e) if is_locked(&e) && attempt < LOCK_ATTEMPTS => {
                crate::logf!(
                    "bookshelf: cc.db locked (attempt {attempt}/{LOCK_ATTEMPTS}): {e}; retrying"
                );
                attempt += 1;
                sleep(LOCK_RETRY_GAP);
            }
            Err(e) => return Err(e),
        }
    }
}

// ---- open -------------------------------------------------------------------------------------

/// Percent-encode a path for the appmgrd reader URI: every byte outside `A-Za-z0-9-._~/` becomes
/// `%XX` (uppercase), so space, `%`, `#`, `?` and each UTF-8 byte are encoded; `/` stays literal.
pub fn encode_path(path: &str) -> String {
    let mut s = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub fn reader_uri(encoded: &str) -> String {
    format!("{READER_URI}{encoded}")
}

static OPEN: Mutex<Option<String>> = Mutex::new(None);

/// The session's book-open request (the raw path), acted on by `run` after `finish()`.
pub fn request_open(path: &str) {
    *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_string());
}

pub fn take_open() -> Option<String> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// After the restore: spawn the waiter, which issues the reader start once the restore's Home has
/// settled ([`PRESTART_MS`]). If the spawn fails, start the reader directly (no relaunch follows).
pub fn open_after_restore(
    ops: &mut dyn SystemOps,
    path: &str,
    spawn: &mut dyn FnMut(&str) -> Result<(), String>,
    log: &dyn Fn(&str),
) {
    let enc = encode_path(path);
    match spawn(&enc) {
        Ok(()) => log("book: waiter spawned; it starts the reader"),
        Err(e) => {
            log(&format!(
                "book: spawn waiter FAILED: {e}; starting the reader directly"
            ));
            let uri = reader_uri(&enc);
            match ops.lipc_set(APPMGRD, "start", &uri) {
                Ok(()) => log(&format!("book: start {uri}: ok")),
                Err(e) => log(&format!("book: start {uri}: FAILED: {e}")),
            }
        }
    }
}

/// Whether an appmgrd `activeContext` names this book: the context up to any `?` (the reader
/// returning from Settings appends `?readerHandlerId=..&path=..`) ends with the encoded path,
/// whatever the scheme (`app://com.lab126.booklet.reader/...` or `file:///...`).
pub fn context_is_book(ctx: &str, enc: &str) -> bool {
    ctx.split('?').next().unwrap_or(ctx).ends_with(enc)
}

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

/// Read appmgrd (and, in the settle, volumd via the relaunch observation).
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
            (phase == Phase::Settle).then(|| relaunch::observe(ops, log) == relaunch::Obs::Back);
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
    let mut phase = Phase::Prestart;
    let mut since = now_ms();
    let mut reissued = false;
    let mut prev = Obs::Unknown;
    let uri = reader_uri(enc);
    log(&format!(
        "book-wait: waiting up to {PRESTART_MS} ms for Home to settle, then starting {uri}"
    ));
    loop {
        let obs = observe(ops, enc, phase, log);
        let next = decide(phase, obs, prev, now_ms().saturating_sub(since), reissued);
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
                phase = Phase::Opening;
                since = now_ms();
            }
            Next::Exit => {
                log(&format!(
                    "book-wait: {phase:?} ended by {obs:?}; not relaunching"
                ));
                return false;
            }
            Next::Launch => {
                log(&format!(
                    "book-wait: back to {obs:?} (settled), storage live; relaunching"
                ));
                return true;
            }
            Next::Reissue => {
                reissued = true;
                match ops.lipc_set(APPMGRD, "start", &uri) {
                    Ok(()) => log(&format!("book-wait: re-issued start {uri}")),
                    Err(e) => log(&format!("book-wait: re-issue start FAILED: {e}")),
                }
            }
            Next::Poll(p, changed) => {
                if changed {
                    log(&format!("book-wait: {phase:?} -> {p:?}"));
                    phase = p;
                    since = now_ms();
                }
            }
        }
        sleep(POLL);
    }
}

pub fn run(enc: &str) -> i32 {
    if relaunch::other_waiter_alive(PIDFILE, "book-wait") {
        book_log("book-wait: another waiter is live; exiting");
        return 0;
    }
    if let Err(e) = std::fs::write(PIDFILE, format!("{}\n", std::process::id())) {
        book_log(&format!("book-wait: pidfile: {e}"));
    }
    let t0 = std::time::Instant::now();
    let go = wait(
        &mut crate::sysops::RealOps,
        enc,
        &mut || t0.elapsed().as_millis() as u64,
        &mut std::thread::sleep,
        &book_log,
    );
    let _ = std::fs::remove_file(PIDFILE);
    if !go {
        return 0;
    }
    relaunch::exec_launcher(&book_log)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02X}")).collect()
    }

    fn row(path: &str, title: &str, credits: &str, last: &str, pct: &str, mime: &str) -> String {
        format!(
            "{}|{}|{}|{last}|{pct}|{mime}\n",
            hex(path),
            hex(title),
            hex(credits)
        )
    }

    const CRED: &str = r#"[{"name":{"display":"Seneca","collation":"Seneca"},"kind":"Author"}]"#;

    #[test]
    fn parses_rows_and_survives_pipes_newlines_and_bad_credits() {
        let out = [
            row(
                "/mnt/us/documents/Letters.kfx",
                "Letters | from a\nStoic",
                CRED,
                "1794940535",
                "42.6",
                "application/x-kfx-ebook",
            ),
            row(
                "/mnt/us/documents/a.mobi",
                "No author",
                "",
                "17",
                "",
                "application/x-mobipocket-ebook",
            ),
            row(
                "/mnt/us/documents/b.azw3",
                "Bad",
                "[{\"name\":",
                "",
                "",
                "application/x-mobi8-ebook",
            ),
            row(
                "/mnt/us/documents/datapad.sh",
                "datapad.sh",
                CRED,
                "1",
                "",
                "text/x-shellscript",
            ),
            row(
                "/mnt/us/elsewhere/c.pdf",
                "Out",
                "",
                "1",
                "",
                "application/pdf",
            ),
            row(
                "/mnt/us/documents/d.pdf",
                "",
                "[]",
                "1",
                "",
                "application/pdf",
            ),
            "garbage|line\n".into(),
        ]
        .concat();
        let b = parse(&out);
        assert_eq!(b.len(), 4, "{b:?}");
        assert_eq!(b[0].title, "Letters | from a Stoic");
        assert_eq!(b[0].author.as_deref(), Some("Seneca"));
        assert_eq!(b[0].last_access, Some(1_794_940_535));
        assert_eq!(b[0].percent, Some(43));
        assert_eq!((b[1].author.as_deref(), b[1].percent), (None, None));
        assert_eq!(b[2].author, None, "malformed j_credits");
        assert_eq!(b[2].last_access, None);
        assert_eq!(
            b[3].title, "d.pdf",
            "empty title falls back to the file name"
        );
    }

    #[test]
    fn query_filters_and_orders() {
        for m in MIMES {
            assert!(QUERY.contains(m));
        }
        assert!(QUERY.contains("LIKE '/mnt/us/documents/%'"));
        assert!(QUERY.contains("ORDER BY p_lastAccess DESC"));
        assert!(
            !QUERY.contains('"'),
            "the query is one shell-free argv element"
        );
    }

    #[test]
    fn readonly_fallback_choice() {
        assert!(readonly_rejected(
            false,
            "sqlite3: Error: unknown option: readonly\n"
        ));
        assert!(readonly_rejected(false, "Error: unknown option: -readonly"));
        assert!(!readonly_rejected(true, "unknown option"));
        assert!(!readonly_rejected(false, "Error: unable to open database"));
        assert_eq!(
            sqlite_args(false)[..2],
            ["-readonly".to_string(), DB.to_string()]
        );
        let f = sqlite_args(true);
        assert_eq!(f[0], "file:/var/local/cc.db?mode=ro");
        assert!(f.iter().all(|a| a != "-json"));
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(
            encode_path("/mnt/us/documents/Gödel Escher/Bach #1?.kfx"),
            "/mnt/us/documents/G%C3%B6del%20Escher/Bach%20%231%3F.kfx"
        );
        assert_eq!(encode_path("/a/100%_x-y~z.mobi"), "/a/100%25_x-y~z.mobi");
        assert_eq!(
            encode_path("/mnt/us/documents/Hell Yeah or No_AMC.azw3"),
            "/mnt/us/documents/Hell%20Yeah%20or%20No_AMC.azw3"
        );
    }

    // ---- waiter ----

    const ENC: &str = "/mnt/us/documents/Politics_%20A.mobi";

    /// One scripted poll: (app, ctx, view); volumd answers from `storage`.
    #[derive(Default)]
    struct Mgr {
        polls: VecDeque<(&'static str, String, &'static str)>,
        cur: (&'static str, String, &'static str),
        storage_back: bool,
        sets: Vec<String>,
        gets: usize,
    }

    impl SystemOps for Mgr {
        fn lipc_set(&mut self, p: &str, k: &str, v: &str) -> Result<(), String> {
            self.sets.push(format!("{p} {k} {v}"));
            Ok(())
        }
        fn lipc_get(&mut self, p: &str, k: &str) -> Result<String, String> {
            if p == relaunch::VOLUMD {
                return Ok(match (k, self.storage_back) {
                    ("driveModeState", true) => "0",
                    ("driveModeState", false) => "1",
                    _ => "1",
                }
                .into());
            }
            if k == "activeApp" {
                self.gets += 1;
                if let Some(c) = self.polls.pop_front() {
                    self.cur = c;
                }
            }
            Ok(match k {
                "activeApp" => self.cur.0.to_string(),
                "activeContext" => self.cur.1.clone(),
                _ => self.cur.2.to_string(),
            })
        }
        fn killall(&mut self, _: &str, _: &str) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_save(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_restore(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fbink_full(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn grab(&mut self, _: bool) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_write(&mut self, _: u8) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_read(&mut self) -> Option<u8> {
            None
        }
        fn light_snapshot_remove(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn backlight_off(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn suspend(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn wifi_driver_loaded(&mut self) -> bool {
            true
        }
    }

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

    // ---- locked cc.db ----

    #[derive(Default)]
    struct Books(VecDeque<Result<String, String>>, usize);

    impl SystemOps for Books {
        fn books_query(&mut self) -> Result<String, String> {
            self.1 += 1;
            self.0.pop_front().unwrap_or_else(|| Err("empty".into()))
        }
        fn lipc_set(&mut self, _: &str, _: &str, _: &str) -> Result<(), String> {
            Err("no".into())
        }
        fn lipc_get(&mut self, _: &str, _: &str) -> Result<String, String> {
            Err("no".into())
        }
        fn killall(&mut self, _: &str, _: &str) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_save(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fb_restore(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn fbink_full(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn grab(&mut self, _: bool) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_write(&mut self, _: u8) -> Result<(), String> {
            Err("no".into())
        }
        fn light_snapshot_read(&mut self) -> Option<u8> {
            None
        }
        fn light_snapshot_remove(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn backlight_off(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn suspend(&mut self) -> Result<(), String> {
            Err("no".into())
        }
        fn wifi_driver_loaded(&mut self) -> bool {
            true
        }
    }

    const LOCKED: &str = "sqlite3 exited exit status: 5: Error: database is locked";

    #[test]
    fn locked_db_retry_succeeds() {
        let ok = format!(
            "1000\n{}",
            row(
                "/mnt/us/documents/a.mobi",
                "A",
                "",
                "1",
                "",
                "application/x-mobipocket-ebook"
            )
        );
        let mut b = Books(vec![Err(LOCKED.into()), Ok(ok)].into(), 0);
        let mut slept = 0;
        let r = load_with(&mut b, &mut |_| slept += 1).unwrap();
        assert_eq!(r.len(), 1, "the busy_timeout echo row is dropped");
        assert_eq!((b.1, slept), (2, 1));
    }

    #[test]
    fn locked_db_retry_exhausts_and_other_errors_are_final() {
        let mut b = Books(vec![Err(LOCKED.into()); 5].into(), 0);
        let mut slept = 0;
        assert_eq!(load_with(&mut b, &mut |_| slept += 1).unwrap_err(), LOCKED);
        assert_eq!((b.1, slept), (LOCK_ATTEMPTS, LOCK_ATTEMPTS - 1));
        let mut b = Books(vec![Err("unable to open database".into())].into(), 0);
        assert!(load_with(&mut b, &mut |_| panic!("no retry")).is_err());
        assert_eq!(b.1, 1);
        assert!(is_locked("Error: database is locked"));
        assert!(!is_locked("Error: no such table: Entries"));
        assert!(sql_arg().starts_with("PRAGMA busy_timeout=1000; SELECT"));
        assert!(sqlite_args(false).last().unwrap().contains("busy_timeout"));
        assert!(sqlite_args(true).last().unwrap().contains("busy_timeout"));
    }

    #[test]
    fn open_after_restore_spawns_and_starts_only_if_the_spawn_failed() {
        let mut m = Mgr::default();
        let order = RefCell::new(Vec::<String>::new());
        let mut spawn = |enc: &str| {
            order.borrow_mut().push(format!("spawn {enc}"));
            Ok(())
        };
        open_after_restore(&mut m, "/mnt/us/documents/A b.kfx", &mut spawn, &|_| {});
        assert!(m.sets.is_empty(), "the waiter issues the start");
        assert_eq!(*order.borrow(), ["spawn /mnt/us/documents/A%20b.kfx"]);
        let mut fail = |_: &str| Err("spawn failed".to_string());
        open_after_restore(&mut m, "/mnt/us/documents/A b.kfx", &mut fail, &|_| {});
        assert_eq!(
            m.sets,
            ["com.lab126.appmgrd start app://com.lab126.booklet.reader/mnt/us/documents/A%20b.kfx"]
        );
    }
}
