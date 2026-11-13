//! Writes full-frame PGMs of synthetic fixtures to `target/ui-preview/` (never into the tree).
#[path = "../tests/common/mod.rs"]
mod common;

use ui::{dashboard, reading_index, reading_item, Fonts};

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-preview");
    std::fs::create_dir_all(&dir).expect("create target/ui-preview");
    let f = Fonts::embedded();
    let write = |name: &str, s: &screen::Surface| {
        let p = dir.join(format!("{name}.pgm"));
        s.write_pgm(&p).expect("write pgm");
        println!("wrote {}", p.display());
    };
    write(
        "dashboard-fresh",
        &dashboard(&f, &common::dashboard_input(Some(30))).surface,
    );
    write(
        "dashboard-stale",
        &dashboard(&f, &common::dashboard_input(Some(7200))).surface,
    );
    write(
        "dashboard-missing",
        &dashboard(&f, &common::dashboard_input(None)).surface,
    );
    let idx = ui::Feed::Fresh(feeds::cache::Cached {
        value: common::entries(10),
        fetched_at: 0,
        age_secs: 10,
    });
    write("reading-index", &reading_index(&f, &idx, 0).0.surface);
    let it = common::item("A synthetic article with a title", 14);
    write("reading-item-p1", &reading_item(&f, &it, 0).0.surface);
}
