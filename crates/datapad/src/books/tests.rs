use super::test_support::idx;
use super::*;
use std::cell::RefCell;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datapad-books-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PGM: &[u8] = b"P5\n2 1\n255\n\x11\x22";

/// A fake exporter: path -> body, with a request log.
struct Fake {
    files: HashMap<String, Vec<u8>>,
    log: RefCell<Vec<String>>,
    /// Answer `Other` for this path.
    fail: Option<String>,
    /// What the lookup knows (`None` = books are not served: 404).
    listed: Option<BookIndex>,
}

impl Fake {
    fn new() -> Fake {
        Fake {
            files: HashMap::new(),
            log: RefCell::new(Vec::new()),
            fail: None,
            listed: None,
        }
    }

    fn book(&mut self, id: &str, rev: &str, sections: &[&[u32]]) {
        let infos: Vec<_> = sections
            .iter()
            .map(|s| serde_json::json!({"chars": 1, "images": s.len()}))
            .collect();
        let m = serde_json::json!({"id": id, "rev": rev, "title": "T", "sections": infos});
        self.put(&format!("books/{id}/{rev}/book.json"), m.to_string());
        for (n, imgs) in sections.iter().enumerate() {
            let blocks: Vec<_> = imgs
                .iter()
                .map(|k| {
                    serde_json::json!({"kind":"image","level":null,
                            "src": format!("{id}/{rev}/img/{k}.pgm")})
                })
                .chain([serde_json::json!({"kind":"paragraph","text":"hi","level":null})])
                .collect();
            self.put(
                &format!("books/{id}/{rev}/{n}.json"),
                serde_json::json!({"index": n, "blocks": blocks}).to_string(),
            );
            for k in imgs.iter() {
                self.files
                    .insert(format!("books/{id}/{rev}/img/{k}.pgm"), PGM.to_vec());
            }
        }
    }

    fn put(&mut self, p: &str, body: String) {
        self.files.insert(p.to_string(), body.into_bytes());
    }

    fn index(&mut self, v: &[(&str, &str, &str, &str)]) {
        self.listed = Some(idx(v));
    }

    fn get(&self, p: &str) -> Result<Vec<u8>, GetErr> {
        self.log.borrow_mut().push(p.to_string());
        if self.fail.as_deref() == Some(p) {
            return Err(GetErr::Other("boom".into()));
        }
        if let Some(ids) = p.strip_prefix("books/lookup.json?ids=") {
            let all = self.listed.as_ref().ok_or(GetErr::NotFound)?;
            let books = ids
                .split(',')
                .filter_map(|id| all.books.iter().find(|b| b.id == id).cloned())
                .collect();
            return Ok(serde_json::to_vec(&BookIndex { books }).unwrap());
        }
        self.files.get(p).cloned().ok_or(GetErr::NotFound)
    }
}

/// A refresh with every listed book as a `cc.db` row.
fn refresh(s: &BookStore, f: &Fake) -> bool {
    let rows: Vec<String> = f
        .listed
        .iter()
        .flat_map(|i| i.books.iter().map(|b| b.id.clone()))
        .collect();
    s.refresh_index(Some(&rows), &mut |p| f.get(p), &AtomicBool::new(false))
}

fn setup(tag: &str, f: &Fake) -> (BookStore, PathBuf) {
    let d = tmp(tag);
    let s = BookStore::new(&d);
    assert!(refresh(&s, f));
    (s, d)
}

fn open(s: &BookStore, f: &Fake, id: &str) -> bool {
    s.open(id, &mut |p| f.get(p), &AtomicBool::new(false))
}

