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

use std::time::Duration;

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

/// The `p_type` of a dictionary row (a device capture: 7 of 7 dictionaries, no other row).
#[cfg(test)]
pub const DICTIONARY_TYPE: &str = "Entry:Item:Dictionary";

/// The fixed list query: hex text fields (see the module doc), handled mimes under
/// `/mnt/us/documents/`, dictionaries (`p_type` [`DICTIONARY_TYPE`]) left out, most recently
/// opened first.
pub const QUERY: &str = "SELECT hex(p_location), hex(coalesce(p_titles_0_nominal,'')), \
hex(coalesce(j_credits,'')), coalesce(p_lastAccess,''), coalesce(p_percentFinished,''), p_mimeType \
FROM Entries WHERE p_mimeType IN ('application/x-kfx-ebook','application/x-mobipocket-ebook',\
'application/x-mobi8-ebook','application/pdf') AND p_location LIKE '/mnt/us/documents/%' \
AND coalesce(p_type,'') <> 'Entry:Item:Dictionary' ORDER BY p_lastAccess DESC;";

mod ccdb;
pub(crate) mod join;
mod open;
#[cfg(test)]
mod test_support;
mod wait;

pub use ccdb::{load, query_shelf, run_query, ShelfResult, ShelfStart};
pub use join::join;
pub use open::open_after_restore;
pub use wait::run;
