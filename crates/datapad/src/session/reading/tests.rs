use crate::books::BookStore;
use crate::net::{Job, NetDone};
use crate::sched::Wave;
use crate::session::testkit::*;
use crate::session::Session;
use crate::session::{Draw, NetCmd, Req};
use crate::state;
use crate::state::State;
use crate::store::K_ASTRO;
use crate::view::View;
use feeds::cache::now_secs;
use feeds::models::item_key;
use screen::Orientation;
use serde_json::json;
use std::time::Instant;
use ui::{BarNav, QueueId, Setting, Target};

#[test]
fn short_dates_and_section_titles() {
    use super::{section_title, short_date};
    assert_eq!(short_date("2026-11-18").as_deref(), Some("Nov 18"));
    assert_eq!(short_date("2026-01-05").as_deref(), Some("Jan 5"));
    for bad in [
        "",
        "2026-13-01",
        "2026-11",
        "x-11-18",
        "2026-11-00",
        "26-11-18",
    ] {
        assert_eq!(short_date(bad), None, "{bad:?}");
    }
    let book: feeds::models::Book = serde_json::from_value(serde_json::json!({
        "id": "b", "rev": "r", "title": "The Book",
        "toc": [
            {"title": "Part", "anchor": {"section": 1, "block": 0, "char": 0}},
            {"title": "  ", "anchor": {"section": 2, "block": 0, "char": 0}}
        ]
    }))
    .unwrap();
    assert_eq!(section_title(&book, 1), "Part");
    assert_eq!(
        section_title(&book, 0),
        "The Book",
        "no entry: the book title"
    );
    assert_eq!(
        section_title(&book, 2),
        "The Book",
        "blank title: the book title"
    );
}

#[test]
fn item_layout_is_per_orientation_and_dropped_on_open() {
    let mut t = session("layout");
    let s = &mut t.s;
    let para = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor.";
    let blocks: Vec<_> = (0..40)
        .map(|_| serde_json::json!({"kind": "paragraph", "text": para}))
        .collect();
    let body = serde_json::json!({"id": "long", "title": "t", "blocks": blocks}).to_string();
    s.cache.write(&item_key("long"), &body).unwrap();
    let (item, images) = s.open_cached("long").unwrap();
    s.open_item(item.clone(), images.clone());
    assert!(s.layout().is_none(), "an open drops the layout");
    s.render(0);
    let pages = s.pages();
    assert!(pages > 1, "multi-page fixture");
    assert_eq!(s.layout().unwrap().orientation(), Orientation::Portrait);
    // Rotation: page 0 and a layout for the new orientation; the frame matches a fresh render.
    s.orientation = Orientation::Landscape;
    s.view.first_page();
    s.render(0);
    assert_eq!(s.layout().unwrap().orientation(), Orientation::Landscape);
    let f = s.frame.as_ref().unwrap();
    assert_eq!(f.orientation, Orientation::Landscape);
    let fresh = ui::ItemLayout::new(
        &s.fonts,
        &item,
        Orientation::Landscape,
        state::READER_DEFAULT,
        &|_| None,
    )
    .page_frame(
        &s.fonts,
        0,
        &BarNav {
            progress: Some(0),
            ..BarNav::default()
        },
        None,
        &|_| None,
    );
    assert_eq!(f.surface.data(), fresh.surface.data());
    assert_eq!(f.pages, fresh.pages);
    // Opening again (even the same id) rebuilds.
    s.open_item(item, images);
    assert!(s.layout().is_none());
    s.view = View::Dashboard;
    s.render(0);
    assert!(s.layout().is_none(), "leaving the item frees it");
}

#[test]
fn uncached_row_fetches_then_opens_or_abandons() {
    let mut t = session("fetch");
    let s = &mut t.s;
    s.view = View::Index {
        queue: QueueId::Today,
        page: 0,
    };
    let now = Instant::now();
    let r = s.on_tap(Some(&Target::ReadingRow("b".into())), now, 0, no_drain);
    assert_eq!(r.net, [NetCmd::Job(Job::Fetch("b".into()))]);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.pending.as_deref(), Some("b"));
    // The fetch lands: the item opens with a nav redraw.
    cache_item(s, "b");
    let r = s.on_net(NetDone::Fetched {
        id: "b".into(),
        ok: true,
    });
    let done = Draw::Whole {
        wave: Wave::Nav,
        turned: false,
        prefetch_index: false,
    };
    assert_eq!(r.draws, [done]);
    assert!(matches!(&s.view, View::Item { item, .. } if item.id == "b"));
    // Abandoned: a tap on nothing while pending clears the busy row with a nav redraw.
    s.view = View::Index {
        queue: QueueId::Today,
        page: 0,
    };
    s.on_tap(Some(&Target::ReadingRow("c".into())), now, 0, no_drain);
    let r = s.on_tap(None, now, 0, no_drain);
    assert_eq!(r.draws, [whole(Wave::Nav, false)]);
    assert_eq!(s.pending, None);
    // Its late result is ignored.
    let r = s.on_net(NetDone::Fetched {
        id: "c".into(),
        ok: false,
    });
    assert_eq!(r, Req::default());
}

