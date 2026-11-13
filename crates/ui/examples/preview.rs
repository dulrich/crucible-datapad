//! Writes full-frame PGMs of synthetic fixtures to `target/ui-preview/` (never into the tree).
#[path = "../tests/common/mod.rs"]
mod common;

use ui::{away, dashboard, reading_index, reading_item, Fonts, Orientation};

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-preview");
    std::fs::create_dir_all(&dir).expect("create target/ui-preview");
    let f = Fonts::embedded();
    let write = |name: &str, s: &screen::Surface| {
        let p = dir.join(format!("{name}.pgm"));
        s.write_pgm(&p).expect("write pgm");
        println!("wrote {}", p.display());
    };
    let idx = ui::Feed::Fresh(feeds::cache::Cached {
        value: common::entries(10),
        fetched_at: 0,
        age_secs: 10,
    });
    let it = common::item("A synthetic article with a title", 14);
    for (o, sfx) in [
        (Orientation::Portrait, ""),
        (Orientation::Landscape, "-landscape"),
    ] {
        write(
            &format!("dashboard-fresh{sfx}"),
            &dashboard(&f, &common::dashboard_input(Some(30)), o).surface,
        );
        write(
            &format!("dashboard-stale{sfx}"),
            &dashboard(&f, &common::dashboard_input(Some(7200)), o).surface,
        );
        write(
            &format!("dashboard-missing{sfx}"),
            &dashboard(&f, &common::dashboard_input(None), o).surface,
        );
        write(
            &format!("reading-index{sfx}"),
            &reading_index(&f, &idx, 0, o).0.surface,
        );
        write(
            &format!("reading-item-p1{sfx}"),
            &reading_item(&f, &it, 0, o).0.surface,
        );
        let name = if sfx.is_empty() {
            "away-portrait"
        } else {
            "away-landscape"
        };
        write(name, &away(&f, o, "14:05").surface);
    }
}
