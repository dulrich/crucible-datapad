//! The hand-off of one book to the stock reader.

use crate::bookshelf::READER_URI;
use crate::sysops::{SystemOps, APPMGRD};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bookshelf::test_support::Mgr;
    use std::cell::RefCell;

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