#[test]
fn staging_swap_and_reads() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[0], &[]]);
    f.index(&[("b1", "T", "S_1", "r1")]);
    let (s, d) = setup("swap", &f);
    assert!(open(&s, &f, "b1"));
    let (book, rev) = s.load_book("b1").unwrap();
    assert_eq!((book.sections.len(), rev.as_str()), (2, "r1"));
    assert!(s.is_complete("b1", "r1") && !s.is_complete("b1", "r2"));
    assert_eq!(s.load_section("b1", "r1", 1).unwrap().index, 1);
    assert!(s.load_section("b1", "r1", 2).is_none());
    assert!(!d.join("b1/.staging-r1").exists());
    // Second open: already complete, no network.
    let n = f.log.borrow().len();
    assert!(open(&s, &f, "b1"));
    assert_eq!(f.log.borrow().len(), n);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn old_rev_readable_after_failed_refresh() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[], &[]]);
    f.index(&[("b1", "T", "S", "r1")]);
    let (s, d) = setup("failrefresh", &f);
    assert!(open(&s, &f, "b1"));
    f.book("b1", "r2", &[&[], &[], &[]]);
    f.index(&[("b1", "T", "S", "r2")]);
    assert!(refresh(&s, &f));
    f.fail = Some("books/b1/r2/1.json".into());
    assert!(open(&s, &f, "b1"), "the old rev is still readable");
    let (_, rev) = s.load_book("b1").unwrap();
    assert_eq!(rev, "r1", "current unchanged");
    assert!(s.load_section("b1", "r1", 0).is_some());
    assert!(!d.join("b1/.staging-r2").exists(), "staging removed");
    assert!(!d.join("b1/r2").exists());
    // Recovery: the next open swaps and drops the superseded rev.
    f.fail = None;
    assert!(open(&s, &f, "b1"));
    assert_eq!(s.load_book("b1").unwrap().1, "r2");
    assert!(!d.join("b1/r1").exists(), "superseded rev deleted");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn pinned_rev_survives_a_swap() {
    let mut f = Fake::new();
    f.book("pin", "r1", &[&[]]);
    f.index(&[("pin", "T", "S", "r1")]);
    let (s, d) = setup("pin", &f);
    assert!(open(&s, &f, "pin"));
    set_in_use(Some(("pin".into(), "r1".into())));
    f.book("pin", "r2", &[&[]]);
    f.index(&[("pin", "T", "S", "r2")]);
    refresh(&s, &f);
    assert!(open(&s, &f, "pin"));
    set_in_use(None);
    assert!(d.join("pin/r1").exists() && d.join("pin/r2").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn stale_rev_404_drops_staging_and_marks_index() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[], &[]]);
    f.index(&[("b1", "T", "S", "r1")]);
    let (s, d) = setup("stale", &f);
    // The exporter moved on: sections of r1 vanish after book.json.
    f.files.remove("books/b1/r1/1.json");
    // The lookup inside the open fails too (books not served): the mark stays.
    f.listed = None;
    assert!(!open(&s, &f, "b1"), "nothing readable");
    assert!(!d.join("b1/.staging-r1").exists());
    assert!(s.index_stale());
    // The lookup of this one book names the new rev; the retry inside open uses it.
    f.book("b1", "r2", &[&[]]);
    f.index(&[("b1", "T", "S", "r2")]);
    f.log.borrow_mut().clear();
    assert!(open(&s, &f, "b1"));
    assert_eq!(s.load_book("b1").unwrap().1, "r2");
    assert!(!s.index_stale());
    let lookups: Vec<String> = f
        .log
        .borrow()
        .iter()
        .filter(|p| p.contains("lookup"))
        .cloned()
        .collect();
    assert_eq!(lookups, ["books/lookup.json?ids=b1"], "one id");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn index_refresh_keeps_previous_on_error_and_allows_empty() {
    let mut f = Fake::new();
    f.index(&[("b1", "T", "S", "r1")]);
    let (s, d) = setup("idx", &f);
    let stop = AtomicBool::new(false);
    let rows = ["b1".to_string()];
    for bad in [
        Err(GetErr::NotFound),
        Err(GetErr::Unavailable),
        Ok(b"nope".to_vec()),
    ] {
        let r = s.refresh_index(Some(&rows), &mut |_| bad.clone(), &stop);
        assert!(!r, "{bad:?}");
        assert_eq!(s.load_index().unwrap().books.len(), 1);
    }
    // No ids at all: an empty index, without a lookup.
    let asked = RefCell::new(Vec::new());
    assert!(s.refresh_index(
        Some(&[]),
        &mut |p| {
            asked.borrow_mut().push(p.to_string());
            Err(GetErr::NotFound)
        },
        &stop
    ));
    assert!(s.load_index().unwrap().books.is_empty());
    assert_eq!(*asked.borrow(), [BOOK_COLLECTIONS_PATH]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn lookup_batches_by_64_and_one_failed_batch_keeps_the_old_index() {
    let d = tmp("batches");
    let s = BookStore::new(&d);
    let rows: Vec<String> = (0..130).map(|i| format!("id{i:03}")).collect();
    let doubled: Vec<String> = rows.iter().chain(&rows).cloned().collect();
    let sizes = RefCell::new(Vec::new());
    let stop = AtomicBool::new(false);
    let answer = |p: &str, fail_at: usize| {
        let Some(ids) = p.strip_prefix("books/lookup.json?ids=") else {
            return Err(GetErr::NotFound);
        };
        sizes.borrow_mut().push(ids.split(',').count());
        if sizes.borrow().len() == fail_at {
            return Err(GetErr::Other("boom".into()));
        }
        let books: Vec<(&str, &str, &str, &str)> =
            ids.split(',').map(|i| (i, "T", i, "r")).collect();
        Ok(serde_json::to_vec(&idx(&books)).unwrap())
    };
    assert!(s.refresh_index(Some(&doubled), &mut |p| answer(p, 0), &stop));
    assert_eq!(*sizes.borrow(), [64, 64, 2]);
    assert_eq!(s.load_index().unwrap().books.len(), 130);
    sizes.borrow_mut().clear();
    assert!(!s.refresh_index(Some(&rows[..70]), &mut |p| answer(p, 2), &stop));
    assert_eq!(s.load_index().unwrap().books.len(), 130, "kept");
    // A `cc.db` never read asks for the ids of the present index.
    sizes.borrow_mut().clear();
    assert!(s.refresh_index(None, &mut |p| answer(p, 0), &stop));
    assert_eq!(*sizes.borrow(), [64, 64, 2]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_stored_book_the_lookup_leaves_out_keeps_its_entry_and_opens() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[]]);
    f.index(&[("b1", "T", "S", "r1"), ("gone", "G", "g", "r")]);
    let (s, d) = setup("kept", &f);
    assert!(open(&s, &f, "b1"));
    // The server lost both; only the stored one stays.
    f.index(&[]);
    let rows = ["b1".to_string(), "gone".to_string()];
    let stop = AtomicBool::new(false);
    assert!(s.refresh_index(Some(&rows), &mut |p| f.get(p), &stop));
    let ids: Vec<String> = s
        .load_index()
        .unwrap()
        .books
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(ids, ["b1"]);
    assert!(open(&s, &f, "b1"));
    // With no row at all the stored book is still asked for.
    f.log.borrow_mut().clear();
    assert!(s.refresh_index(Some(&[]), &mut |p| f.get(p), &stop));
    assert_eq!(f.log.borrow()[0], "books/lookup.json?ids=b1");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn refresh_stores_the_collections_and_keeps_them_on_failure() {
    let mut f = Fake::new();
    f.index(&[("b1", "T", "S", "r1")]);
    f.put(
        BOOK_COLLECTIONS_PATH,
        r#"{"collections":[{"name":"series","books":3}]}"#.to_string(),
    );
    let (s, d) = setup("collections", &f);
    assert_eq!(s.load_collections().unwrap().collections[0].books, 3);
    f.files.remove(BOOK_COLLECTIONS_PATH);
    assert!(refresh(&s, &f), "the job does not fail");
    assert_eq!(s.load_collections().unwrap().collections.len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn concurrent_lru_touches_are_all_kept() {
    // Two stores on one root (the main loop's and the net worker's): no touch is lost.
    let d = tmp("lru-race");
    let (a, b) = (BookStore::new(&d), BookStore::new(&d));
    std::thread::scope(|sc| {
        for (t, s) in [(0, &a), (1, &b), (2, &a), (3, &b)] {
            sc.spawn(move || {
                for n in 0..25 {
                    s.touch_at(&format!("b{t}-{n}"), 1);
                }
            });
        }
    });
    assert_eq!(a.lru().len(), 100);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn lru_eviction_keeps_the_just_opened_book() {
    let mut f = Fake::new();
    for id in ["old", "mid", "new"] {
        f.book(id, "r", &[&[]]);
    }
    f.index(&[
        ("old", "O", "a", "r"),
        ("mid", "M", "b", "r"),
        ("new", "N", "c", "r"),
    ]);
    let (s, d) = setup("lru", &f);
    let stop = AtomicBool::new(false);
    for id in ["old", "mid", "new"] {
        assert!(s.open_capped(id, &mut |p| f.get(p), &stop, u64::MAX));
    }
    s.touch_at("old", 10);
    s.touch_at("mid", 20);
    s.touch_at("new", 30);
    // Cap 0: everything is over; the kept book survives, the rest go oldest first.
    let gone = s.evict(0, "new");
    assert_eq!(gone, ["old", "mid"]);
    assert!(s.load_book("new").is_some() && !d.join("old").exists());
    assert!(!s.lru().contains_key("old"));
    // A real open under a tiny cap keeps the opened book.
    assert!(s.open_capped("old", &mut |p| f.get(p), &stop, 1));
    assert!(s.load_book("old").is_some(), "just opened survives");
    assert!(!d.join("new").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn images_section_plus_one_skip_present_and_never_other_rev() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[0], &[1], &[2]]);
    f.index(&[("b1", "T", "S", "r1")]);
    let (s, d) = setup("img", &f);
    assert!(open(&s, &f, "b1"));
    let stop = AtomicBool::new(false);
    assert!(s.fetch_images("b1", "r1", 0, &mut |p| f.get(p), &stop));
    assert!(d.join("b1/r1/img/0.pgm").is_file() && d.join("b1/r1/img/1.pgm").is_file());
    assert!(!d.join("b1/r1/img/2.pgm").exists(), "section + one only");
    let sec = s.load_section("b1", "r1", 0).unwrap();
    let files = s.section_images("b1", "r1", &sec);
    assert_eq!(crate::store::image_heads(&files).len(), 1);
    let n = f.log.borrow().len();
    assert!(s.fetch_images("b1", "r1", 0, &mut |p| f.get(p), &stop));
    assert_eq!(f.log.borrow().len(), n, "present images are skipped");
    // A job for a rev that is not current writes nothing and creates no dir.
    assert!(!s.fetch_images("b1", "r0", 1, &mut |p| f.get(p), &stop));
    assert!(!d.join("b1/r0").exists());
    // A foreign src inside a section is refused (never fetched, never written).
    assert_eq!(image_index("b1", "r1", "b1/r0/img/0.pgm"), None);
    assert_eq!(image_index("b1", "r1", "b2/r1/img/0.pgm"), None);
    assert_eq!(image_index("b1", "r1", "b1/r1/img/../x.pgm"), None);
    assert_eq!(image_index("b1", "r1", "b1/r1/img/7.pgm"), Some(7));
    let _ = std::fs::remove_dir_all(&d);
}

fn snap(d: &Path) -> Vec<String> {
    fn walk(p: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(p).unwrap().flatten() {
            out.push(e.path().to_string_lossy().into_owned());
            if e.path().is_dir() {
                walk(&e.path(), out);
            }
        }
    }
    let mut v = Vec::new();
    walk(d, &mut v);
    v.sort();
    v
}

#[test]
fn handback_between_steps_leaves_no_write_after_the_marker() {
    let mut f = Fake::new();
    f.book("b1", "r1", &[&[], &[], &[]]);
    f.index(&[("b1", "T", "S", "r1")]);
    let (s, d) = setup("handback", &f);
    let marker = d.join("usb-marker");
    crate::lifecycle::test_marker(&marker);
    let listing = RefCell::new(None::<Vec<String>>);
    let ok = s.open(
        "b1",
        &mut |p| {
            if p.ends_with("/1.json") {
                // Hand-back arrives between two steps (0.json written, 1.json not yet).
                crate::lifecycle::mark_handback().unwrap();
                *listing.borrow_mut() = Some(snap(&d));
            }
            f.get(p)
        },
        &AtomicBool::new(false),
    );
    assert!(!ok);
    let before = listing.borrow().clone().unwrap();
    assert_eq!(
        snap(&d),
        before,
        "no file appeared or vanished after the marker"
    );
    assert!(!d.join("b1/.staging-r1/1.json").exists());
    crate::lifecycle::clear_stale_marker();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn dir_bytes_counts_files() {
    let d = tmp("bytes");
    std::fs::create_dir_all(d.join("a/b")).unwrap();
    std::fs::write(d.join("a/b/x"), [0u8; 10]).unwrap();
    std::fs::write(d.join("y"), [0u8; 5]).unwrap();
    assert_eq!(dir_bytes(&d), 15);
    let _ = std::fs::remove_dir_all(&d);
}
