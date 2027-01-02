//! The scanner: walks the books dir and compares what is there with what is known. It reads new
//! and changed files; publishing, logging and the caches are [`super::Library`]'s.

use super::browse::{clean, SortText, AUTHOR_CHARS, TITLE_CHARS};
use super::{book_rev, opf, stem_of, zip};
use crate::util::Stamp;
use feeds::models::{library_book_id, library_collection, BookIndexEntry, Collection};
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Top-level folder left out of the library (the files books were converted from).
const ORIGINALS: &str = "originals";

/// What the scan reads from one EPUB.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub title: Option<String>,
    pub author: Option<String>,
    /// [`opf::Opf::author_file_as`].
    pub author_file_as: Option<String>,
    pub rev: String,
}

impl Meta {
    pub(super) fn read(path: &Path) -> Result<Meta, String> {
        let zip = zip::Zip::open(path)?;
        let (_, o) = opf::Opf::read(&zip)?;
        Ok(Meta {
            title: o.title,
            author: o.author,
            author_file_as: o.author_file_as,
            rev: book_rev(zip.digest()),
        })
    }
}

/// A readable book file.
#[derive(Debug)]
pub struct Entry {
    pub meta: BookIndexEntry,
    /// `meta`'s title and author as they are sorted and matched.
    pub(super) sort: SortText,
    pub path: PathBuf,
    /// The file state the entry was read from: the freshness check, not part of the rev.
    pub(super) stamp: Stamp,
}

/// A file whose archive or OPF could not be read; not tried again until its stamp changes.
#[derive(Debug)]
pub struct FailedFile {
    pub path: PathBuf,
    pub collection: Collection,
    pub error: String,
    stamp: Stamp,
}

/// One scanned file, shared between successive scans.
#[derive(Debug, Clone)]
pub(super) enum Known {
    Book(Arc<Entry>),
    Failed(Arc<FailedFile>),
}

impl Known {
    pub(super) fn path(&self) -> &Path {
        match self {
            Known::Book(e) => &e.path,
            Known::Failed(f) => &f.path,
        }
    }

    fn stamp(&self) -> Stamp {
        match self {
            Known::Book(e) => e.stamp,
            Known::Failed(f) => f.stamp,
        }
    }
}

/// A directory listing. `failed` are paths that exist but could not be read.
#[derive(Default)]
struct Listing {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, Stamp)>,
    failed: Vec<(PathBuf, io::Error)>,
}

/// Lists one directory, all or nothing. Vanished entries, symlinked directories and special
/// files are left out.
fn list_dir(rd: std::fs::ReadDir) -> io::Result<Listing> {
    let mut l = Listing::default();
    for e in rd {
        let e = e?;
        let path = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => {
                l.dirs.push(path);
                continue;
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        if !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("epub"))
        {
            continue;
        }
        match std::fs::metadata(&path).and_then(|m| Ok((m.is_file(), m.len(), m.modified()?))) {
            Ok((true, len, mtime)) => l.files.push((path, (len, mtime))),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => l.failed.push((path, e)),
        }
    }
    Ok(l)
}

/// What one scan found, against what was known.
pub(super) struct Scan {
    /// The next state in path order: every listed file that is still there, and what was known
    /// under a path that could not be listed.
    pub(super) known: Vec<Known>,
    /// A file is new, changed or gone, or nothing is published yet.
    pub(super) changed: bool,
    /// Paths that exist but could not be listed, in walk order.
    pub(super) unlisted: Vec<(PathBuf, io::Error)>,
    /// Files read by this scan that failed, in path order.
    pub(super) unreadable: Vec<Arc<FailedFile>>,
}

/// Scans `dir` against `before` (in path order); `ready` says a library is published. An error
/// means the dir itself is unavailable. Files whose stamp did not change are not opened.
pub(super) fn scan(
    dir: &Path,
    before: &[Known],
    ready: bool,
    read: &dyn Fn(&Path) -> Result<Meta, String>,
) -> io::Result<Scan> {
    let root = std::fs::read_dir(dir)?;
    scan_from(dir, list_dir(root), before, ready, read)
}

