//! Shared fixtures for the session tests.

use crate::books::BookStore;
use crate::bookshelf::ShelfStart;
use crate::config::Config;
use crate::effects::tests::Inline;
use crate::effects::{Effects, FxDone};
use crate::light::Light;
use crate::net::{NetDone, Outbox};
use crate::sched::Wave;
use crate::session::{Draw, Req, Session, Sys};
use crate::state::State;
use crate::store::K_READING;
use crate::sysops::tests::Fake;
use crate::view::View;
use feeds::cache::{now_secs, Cache};
use feeds::models::item_key;
use feeds::wifi::WifiError;
use screen::Orientation;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ui::{Frame, ItemLayout, QueueId, ReadingItem, Target};

impl Session {
    /// The open item's or book's laid-out section.
    pub(super) fn layout(&self) -> Option<&ItemLayout> {
        self.read.as_ref()?.sec.as_ref().map(|s| &s.layout)
    }
}

pub(super) struct T {
    pub(super) s: Session,
    pub(super) dir: PathBuf,
    /// How many times the session started a Bookshelf read (it never runs one here).
    pub(super) shelf_starts: Arc<AtomicUsize>,
    /// The inline effects executor's queued results (see [`T::drain_fx`]).
    pub(super) fx_done: Arc<Mutex<Vec<FxDone>>>,
}

impl T {
    /// Deliver the inline executor's queued results to the session, oldest first.
    pub(super) fn drain_fx(&mut self) {
        let done: Vec<FxDone> = std::mem::take(&mut *self.fx_done.lock().unwrap());
        for d in done {
            self.s.on_fx(d);
        }
    }
}

/// A recording Bookshelf starter: counts starts, runs nothing.
struct RecordShelf(Arc<AtomicUsize>);

impl ShelfStart for RecordShelf {
    fn start(&mut self) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        true
    }
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(super) fn session(tag: &str) -> T {
    let fx = Inline::new(Fake::default());
    let fx_done = Arc::clone(&fx.done);
    let mut t = session_with_fx(tag, Box::new(fx));
    t.fx_done = fx_done;
    t
}

