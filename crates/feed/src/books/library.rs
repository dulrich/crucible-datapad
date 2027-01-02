//! The library state: each scan of the books dir ([`super::scan`]) publishes an immutable
//! [`Catalog`]; requests read the published one and never wait for a scan.

use super::browse::Orders;
use super::scan::{scan, Entry, FailedFile, Known, Meta};
use super::{book_rev, parse_zip, zip, BOOKS_BYTES};
use crate::bundle::encode_pgm;
use crate::util::{stamp, ByteLru, Weigh};
use feeds::models::{Collection, COLLECTIONS};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often the books dir is rescanned without a wake (one listing of the full library alone
/// costs seconds).
pub const BOOKS_POLL: Duration = Duration::from_secs(300);

/// A parsed book as served: pre-serialized manifest and sections.
#[derive(Debug)]
pub struct Served {
    pub book_json: String,
    pub sections: Vec<String>,
    pub images: Vec<String>,
    pub bytes: usize,
}

impl Weigh for Arc<Served> {
    fn weight(&self) -> usize {
        self.bytes
    }
}

/// Files of one collection; `files` = `served` + `duplicates` + `failures`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub files: usize,
    pub served: usize,
    pub duplicates: usize,
    pub failures: usize,
}

/// The result of one completed scan. Every list is in path order.
#[derive(Debug, Default)]
pub struct Catalog {
    books: Vec<Arc<Entry>>,
    by_id: HashMap<String, usize>,
    pub(super) orders: Orders,
    duplicates: Vec<(Arc<Entry>, Arc<Entry>)>,
    failures: Vec<Arc<FailedFile>>,
}

impl Catalog {
    /// `known` in path order: the first readable file of an id is served.
    fn build(known: &[Known]) -> Catalog {
        let mut c = Catalog::default();
        for k in known {
            match k {
                Known::Failed(f) => c.failures.push(f.clone()),
                Known::Book(e) => match c.by_id.get(&e.meta.id) {
                    Some(&first) => c.duplicates.push((e.clone(), c.books[first].clone())),
                    None => {
                        c.by_id.insert(e.meta.id.clone(), c.books.len());
                        c.books.push(e.clone());
                    }
                },
            }
        }
        c.orders = Orders::of(&c.books);
        c
    }