#[test]
fn item_anchor_is_remembered_across_back_and_a_relaunch() {
    let mut t = session("pagemem");
    let (now, wall) = (Instant::now(), now_secs());
    {
        let s = &mut t.s;
        cache_long_item(s, "long", 200);
        cache_item(s, "other");
        open(s, "long");
        s.render(wall);
        assert!(s.pages() > 5, "multi-page fixture");
        assert_eq!(item_page(s), 0, "no memory yet: page 0");
        s.view.set_page(3);
        let a3 = anchor_at(s, 3);
        // Back records the anchor; a reopen in the same session restores its page.
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        assert_eq!(note_anchor_of(s, "long"), a3);
        open(s, "long");
        s.render(wall);
        assert_eq!(item_page(s), 3);
        // Turning pages inside the item writes nothing: the file still has page 3's anchor.
        s.view.set_page(5);
        let on_disk = State::load(&t.dir.join("state.json")).0;
        let d = on_disk.prefs.note_anchor("long").unwrap();
        assert_eq!((d.block, d.char), a3);
        // Leaving through Settings records the new anchor.
        let a5 = anchor_at(s, 5);
        s.on_tap(Some(&Target::Settings), now, wall, no_drain);
        let d = State::load(&t.dir.join("state.json")).0;
        let d = d.prefs.note_anchor("long").unwrap();
        assert_eq!((d.block, d.char), a5);
        // Back from Settings lands on the same page; exit with the item open records it too.
        s.on_tap(Some(&Target::Back), now, wall, no_drain);
        s.render(wall);
        assert_eq!(item_page(s), 5);
        s.view.set_page(4);
        let a4 = anchor_at(s, 4);
        s.on_exit();
        assert_eq!(note_anchor_of(s, "long"), a4);
    }
    let mut s2 = relaunch(&t);
    open(&mut s2, "long");
    s2.render(wall);
    assert_eq!(item_page(&s2), 4, "restored after a relaunch");
    assert_eq!(s2.prefs.note_anchors.len(), 1, "one entry per item");
    // A different item has no memory.
    open(&mut s2, "other");
    s2.render(wall);
    assert_eq!(item_page(&s2), 0);
}

#[test]
fn next_and_rotation_record_the_anchor_left() {
    let mut t = session("pageleave");
    let s = &mut t.s;
    let (now, wall) = (Instant::now(), now_secs());
    cache_index_sets(s, &[("a", &["works"]), ("b", &["works"])]);
    cache_long_item(s, "a", 60);
    cache_item(s, "b");
    s.queue_tab = QueueId::Works;
    s.on_tap(Some(&Target::ReadingRow("a".into())), now, wall, no_drain);
    s.render(wall);
    s.view.set_page(2);
    let a2 = anchor_at(s, 2);
    s.on_tap(Some(&Target::NextItem), now, wall, no_drain);
    assert_eq!(item_id(s), "b");
    assert_eq!(note_anchor_of(s, "a"), a2, "next recorded the anchor left");
    s.render(wall);
    s.on_tap(Some(&Target::PrevItem), now, wall, no_drain);
    s.render(wall);
    assert_eq!((item_id(s), item_page(s)), ("a", 2));
    // Rotation records the anchor under the orientation that paginated it, and the new
    // layout lands on the page holding it.
    s.view.set_page(4);
    let a4 = anchor_at(s, 4);
    s.on_tap(Some(&Target::Rotate), now, wall, no_drain);
    assert_eq!(s.orientation, Orientation::Landscape);
    assert_eq!(note_anchor_of(s, "a"), a4);
    s.render(wall);
    let l = s.layout().unwrap();
    assert_eq!(l.orientation(), Orientation::Landscape);
    assert_eq!(item_page(s), l.page_of(a4.0, a4.1));
    // A text size change (Settings) keeps the position too.
    let land = anchor_at(s, item_page(s));
    s.on_tap(Some(&Target::Settings), now, wall, no_drain);
    s.on_tap(
        Some(&Target::Set(Setting::ReaderSize(ui::ReaderSize::Large))),
        now,
        wall,
        no_drain,
    );
    s.on_tap(Some(&Target::Back), now, wall, no_drain);
    s.render(wall);
    let l = s.layout().unwrap();
    assert_eq!(l.preset(), 2);
    assert_eq!(item_page(s), l.page_of(land.0, land.1));
    assert!(
        l.anchor_of(item_page(s)).0 <= land.0,
        "the page starts at or before the block"
    );
}

