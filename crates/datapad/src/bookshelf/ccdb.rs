//! The `cc.db` book list: the read-only `sqlite3` query, its hex-encoded rows, and the join to the exporter index.

use std::time::Duration;

use ui::BookEntry;

use crate::bookshelf::{BUSY_TIMEOUT_MS, DB, LOCK_ATTEMPTS, LOCK_RETRY_GAP, MIMES, QUERY, SQLITE};
use crate::sysops::SystemOps;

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
    let mut diag = Vec::new();
    let r = run_query_diag(&mut diag);
    for d in diag {
        crate::logf!("{d}");
    }
    r
}

/// [`run_query`] without logging: the fallback note is pushed to `diag` for the caller to log.
pub fn run_query_diag(diag: &mut Vec<String>) -> Result<String, String> {
    let once = |fallback: bool| {
        std::process::Command::new(SQLITE)
            .args(sqlite_args(fallback))
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("{SQLITE}: {e}"))
    };
    let mut o = once(false)?;
    if readonly_rejected(o.status.success(), &String::from_utf8_lossy(&o.stderr)) {
        diag.push("bookshelf: sqlite3 -readonly unsupported; retrying with mode=ro".into());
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
    let mut diag = Vec::new();
    let r = load_diag(&mut |_| ops.books_query(), sleep, &mut diag);
    for d in diag {
        crate::logf!("{d}");
    }
    r
}

/// The retry loop without logging: `query` may push its own notes to the `diag` it is given, and
/// each locked attempt adds one line.
pub fn load_diag(
    query: &mut dyn FnMut(&mut Vec<String>) -> Result<String, String>,
    sleep: &mut dyn FnMut(Duration),
    diag: &mut Vec<String>,
) -> Result<Vec<BookEntry>, String> {
    let mut attempt = 1;
    loop {
        match query(diag) {
            Ok(o) => return Ok(parse(&o)),
            Err(e) if is_locked(&e) && attempt < LOCK_ATTEMPTS => {
                diag.push(format!(
                    "bookshelf: cc.db locked (attempt {attempt}/{LOCK_ATTEMPTS}): {e}; retrying"
                ));
                attempt += 1;
                sleep(LOCK_RETRY_GAP);
            }
            Err(e) => return Err(e),
        }
    }
}

/// One finished off-loop `cc.db` read: the rows (or the error) and the notes the thread kept for
/// the main loop to log (the thread itself never logs or writes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfResult {
    pub rows: Result<Vec<BookEntry>, String>,
    pub diag: Vec<String>,
}

/// The real read, run on the query thread: `sqlite3` with the lock retries.
pub fn query_shelf() -> ShelfResult {
    let mut diag = Vec::new();
    let rows = load_diag(
        &mut |d| run_query_diag(d),
        &mut std::thread::sleep,
        &mut diag,
    );
    ShelfResult { rows, diag }
}

/// Starts the off-loop read. The real starter spawns a short-lived named thread that sends its
/// [`ShelfResult`] to the main loop; tests record the start instead.
pub trait ShelfStart {
    /// Start one read; `false` when it could not start (nothing will arrive).
    fn start(&mut self) -> bool;
}

/// Starts nothing (a session before the event loop installs its starter).
#[derive(Debug, Default)]
pub struct NoShelf;

impl ShelfStart for NoShelf {
    fn start(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn dictionaries_are_filtered_by_their_type_not_their_file_name() {
        // The query leaves out the dictionary `p_type`; `parse` never looks at a file name, so a
        // book with "dictionary" in its name (a different type) is listed.
        assert!(QUERY.contains(&format!("<> '{}'", crate::bookshelf::DICTIONARY_TYPE)));
        let k = "application/x-mobipocket-ebook";
        let paths = [
            "/mnt/us/documents/dictionaries/Oxford_Dictionary_of_English.azw",
            "/mnt/us/documents/Oxford English - Spanish Dictionary_B00NM4BJ92.azw",
            "/mnt/us/documents/Dicionário Priberam da Língua Portuguesa_B0050BXW8Q.azw",
            "/mnt/us/documents/Dictionary Of Things/Plain Novel.azw",
        ];
        let out: String = paths.iter().map(|p| row(p, "T", "", "1", "", k)).collect();
        let got: Vec<_> = parse(&out).into_iter().map(|b| b.path).collect();
        assert_eq!(got, paths);
    }

    #[test]
    fn query_filters_and_orders() {
        for m in MIMES {
            assert!(QUERY.contains(m));
        }
        assert!(QUERY.contains("LIKE '/mnt/us/documents/%'"));
        assert!(QUERY.contains("ORDER BY p_lastAccess DESC"));
        assert!(QUERY.contains("coalesce(p_type,'') <> 'Entry:Item:Dictionary'"));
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
    fn load_diag_keeps_its_notes_as_data() {
        let mut n = 0;
        let mut sleeps = 0;
        let mut diag = Vec::new();
        let r = load_diag(
            &mut |d| {
                n += 1;
                d.push(format!("query {n}"));
                if n == 1 {
                    Err(LOCKED.into())
                } else {
                    Ok("1000\n".into())
                }
            },
            &mut |_| sleeps += 1,
            &mut diag,
        );
        assert_eq!(r.unwrap().len(), 0);
        assert_eq!(sleeps, 1);
        assert_eq!(diag.len(), 3, "{diag:?}");
        assert_eq!(diag[0], "query 1");
        assert!(diag[1].contains("locked (attempt 1/3)"));
        assert_eq!(diag[2], "query 2");
    }
}