    /// The served books.
    pub fn books(&self) -> &[Arc<Entry>] {
        &self.books
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Entry>> {
        self.by_id.get(id).map(|&i| &self.books[i])
    }

    /// `(left out, served in its place)`: files that share an id.
    pub fn duplicates(&self) -> &[(Arc<Entry>, Arc<Entry>)] {
        &self.duplicates
    }

    pub fn failures(&self) -> &[Arc<FailedFile>] {
        &self.failures
    }

    /// Per collection: every one of [`COLLECTIONS`] in that order, then any other that has files.
    pub fn counts(&self) -> Vec<(Collection, Counts)> {
        let mut out = COLLECTIONS.map(|c| (c, Counts::default())).to_vec();
        let mut add = |name: &Collection, field: fn(&mut Counts) -> &mut usize| {
            let at = out.iter().position(|(n, _)| n == name);
            let at = at.unwrap_or_else(|| {
                out.push((name.clone(), Counts::default()));
                out.len() - 1
            });
            let c = &mut out[at].1;
            c.files += 1;
            *field(c) += 1;
        };
        for e in &self.books {
            add(&e.meta.collection, |c| &mut c.served);
        }
        for (e, _) in &self.duplicates {
            add(&e.meta.collection, |c| &mut c.duplicates);
        }
        for f in &self.failures {
            add(&f.collection, |c| &mut c.failures);
        }
        out
    }

    /// The scan log line, without its prefix.
    fn summary(&self, took: Duration) -> String {
        let mut s = format!("books scan took {:.1} s", took.as_secs_f64());
        for (name, c) in self.counts() {
            let _ = write!(
                s,
                "; {name}: files {}, served {}, duplicates {}, failures {}",
                c.files, c.served, c.duplicates, c.failures
            );
        }
        s
    }
}

/// What the library can answer from.
#[derive(Debug, Clone)]
pub enum Books {
    /// The first scan has not finished.
    NotScanned,
    /// The books dir is missing or unreadable.
    Unavailable,
    /// The last completed scan.
    Ready(Arc<Catalog>),
}

/// The scan's own memory; no request touches it.
#[derive(Default)]
struct Scanner {
    /// Every file of the last listing in path order; kept while the dir is unavailable.
    known: Vec<Known>,
    /// Logged already: paths that could not be listed, and duplicates.
    unlisted: HashSet<PathBuf>,
    duplicates: HashSet<PathBuf>,
}

/// The locks guard plain data that is only ever replaced whole: a poisoned one is still valid.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The books dir and its published state. One thread scans ([`Library::run`]); requests hold a
/// lock only to clone an `Arc` or to touch the parsed-book LRU.
pub struct Library {
    dir: PathBuf,
    published: Mutex<Books>,
    /// Parsed books by `(id, rev)`.
    lru: Mutex<ByteLru<(String, String), Arc<Served>>>,
    /// Serialises scans; held for a whole scan, never taken by a request.
    scanner: Mutex<Scanner>,
    wake: Mutex<bool>,
    woken: Condvar,
}

impl Library {
    /// A library over `dir`, [`Books::NotScanned`] until the first [`Library::refresh`].
    pub fn new(dir: PathBuf) -> Library {
        Library {
            dir,
            published: Mutex::new(Books::NotScanned),
            lru: Mutex::new(ByteLru::new(BOOKS_BYTES)),
            scanner: Mutex::default(),
            wake: Mutex::new(false),
            woken: Condvar::new(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The published state.
    pub fn books(&self) -> Books {
        lock(&self.published).clone()
    }

    /// Scans the dir and publishes the result if anything changed; returns whether it did.
    /// Files whose `(len, mtime)` did not change are not opened.
    pub fn refresh(&self) -> bool {
        self.refresh_with(&Meta::read)
    }

    pub(super) fn refresh_with(&self, read: &dyn Fn(&Path) -> Result<Meta, String>) -> bool {
        let started = Instant::now();
        let mut sc = lock(&self.scanner);
        let ready = matches!(self.books(), Books::Ready(_));

        let found = match scan(&self.dir, &sc.known, ready, read) {
            Ok(found) => found,
            Err(e) => return self.unavailable(&e),
        };
        for (path, e) in &found.unlisted {
            if !sc.unlisted.contains(path) {
                eprintln!(
                    "datapad-feed: books: {}: {e} (its known books are kept)",
                    path.display()
                );
            }
        }
        for f in &found.unreadable {
            eprintln!("datapad-feed: books: {}: {}", f.path.display(), f.error);
        }
        sc.unlisted = found.unlisted.into_iter().map(|(path, _)| path).collect();
        if !found.changed {
            return false;
        }

        let catalog = Arc::new(Catalog::build(&found.known));
        for (dup, first) in catalog.duplicates() {
            if !sc.duplicates.contains(&dup.path) {
                eprintln!(
                    "datapad-feed: books: {}: same id as {}, not served",
                    dup.path.display(),
                    first.path.display()
                );
            }
        }
        sc.duplicates = catalog
            .duplicates()
            .iter()
            .map(|(dup, _)| dup.path.clone())
            .collect();
        sc.known = found.known;
        self.publish(Books::Ready(catalog.clone()));
        lock(&self.lru).retain(|(id, rev)| catalog.get(id).is_some_and(|e| e.meta.rev == *rev));
        eprintln!("datapad-feed: {}", catalog.summary(started.elapsed()));
        true
    }

    /// Publishes [`Books::Unavailable`], logged on the transition; returns whether it is one.
    fn unavailable(&self, e: &io::Error) -> bool {
        if matches!(self.books(), Books::Unavailable) {
            return false;
        }
        eprintln!(
            "datapad-feed: books dir {}: {e} (books unavailable)",
            self.dir.display()
        );
        self.publish(Books::Unavailable);
        lock(&self.lru).retain(|_| false);
        true
    }

    fn publish(&self, books: Books) {
        // the previous state is dropped after the lock is released
        let _previous = std::mem::replace(&mut *lock(&self.published), books);
    }

    /// Book `id` at `rev`, if its file is still the one that was scanned. A published book whose
    /// file changed or is gone wakes the scan; an unknown id or rev does not.
    pub fn fresh(&self, id: &str, rev: &str) -> Option<Arc<Entry>> {
        let Books::Ready(c) = self.books() else {
            return None;
        };
        let e = c.get(id).filter(|e| e.meta.rev == rev)?;
        self.unchanged(e).then(|| e.clone())
    }

    fn unchanged(&self, e: &Entry) -> bool {
        let same = stamp(&e.path) == Some(e.stamp);
        if !same {
            *lock(&self.wake) = true;
            self.woken.notify_all();
        }
        same
    }

    /// Runs `f` on the archive of `e`; `None` if it is not, or did not stay, at the entry's rev.
    fn with_zip<T>(&self, e: &Entry, f: impl FnOnce(&zip::Zip) -> Result<T, String>) -> Option<T> {
        let r = zip::Zip::open(&e.path).and_then(|z| {
            if book_rev(z.digest()) != e.meta.rev {
                return Err("content changed since the scan".into());
            }
            f(&z)
        });
        let same = self.unchanged(e);
        r.map_err(|err| eprintln!("datapad-feed: books: {}: {err}", e.path.display()))
            .ok()
            .filter(|_| same)
    }

    /// The parsed book of `e` (from [`Library::fresh`]), parsed on first use and kept in the LRU.
    pub fn parsed(&self, e: &Entry) -> Option<Arc<Served>> {
        let key = (e.meta.id.clone(), e.meta.rev.clone());
        if let Some(s) = lock(&self.lru).get(&key) {
            return Some(s);
        }
        let p = self.with_zip(e, |z| parse_zip(z, &e.meta.stem, &key.0, &key.1))?;
        let sections: Vec<String> = p
            .sections
            .iter()
            .filter_map(|s| serde_json::to_string(s).ok())
            .collect();
        let book_json = serde_json::to_string(&p.book).ok()?;
        let bytes = book_json.len() + sections.iter().map(String::len).sum::<usize>();
        let s = Arc::new(Served {
            book_json,
            sections,
            images: p.images,
            bytes,
        });
        lock(&self.lru).insert(key, s.clone());
        Some(s)
    }

    /// [`Library::fresh`], then [`Library::parsed`].
    pub fn served(&self, id: &str, rev: &str) -> Option<Arc<Served>> {
        self.parsed(&*self.fresh(id, rev)?)
    }

    /// Retained parsed bytes (tests, logs).
    pub fn retained(&self) -> usize {
        lock(&self.lru).bytes()
    }

    /// Encodes archive member `member` of `e` (the PGM the manifest dims advertise).
    pub fn encode_image(&self, e: &Entry, member: &str) -> Option<Vec<u8>> {
        let bytes = self.with_zip(e, |z| z.read(member))?;
        encode_pgm(&bytes).map(|(_, _, pgm)| pgm)
    }

    /// Waits up to `every` for a wake and takes it; returns whether there was one. Wakes that
    /// arrive before the wait (during a scan) count as one.
    pub fn wait_wake(&self, every: Duration) -> bool {
        let (mut wake, _) = self
            .woken
            .wait_timeout_while(lock(&self.wake), every, |w| !*w)
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *wake)
    }

    /// Scans now, then every `every` and on each wake, forever.
    pub fn run(self: Arc<Self>, every: Duration) {
        loop {
            self.refresh();
            self.wait_wake(every);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::books::stem_of;
    use crate::http::Server;
    use std::cell::RefCell;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dpfeed-library-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    /// Stands in for [`Meta::read`]: the file's text is its rev, `bad…` fails.
    fn fake(path: &Path) -> Result<Meta, String> {
        let rev = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        if rev.starts_with("bad") {
            return Err("broken".into());
        }
        Ok(Meta {
            rev,
            ..Meta::default()
        })
    }

    fn ready(lib: &Library) -> Arc<Catalog> {
        match lib.books() {
            Books::Ready(c) => c,
            other => panic!("{other:?}"),
        }
    }

    fn stems(c: &Catalog) -> Vec<&str> {
        c.books().iter().map(|e| e.meta.stem.as_str()).collect()
    }

    #[test]
    fn a_mixed_layout_is_counted_per_collection_with_duplicates_and_failures() {
        let d = tmpdir("mixed");
        for (rel, body) in [
            ("Ana/Uno (1)/uno.epub", "a"),
            ("biblioteca/Ana/Uno (1)/uno.epub", "a"),
            ("biblioteca/Ana/Dos (2)/uno.epub", "b"),
            ("Saga/s1.epub", "c"),
            ("kindle/k_B0.epub", "d"),
            ("loose.EPUB", "e"),
            ("loose-bad.epub", "bad"),
            ("notes.txt", "x"),
            ("originals/k_B0.epub", "f"),
            ("series/originals/o.epub", "g"),
        ] {
            put(&d, rel, body);
        }
        std::os::unix::fs::symlink(d.join("kindle"), d.join("linked")).unwrap();
        let lib = Library::new(d.clone());
        assert!(matches!(lib.books(), Books::NotScanned));
        assert!(lib.refresh_with(&fake));
        assert!(!lib.refresh_with(&fake), "nothing changed");
        let c = ready(&lib);
        assert_eq!(
            stems(&c),
            vec!["uno", "s1", "uno", "k_B0", "loose", "o"],
            "path order"
        );
        let [(dup, first)] = c.duplicates() else {
            panic!("{:?}", c.duplicates());
        };
        assert_eq!(dup.path, d.join("biblioteca/Ana/Uno (1)/uno.epub"));
        assert_eq!(first.path, d.join("Ana/Uno (1)/uno.epub"));
        assert_eq!(c.failures().len(), 1);
        assert_eq!(c.failures()[0].path, d.join("loose-bad.epub"));
        let line = c.summary(Duration::from_millis(1500));
        assert_eq!(
            line,
            "books scan took 1.5 s\
             ; standard-ebooks: files 0, served 0, duplicates 0, failures 0\
             ; kindle: files 1, served 1, duplicates 0, failures 0\
             ; classics: files 0, served 0, duplicates 0, failures 0\
             ; series: files 2, served 2, duplicates 0, failures 0\
             ; biblioteca: files 3, served 2, duplicates 1, failures 0\
             ; unsorted: files 2, served 1, duplicates 0, failures 1"
        );
        // the served copy goes: the duplicate takes over the id
        std::fs::remove_dir_all(d.join("Ana")).unwrap();
        assert!(lib.refresh_with(&fake));
        let c = ready(&lib);
        assert!(c.duplicates().is_empty());
        assert_eq!(c.get(&first.meta.id).unwrap().path, dup.path);
    }

    #[test]
    fn a_file_is_read_once_per_state_whether_it_parses_or_not() {
        let d = tmpdir("once");
        put(&d, "good.epub", "a");
        put(&d, "poor.epub", "bad");
        let lib = Library::new(d.clone());
        let read = RefCell::new(Vec::new());
        let count = |p: &Path| {
            read.borrow_mut().push(stem_of(p));
            fake(p)
        };
        lib.refresh_with(&count);
        lib.refresh_with(&count);
        assert_eq!(read.take(), vec!["good", "poor"]);
        // an outage does not forget them either
        let away = d.with_extension("away");
        let _ = std::fs::remove_dir_all(&away);
        std::fs::rename(&d, &away).unwrap();
        assert!(lib.refresh_with(&count));
        assert!(matches!(lib.books(), Books::Unavailable));
        std::fs::rename(&away, &d).unwrap();
        assert!(lib.refresh_with(&count));
        assert_eq!(ready(&lib).failures()[0].error, "broken");
        assert!(read.take().is_empty());
        put(&d, "poor.epub", "fixed");
        assert!(lib.refresh_with(&count));
        assert_eq!(read.take(), vec!["poor"]);
        assert_eq!(stems(&ready(&lib)), vec!["good", "poor"]);
    }

    #[test]
    fn requests_are_answered_while_a_scan_reads_files() {
        let d = tmpdir("busy");
        put(&d, "one.epub", "a");
        let lib = Arc::new(Library::new(d.clone()));
        lib.refresh_with(&fake);
        put(&d, "two.epub", "b");
        let answered = RefCell::new(None);
        lib.refresh_with(&|p| {
            // the scan is parked here until the request below has its answer
            let (tx, rx) = std::sync::mpsc::channel();
            let lib = lib.clone();
            std::thread::spawn(move || {
                let mut s = Server::new("t".into(), Arc::default()).with_books(lib);
                let r = s.handle("GET", "/books/list.json", Some("Bearer t"));
                let _ = tx.send((r.status, r.text()));
            });
            answered.replace(rx.recv_timeout(Duration::from_secs(20)).ok());
            fake(p)
        });
        let (status, body) = answered.take().expect("the request waited for the scan");
        assert_eq!(status, 200);
        assert!(body.contains("\"one\"") && !body.contains("\"two\""));
        assert_eq!(stems(&ready(&lib)), vec!["one", "two"]);
    }

    #[test]
    fn an_unreadable_subdirectory_keeps_its_books_and_the_rest_moves_on() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmpdir("subdir");
        put(&d, "Saga/s1.epub", "a");
        put(&d, "Saga/deep/s2.epub", "b");
        put(&d, "Saga 2/t1.epub", "c");
        let lib = Library::new(d.clone());
        lib.refresh_with(&fake);
        let mode = |m| {
            std::fs::set_permissions(d.join("Saga"), std::fs::Permissions::from_mode(m)).unwrap();
        };
        mode(0o000);
        if std::fs::read_dir(d.join("Saga")).is_ok() {
            eprintln!("running as root: mode-000 case skipped");
            mode(0o755);
            return;
        }
        std::fs::remove_file(d.join("Saga 2/t1.epub")).unwrap();
        put(&d, "new.epub", "d");
        let changed = lib.refresh_with(&fake);
        let again = lib.refresh_with(&fake);
        mode(0o755);
        assert!(changed && !again);
        assert_eq!(stems(&ready(&lib)), vec!["s2", "s1", "new"]);
        // a subdirectory that is gone takes its books along
        std::fs::remove_dir_all(d.join("Saga")).unwrap();
        assert!(lib.refresh_with(&fake));
        assert_eq!(stems(&ready(&lib)), vec!["new"]);
    }
}