/// The one freshness test clamps the preset: a layout built for an out-of-range preset (built
/// as the last size) is fresh for it, so the position reads from it.
#[test]
fn freshness_clamps_the_preset_once() {
    let mut t = session("freshclamp");
    let s = &mut t.s;
    cache_item(s, "a");
    let (item, images) = s.open_cached("a").unwrap();
    s.open_item(item, images);
    s.prefs.reader_size = Some(9);
    s.render(0);
    let last = (ui::READER_SIZES.len() - 1) as u8;
    assert_eq!(s.layout().unwrap().preset(), last);
    let r = s.read.as_ref().unwrap();
    assert!(r.fresh(0, s.orientation, 9).is_some());
    assert!(r.fresh(0, s.orientation, last - 1).is_none());
    assert!(s.position().is_some());
}

#[test]
fn reader_preset_change_rebuilds_the_layout() {
    let mut t = session("preset");
    let s = &mut t.s;
    let now = Instant::now();
    cache_item(s, "a");
    let (item, images) = s.open_cached("a").unwrap();
    s.open_item(item, images.clone());
    s.render(0);
    assert_eq!(s.layout().unwrap().preset(), 1);
    // Through Settings and back: the preset changed, so the layout is rebuilt for it.
    s.on_tap(Some(&Target::Settings), now, 0, no_drain);
    s.on_tap(
        Some(&Target::Set(Setting::ReaderSize(ui::ReaderSize::Large))),
        now,
        0,
        no_drain,
    );
    s.on_tap(Some(&Target::Back), now, 0, no_drain);
    assert!(matches!(s.view, View::Item { .. }));
    s.render(0);
    assert_eq!(s.layout().unwrap().preset(), 2);
}

#[test]
fn open_cached_book_pins_and_records_the_read() {
    let (mut t, _root) = three_sections("bkopen");
    let s = &mut t.s;
    assert!(
        matches!(&s.view, View::Book { id, rev, section: 0, page: 0, from }
            if **from == View::Index { queue: QueueId::Bookshelf, page: 0 } && id == "bk1" && rev == "r1")
    );
    assert!(s.prefs.book_reads.iter().any(|r| r.id == "bk1"));
    assert!(s.frame.as_ref().unwrap().pages > 1);
    // Back unpins and returns to the Bookshelf page it came from.
    tap(s, Target::Back);
    assert_eq!(
        s.view,
        View::Index {
            queue: QueueId::Bookshelf,
            page: 0
        }
    );
    assert!(s.open_book_src().is_none());
}

#[test]
fn book_anchor_survives_size_and_orientation_changes_and_a_relaunch() {
    let (mut t, root) = three_sections("bkanchor");
    let wall = now_secs();
    let (sec, a) = {
        let s = &mut t.s;
        tap(s, Target::NextItem);
        tap(s, Target::NextItem);
        assert_eq!(at(s).0, 2);
        goto_page(s, 4);
        let (_, b, c, _) = s.position().unwrap();
        // Size change through Settings, then rotation, then back to the book.
        tap(s, Target::Settings);
        tap(s, Target::Set(Setting::ReaderSize(ui::ReaderSize::Large)));
        tap(s, Target::Back);
        assert_eq!(sec_layout(s).preset(), 2);
        let p = at(s).1;
        assert_eq!(p, sec_layout(s).page_of(b, c));
        assert!(
            sec_layout(s).anchor_of(p).0 <= b,
            "the page starts at or before the block"
        );
        // The anchor is the first char on the page it was taken from.
        let (_, b2, c2, _) = s.position().unwrap();
        tap(s, Target::Rotate);
        assert_eq!(sec_layout(s).orientation(), Orientation::Landscape);
        assert_eq!(at(s).1, sec_layout(s).page_of(b2, c2));
        let (_, b3, c3, _) = s.position().unwrap();
        s.on_exit();
        (2, (b3, c3))
    };
    // Relaunch: the stored anchor reopens on the page holding the same char.
    let mut s2 = relaunch(&t);
    s2.store = BookStore::new(&root);
    open_bk(&mut s2, "bk1");
    assert_eq!(at(&s2).0, sec);
    assert_eq!(s2.orientation, Orientation::Landscape);
    assert_eq!(at(&s2).1, sec_layout(&s2).page_of(a.0, a.1));
    // Another rev drops the anchor: the book opens at its start.
    s2.on_exit();
    put_book(
        &root,
        "bk1",
        "r2",
        &[text_section(0, 40)],
        json!([]),
        json!([]),
    );
    let mut s3 = relaunch(&t);
    s3.store = BookStore::new(&root);
    open_bk(&mut s3, "bk1");
    assert_eq!(at(&s3), (0, 0));
    let _ = wall;
}