/// A session on the given effects executor (its results are the test's to deliver).
pub(super) fn session_with_fx(tag: &str, fx: Box<dyn Effects>) -> T {
    let dir = std::env::temp_dir().join(format!("datapad-sess-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = Config::default();
    cfg.reading.url = Some("http://h:9/".into());
    let mut ops = Fake::default();
    let light = Light::new(&mut ops, true, cfg.light_levels, 1);
    let (outbox, _) = Outbox::load(&dir.join("outbox.json"));
    let shelf_starts = Arc::new(AtomicUsize::new(0));
    let s = Session::new(
        cfg,
        Cache::new(dir.join("cache")),
        &State::default(),
        light,
        Sys {
            ops: Box::new(ops),
            fx,
            shelf: Box::new(RecordShelf(Arc::clone(&shelf_starts))),
        },
        Arc::new(Mutex::new(outbox)),
        dir.join("state.json"),
    );
    T {
        s,
        dir,
        shelf_starts,
        fx_done: Arc::default(),
    }
}

/// A frame that only carries a page count (page-turn tests that never render).
pub(super) fn paged_frame(pages: usize) -> Frame {
    Frame {
        orientation: Orientation::Portrait,
        surface: screen::Surface::new(1, 1, 255),
        dynamic: Vec::new(),
        targets: Vec::new(),
        pages,
    }
}

pub(super) fn cache_item(s: &Session, id: &str) {
    let body = serde_json::json!({"id": id, "title": "t", "blocks": []}).to_string();
    s.cache.write(&item_key(id), &body).unwrap();
}

pub(super) fn whole(wave: Wave, turned: bool) -> Draw {
    Draw::Whole {
        wave,
        turned,
        prefetch_index: true,
    }
}

pub(super) fn no_drain(_: &Session, first: i32) -> (i32, usize) {
    (first, 1)
}

/// A reading index of `n` entries `e00..`, queue-tagged by `queue(i)`, written to the cache.
pub(super) fn cache_index(s: &Session, n: usize, queue: impl Fn(usize) -> Option<&'static str>) {
    let items: Vec<_> = (0..n)
        .map(|i| {
            let mut e = serde_json::json!({
                "id": format!("e{i:02}"),
                "title": format!("Entry number {i}"),
                "fetchedAt": "2026-11-17T00:00:00Z",
            });
            if let Some(q) = queue(i) {
                e["queue"] = q.into();
            }
            e
        })
        .collect();
    let body = serde_json::json!({ "items": items }).to_string();
    s.cache.write(K_READING, &body).unwrap();
}

pub(super) fn open(s: &mut Session, id: &str) {
    let now = Instant::now();
    s.view = View::Index {
        queue: QueueId::Backlog,
        page: 0,
    };
    // Keep an item the test cached itself (a long one).
    if !matches!(s.cache.read::<ReadingItem>(&item_key(id)), Ok(Some(_))) {
        cache_item(s, id);
    }
    s.on_tap(
        Some(&Target::ReadingRow(id.into())),
        now,
        now_secs(),
        no_drain,
    );
}

pub(super) fn item_id(s: &Session) -> &str {
    match &s.view {
        View::Item { item, .. } => &item.id,
        v => panic!("not an item: {v:?}"),
    }
}

/// A reading index written to the cache: each entry `(id, queues)` lists every queue it is
/// in (`queue` is the first, as the exporter sets it).
pub(super) fn cache_index_sets(s: &Session, entries: &[(&str, &[&str])]) {
    let items: Vec<_> = entries
        .iter()
        .map(|(id, qs)| {
            serde_json::json!({
                "id": id,
                "title": format!("Title {id}"),
                "fetchedAt": "2026-11-17T00:00:00Z",
                "queue": qs[0],
                "queues": qs,
            })
        })
        .collect();
    s.cache
        .write(
            K_READING,
            &serde_json::json!({ "items": items }).to_string(),
        )
        .unwrap();
}

pub(super) fn cache_long_item(s: &Session, id: &str, paragraphs: usize) {
    let para = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.";
    let blocks: Vec<_> = (0..paragraphs)
        .map(|_| serde_json::json!({"kind": "paragraph", "text": para}))
        .collect();
    let body = serde_json::json!({"id": id, "title": "t", "blocks": blocks}).to_string();
    s.cache.write(&item_key(id), &body).unwrap();
}

/// Test seams around `ops`: the inline effects executor and a recording Bookshelf starter.
pub(super) fn sys(ops: Fake) -> Sys {
    Sys {
        ops: Box::new(ops),
        fx: Box::new(Inline::new(Fake::default())),
        shelf: Box::new(RecordShelf(Arc::default())),
    }
}

/// A new session on the state file the first one saved (a relaunch), same cache.
pub(super) fn relaunch(t: &T) -> Session {
    let (st, err) = State::load(&t.dir.join("state.json"));
    assert_eq!(err, None, "state.json loads");
    let mut cfg = Config::default();
    cfg.reading.url = Some("http://h:9/".into());
    let mut ops = Fake::default();
    let light = Light::new(&mut ops, true, cfg.light_levels, 1);
    let (outbox, _) = Outbox::load(&t.dir.join("outbox.json"));
    Session::new(
        cfg,
        Cache::new(t.dir.join("cache")),
        &st,
        light,
        sys(ops),
        Arc::new(Mutex::new(outbox)),
        t.dir.join("state.json"),
    )
}

pub(super) fn item_page(s: &Session) -> usize {
    match &s.view {
        View::Item { page, .. } => *page,
        v => panic!("not an item: {v:?}"),
    }
}

/// The (block, char) anchor of the open item's page `p` in its live layout.
pub(super) fn anchor_at(s: &Session, p: usize) -> (u32, u32) {
    s.layout().expect("layout").anchor_of(p)
}

pub(super) fn note_anchor_of(s: &Session, id: &str) -> (u32, u32) {
    let a = s.prefs.note_anchor(id).expect("note anchor");
    (a.block, a.char)
}

pub(super) fn wedge(s: &mut Session, e: WifiError) {
    s.on_net(NetDone::Refreshed(Err(e)));
}

// ---- books (WP-5) ----

pub(super) fn para(sec: usize, i: usize) -> Value {
    json!({"kind": "paragraph", "text": format!(
        "Section {sec} paragraph {i}. Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor."
    )})
}

pub(super) fn text_section(sec: usize, n: usize) -> Vec<Value> {
    (0..n).map(|i| para(sec, i)).collect()
}

pub(super) fn chars_of(blocks: &[Value]) -> usize {
    blocks
        .iter()
        .map(|b| b["text"].as_str().map_or(0, |t| t.chars().count()))
        .sum()
}

/// Write a complete book (`rev` current) with these sections into the store at `root`.
pub(super) fn put_book(
    root: &Path,
    id: &str,
    rev: &str,
    secs: &[Vec<Value>],
    toc: Value,
    notes: Value,
) {
    let dir = root.join(id);
    let rd = dir.join(rev);
    std::fs::create_dir_all(rd.join("img")).unwrap();
    std::fs::write(dir.join("current"), rev).unwrap();
    let infos: Vec<Value> = secs
        .iter()
        .map(|b| {
            json!({"chars": chars_of(b),
                       "images": b.iter().filter(|x| x["kind"] == "image").count()})
        })
        .collect();
    let total: usize = secs.iter().map(|b| chars_of(b)).sum();
    let manifest = json!({"id": id, "rev": rev, "title": "The Book", "sections": infos,
                              "toc": toc, "notes": notes, "chars": total});
    std::fs::write(rd.join("book.json"), manifest.to_string()).unwrap();
    for (n, b) in secs.iter().enumerate() {
        let body = json!({"index": n, "blocks": b}).to_string();
        std::fs::write(rd.join(format!("{n}.json")), body).unwrap();
    }
}

/// A session whose book store is a temp root (the `store` field is the test seam).
pub(super) fn book_session(tag: &str) -> (T, PathBuf) {
    let mut t = session(tag);
    let root = t.dir.join("books");
    std::fs::create_dir_all(&root).unwrap();
    t.s.store = BookStore::new(&root);
    (t, root)
}

/// A dashboard tap on `q`'s selected tab, and on through the Shelf to the local list when `q` is
/// the Bookshelf.
pub(super) fn open_list(s: &mut Session, q: QueueId, now: Instant, wall: u64) {
    s.on_tap(Some(&Target::Queue(q)), now, wall, no_drain);
    if matches!(s.view, View::Shelf { .. }) {
        s.on_tap(Some(&Target::LocalBooks), now, wall, no_drain);
    }
}

pub(super) fn shelf(s: &mut Session) {
    s.view = View::Index {
        queue: QueueId::Bookshelf,
        page: 0,
    };
}

pub(super) fn open_bk(s: &mut Session, id: &str) -> Req {
    shelf(s);
    let r = s.on_tap(
        Some(&Target::OpenBook(id.into())),
        Instant::now(),
        now_secs(),
        no_drain,
    );
    s.render(now_secs());
    r
}

/// `(section, page)` of the open book view.
pub(super) fn at(s: &Session) -> (u32, usize) {
    match &s.view {
        View::Book { section, page, .. } => (*section, *page),
        v => panic!("not a book: {v:?}"),
    }
}

pub(super) fn tap(s: &mut Session, t: Target) -> Req {
    let r = s.on_tap(Some(&t), Instant::now(), now_secs(), no_drain);
    s.render(now_secs());
    r
}

pub(super) fn goto_page(s: &mut Session, p: usize) {
    s.view.set_page(p);
    s.render(now_secs());
}

pub(super) fn sec_layout(s: &Session) -> &ItemLayout {
    s.layout().unwrap()
}

/// A 3-section book `bk1` (40, 1 and 40 paragraphs) and its session, opened.
pub(super) fn three_sections(tag: &str) -> (T, PathBuf) {
    let (mut t, root) = book_session(tag);
    let secs = [
        text_section(0, 150),
        text_section(1, 1),
        text_section(2, 150),
    ];
    put_book(&root, "bk1", "r1", &secs, json!([]), json!([]));
    open_bk(&mut t.s, "bk1");
    (t, root)
}

// ---- search (responsive-search WP-4) ----

/// Tap the first rect on the rendered frame whose target is `want`, through the one gesture
/// resolution and the session's tap entry (never an injected target). Panics when the frame has
/// no such target.
pub(super) fn press(s: &mut Session, want: Target) -> Req {
    s.render(now_secs());
    let f = s.frame.as_ref().expect("frame");
    let (r, _) = f
        .targets
        .iter()
        .find(|(_, t)| *t == want)
        .unwrap_or_else(|| panic!("no {want:?} on the frame"));
    let (x, y) = (r.x + (r.w / 2) as i32, r.y + (r.h / 2) as i32);
    let g = crate::input::Gesture::Tap(x, y);
    let target = crate::view::resolve(&s.view, s.frame.as_ref(), s.controls_shown(), g);
    assert_eq!(
        target.as_ref(),
        Some(&want),
        "the tap resolves to the target"
    );
    let req = s.on_tap(target.as_ref(), Instant::now(), now_secs(), no_drain);
    s.render(now_secs());
    req
}

/// Type `text` key by key.
pub(super) fn type_text(s: &mut Session, text: &str) {
    for c in text.chars() {
        press(s, Target::Key(c));
    }
}

/// The reading and book targets of the rows on the search frame, in order.
pub(super) fn result_targets(s: &Session) -> Vec<Target> {
    s.frame
        .iter()
        .flat_map(|f| f.targets.iter())
        .filter(|(_, t)| {
            matches!(
                t,
                Target::ReadingRow(_) | Target::OpenBook(_) | Target::Book(_)
            )
        })
        .map(|(_, t)| t.clone())
        .collect()
}

/// A shelf of `n` index-only books `bk00..` (titles sort in id order), each on disk.
pub(super) fn shelf_of(root: &std::path::Path, s: &mut Session, n: usize) {
    let mut entries = Vec::new();
    for i in 0..n {
        let id = format!("bk{i:02}");
        put_book(
            root,
            &id,
            "r1",
            &[text_section(0, 150), text_section(1, 5)],
            json!([]),
            json!([]),
        );
        entries.push(json!({"id": id, "title": format!("Book {i:02}"), "stem": format!("s{i}"), "rev": "r1"}));
    }
    std::fs::write(
        root.join("index.json"),
        json!({ "books": entries }).to_string(),
    )
    .unwrap();
    s.rejoin();
}

pub(super) fn rows(ids: &[&str]) -> Vec<Target> {
    ids.iter()
        .map(|i| Target::ReadingRow((*i).into()))
        .collect()
}