/// [`scan`] from the root's listing.
fn scan_from(
    dir: &Path,
    root: io::Result<Listing>,
    before: &[Known],
    ready: bool,
    read: &dyn Fn(&Path) -> Result<Meta, String>,
) -> io::Result<Scan> {
    let mut all = match root {
        Ok(l) => l,
        // the root broke off partway: keep the previous library, if there is one
        Err(e) if !ready || e.kind() == ErrorKind::NotFound => return Err(e),
        Err(e) => Listing {
            failed: vec![(dir.to_path_buf(), e)],
            ..Listing::default()
        },
    };
    let originals = dir.join(ORIGINALS);
    all.dirs.retain(|d| *d != originals);
    while let Some(next) = all.dirs.pop() {
        match std::fs::read_dir(&next).and_then(list_dir) {
            Ok(l) => {
                all.dirs.extend(l.dirs);
                all.files.extend(l.files);
                all.failed.extend(l.failed);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => all.failed.push((next, e)),
        }
    }

    let mut known: Vec<Known> = Vec::with_capacity(all.files.len());
    for (path, _) in &all.failed {
        // path order is by component, so everything under `path` is one run
        let from = before.partition_point(|k| k.path() < path.as_path());
        let under = before[from..].iter();
        known.extend(under.take_while(|k| k.path().starts_with(path)).cloned());
    }

    all.files.sort_unstable();
    let by_path: HashMap<&Path, &Known> = before.iter().map(|k| (k.path(), k)).collect();
    let mut changed = !ready;
    let mut unreadable = Vec::new();
    for (path, stamp) in all.files {
        match by_path.get(path.as_path()) {
            Some(k) if k.stamp() == stamp => known.push((*k).clone()),
            _ => {
                if let Some(k) = read_file(dir, path, stamp, read) {
                    if let Known::Failed(f) = &k {
                        unreadable.push(f.clone());
                    }
                    known.push(k);
                    changed = true;
                }
            }
        }
    }
    // without a new file state `known` is a subset of what was known
    changed |= known.len() != before.len();
    known.sort_unstable_by(|a, b| a.path().cmp(b.path()));
    Ok(Scan {
        known,
        changed,
        unlisted: all.failed,
        unreadable,
    })
}

/// Reads a new file state; `None` if the file vanished since the listing.
fn read_file(
    dir: &Path,
    path: PathBuf,
    stamp: Stamp,
    read: &dyn Fn(&Path) -> Result<Meta, String>,
) -> Option<Known> {
    let rel = path.strip_prefix(dir).unwrap_or(&path);
    let rel = rel.to_string_lossy();
    let collection = library_collection(&rel);
    match read(&path) {
        Ok(m) => {
            let stem = stem_of(&path);
            let title = m.title.and_then(|t| clean(&t, TITLE_CHARS));
            let title = title.or_else(|| clean(&stem, TITLE_CHARS));
            let meta = BookIndexEntry {
                id: library_book_id(&rel),
                title: title.unwrap_or_default(),
                author: m.author.and_then(|a| clean(&a, AUTHOR_CHARS)),
                stem,
                rev: m.rev,
                collection,
            };
            let file_as = m.author_file_as.and_then(|a| clean(&a, AUTHOR_CHARS));
            Some(Known::Book(Arc::new(Entry {
                sort: SortText::new(&meta, file_as.as_deref()),
                meta,
                path,
                stamp,
            })))
        }
        Err(_) if matches!(path.try_exists(), Ok(false)) => None,
        Err(error) => Some(Known::Failed(Arc::new(FailedFile {
            path,
            collection,
            error,
            stamp,
        }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_listing_that_breaks_off_keeps_the_known_books_of_a_ready_library() {
        let d = std::env::temp_dir().join(format!("dpfeed-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Saga")).unwrap();
        std::fs::write(d.join("Saga/s1.epub"), "a").unwrap();
        std::fs::write(d.join("one.epub"), "b").unwrap();
        let read = |_: &Path| Ok(Meta::default());
        let first = scan(&d, &[], false, &read).unwrap();
        assert_eq!(first.known.len(), 2);

        let broken =
            |kind: ErrorKind, ready| scan_from(&d, Err(kind.into()), &first.known, ready, &read);
        let kept = broken(ErrorKind::Other, true).unwrap();
        let paths: Vec<&Path> = kept.known.iter().map(Known::path).collect();
        assert_eq!(paths, vec![d.join("Saga/s1.epub"), d.join("one.epub")]);
        assert!(!kept.changed && kept.unreadable.is_empty());
        assert_eq!(kept.unlisted.len(), 1);
        assert_eq!(kept.unlisted[0].0, d);
        assert!(broken(ErrorKind::NotFound, true).is_err());
        assert!(broken(ErrorKind::Other, false).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