#[test]
fn reading_feed_is_read_once_until_a_refresh() {
    let mut t = session("memo-once");
    let s = &mut t.s;
    let now = now_secs();
    cache_index_sets(s, &[("a", &["today"])]);
    assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
    // A rewrite with no `Refreshed` is not seen: the memo answers.
    cache_index_sets(s, &[("a", &["today"]), ("b", &["today"])]);
    assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
    // Age is still computed from `now` on every call.
    let late = now + s.stale_after() + 10;
    assert!(matches!(s.reading_feed(late), ui::Feed::Stale(_)));
    assert!(matches!(s.reading_feed(now), ui::Feed::Fresh(_)));
    // Another feed: a corrupt rewrite is not seen either.
    s.cache.write(K_ASTRO, r#"{"days":[]}"#).unwrap();
    assert!(matches!(s.dashboard_input(now).astro, ui::Feed::Fresh(_)));
    s.cache.write(K_ASTRO, "[1]").unwrap();
    assert!(matches!(s.dashboard_input(now).astro, ui::Feed::Fresh(_)));
}

#[test]
fn a_refresh_result_clears_the_memo() {
    for result in [Ok(()), Err(feeds::wifi::WifiError::Cancelled)] {
        let mut t = session("memo-refreshed");
        let s = &mut t.s;
        let now = now_secs();
        cache_index_sets(s, &[("a", &["today"])]);
        assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 1);
        cache_index_sets(s, &[("a", &["today"]), ("b", &["today"])]);
        s.on_net(NetDone::Refreshed(result));
        assert_eq!(s.reading_feed(now).value().unwrap().items.len(), 2);
    }
}

#[test]
fn an_item_open_uses_the_memoised_index_rev() {
    let mut t = session("memo-open-rev");
    let s = &mut t.s;
    cache_index_sets(s, &[("a", &["today"])]);
    cache_item(s, "a");
    let mut req = Req::default();
    // Index without a rev: a cached item is current, nothing is prefetched.
    assert!(s.open_row("a", &mut req).is_some());
    assert!(req.net.is_empty(), "{:?}", req.net);
}

/// A note of `texts` paragraphs, an image block (declared `600x300`), as many paragraphs and a
/// second image block; the files `0.pgm`/`1.pgm` hold `fill` rasters of `dims` (a file absent
/// when `None`).
fn cache_image_note(s: &Session, texts: usize, dims: [Option<(u32, u32)>; 2], fills: [u8; 2]) {
    let para = serde_json::json!({"kind": "paragraph", "text": "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor."});
    let image = |n: u32| {
        serde_json::json!({"kind": "image", "src": format!("img/img/{n}.pgm"),
                               "w": 600, "h": 300, "alt": "pic"})
    };
    let mut blocks = vec![para.clone(); texts];
    blocks.push(image(0));
    blocks.extend(vec![para; texts]);
    blocks.push(image(1));
    let body = serde_json::json!({"id": "img", "title": "t", "blocks": blocks}).to_string();
    s.cache.write(&item_key("img"), &body).unwrap();
    let dir = s.cache.dir().join("img/img");
    std::fs::create_dir_all(&dir).unwrap();
    for (n, d) in dims.iter().enumerate() {
        if let Some((w, h)) = *d {
            put_pgm(&dir.join(format!("{n}.pgm")), w, h, fills[n]);
        }
    }
}

fn put_pgm(path: &std::path::Path, w: u32, h: u32, v: u8) {
    let mut b = format!("P5\n{w} {h}\n255\n").into_bytes();
    b.extend(std::iter::repeat_n(v, (w * h) as usize));
    std::fs::write(path, b).unwrap();
}

/// Open the cached `img` note and lay it out (page 0 drawn).
fn open_img(s: &mut Session) {
    let (item, heads) = s.open_cached("img").unwrap();
    s.open_item(item, heads);
    s.render(0);
}

/// Pages that carry a found image, with the page breaks as `(srcs per page)`.
fn image_pages(s: &Session) -> (Vec<usize>, Vec<Vec<String>>) {
    let l = s.layout().unwrap();
    let per: Vec<Vec<String>> = (0..l.page_count())
        .map(|p| l.page_image_srcs(p).into_iter().map(String::from).collect())
        .collect();
    let with = (0..per.len()).filter(|&p| !per[p].is_empty()).collect();
    (with, per)
}

/// Pixels of `v` on the drawn frame.
fn count(s: &Session, v: u8) -> usize {
    s.frame
        .as_ref()
        .unwrap()
        .surface
        .data()
        .iter()
        .filter(|&&p| p == v)
        .count()
}

fn show(s: &mut Session, page: usize) {
    s.view.set_page(page);
    s.render(0);
}

#[test]
fn a_note_whose_first_page_has_no_image_reads_no_body() {
    let mut t = session("img-first");
    let s = &mut t.s;
    cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
    let before = crate::store::body_reads();
    open_img(s);
    let (with, _) = image_pages(s);
    assert!(with[0] > 0, "the fixture pushes the first image off page 0");
    assert_eq!(s.read.as_ref().unwrap().images.heads.len(), 2);
    assert_eq!(crate::store::body_reads(), before, "open + page 0: no body");
    assert!(s.read.as_ref().unwrap().images.bodies.is_empty());
}

#[test]
fn drawing_an_image_page_reads_only_its_images_and_a_redraw_reads_none() {
    let mut t = session("img-page");
    let s = &mut t.s;
    cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
    open_img(s);
    let (with, per) = image_pages(s);
    let p = with[0];
    let before = crate::store::body_reads();
    show(s, p);
    assert_eq!(crate::store::body_reads() - before, per[p].len());
    assert!(count(s, 0x77) >= 600 * 300, "the page draws its raster");
    // The same page again, controls shown and hidden: nothing is read.
    s.controls = true;
    s.render(0);
    s.controls = false;
    s.render(0);
    assert_eq!(crate::store::body_reads() - before, per[p].len());
    assert_eq!(s.read.as_ref().unwrap().images.bodies.len(), per[p].len());
    // A page of the other image replaces it; a text-only page holds none.
    show(s, *with.last().unwrap());
    assert!(s.read.as_ref().unwrap().images.bodies.len() <= 1);
    show(s, 0);
    assert!(s.read.as_ref().unwrap().images.bodies.is_empty());
}

#[test]
fn a_vanished_or_resized_file_draws_the_placeholder_without_reflow() {
    for scenario in ["deleted", "other-dims", "same-size"] {
        let mut t = session(&format!("img-{scenario}"));
        let s = &mut t.s;
        cache_image_note(s, 40, [Some((600, 300)), Some((600, 300))], [0x77, 0x77]);
        open_img(s);
        let (with, per) = image_pages(s);
        let count_before = s.layout().unwrap().page_count();
        let p = with[0];
        let path = s.cache.dir().join("img/img/0.pgm");
        match scenario {
            "deleted" => std::fs::remove_file(&path).unwrap(),
            "other-dims" => put_pgm(&path, 300, 300, 0x77),
            _ => put_pgm(&path, 600, 300, 0x22),
        }
        show(s, p);
        match scenario {
            "same-size" => {
                assert!(count(s, 0x22) >= 600 * 300, "the new raster is drawn");
                assert!(count(s, 0x77) < 600 * 300, "{}", count(s, 0x77));
            }
            _ => {
                assert!(count(s, 0x77) < 600 * 300, "{scenario}: placeholder");
                assert!(s
                    .read
                    .as_ref()
                    .unwrap()
                    .images
                    .warned
                    .contains("img/img/0.pgm"));
            }
        }
        // The layout is the one made at open, and a re-layout from the record equals it.
        assert_eq!(s.layout().unwrap().page_count(), count_before);
        s.drop_layouts();
        s.render(0);
        let (_, again) = image_pages(s);
        assert_eq!(again, per, "{scenario}: page breaks unchanged");
    }
}

#[test]
fn a_pgm_whose_size_differs_from_its_block_lays_out_as_the_placeholder() {
    let mut t = session("img-mismatch");
    let s = &mut t.s;
    cache_image_note(s, 40, [Some((100, 50)), None], [0x77, 0x77]);
    let before = crate::store::body_reads();
    open_img(s);
    let (with, _) = image_pages(s);
    assert!(
        with.is_empty(),
        "no found image: every line is a placeholder"
    );
    for p in 0..s.layout().unwrap().page_count() {
        show(s, p);
    }
    assert_eq!(crate::store::body_reads(), before);
}

/// A 300x1200 and a 600x300 image in a long section, neither on disk, and the directory their files land in.
fn image_book(tag: &str) -> (T, std::path::PathBuf) {
    let (t, root) = book_session(tag);
    let mut sec = text_section(0, 100);
    for (at, n, w, h) in [(90, 1, 600, 300), (50, 0, 300, 1200)] {
        let src = format!("bk1/r1/img/{n}.pgm");
        sec.insert(
            at,
            json!({"kind": "image", "src": src, "alt": "pic", "w": w, "h": h}),
        );
    }
    put_book(&root, "bk1", "r1", &[sec], json!([]), json!([]));
    (t, root.join("bk1/r1/img"))
}

#[test]
fn a_book_recheck_reads_headers_only_and_a_page_reads_only_its_images() {
    let (mut t, dir) = image_book("bkimg-reads");
    let s = &mut t.s;
    put_pgm(&dir.join("0.pgm"), 300, 1200, 0x77);
    let start = crate::store::body_reads();
    open_bk(s, "bk1");
    assert_eq!(s.read.as_ref().unwrap().images.heads.len(), 1);
    assert_eq!(crate::store::body_reads(), start, "open + page 0: no body");
    // The page of the landed image reads that one body; a redraw reads none.
    let (with, per) = image_pages(s);
    assert_eq!((with.len(), per[with[0]].len()), (1, 1));
    show(s, with[0]);
    assert_eq!(crate::store::body_reads() - start, 1);
    assert!(count(s, 0x77) >= 300 * 1000, "the page draws its raster");
    s.render(0);
    // The re-check, with the other image missing and then landed, reads no body.
    let before = crate::store::body_reads();
    assert_eq!(before - start, 1, "a redraw reads none");
    assert!(!s.refresh_images(), "still missing");
    put_pgm(&dir.join("1.pgm"), 600, 300, 0x66);
    assert!(s.refresh_images(), "landed");
    assert!(!s.refresh_images(), "nothing left to look for");
    assert_eq!(crate::store::body_reads(), before, "headers only");
    let (with, per) = image_pages(s);
    assert_eq!(with.len(), 2);
    show(s, with[1]);
    assert_eq!(crate::store::body_reads() - before, per[with[1]].len());
    assert!(count(s, 0x66) >= 600 * 300);
    // Every page draws what it draws with all of the section's bodies in hand.
    for p in 0..per.len() {
        show(s, p);
        let drawn = s.frame.as_ref().unwrap().surface.data().to_vec();
        let images = &mut s.read.as_mut().unwrap().images;
        let all = images.files.iter();
        let all = all.map(|(src, f)| (src.clone(), std::fs::read(f).unwrap()));
        let page_only = std::mem::replace(&mut images.bodies, all.collect());
        assert!(s.reading_frame(0).unwrap().surface.data() == drawn, "{p}");
        s.read.as_mut().unwrap().images.bodies = page_only;
    }
}

#[test]
fn a_broken_or_vanished_book_image_draws_the_placeholder() {
    let (mut t, dir) = image_book("bkimg-broken");
    let s = &mut t.s;
    // A short raster is not found at open: the layout is the one of a missing file.
    std::fs::write(dir.join("0.pgm"), b"P5\n300 1200\n255\n\x77").unwrap();
    put_pgm(&dir.join("1.pgm"), 600, 300, 0x66);
    open_bk(s, "bk1");
    let (with, per) = image_pages(s);
    assert_eq!(
        (with.len(), per[with[0]].as_slice()),
        (1, &["bk1/r1/img/1.pgm".to_string()][..])
    );
    // A file gone since open leaves its page's placeholder and the page breaks as they were.
    std::fs::remove_file(dir.join("1.pgm")).unwrap();
    show(s, with[0]);
    assert!(count(s, 0x66) < 600 * 300);
    assert_eq!(image_pages(s).1, per);
}
