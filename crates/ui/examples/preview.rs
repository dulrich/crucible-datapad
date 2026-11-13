//! Writes full-frame PGMs of synthetic fixtures to `target/ui-preview/` (never into the tree).
#[path = "../tests/common/mod.rs"]
mod common;

use std::collections::HashSet;
use ui::{away, dashboard, reading_index, reading_item, reading_item_with, Fonts, Orientation};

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
    write(
        "reading-item-callout",
        &reading_item(&f, &common::callout_item(), 0, Orientation::Portrait)
            .0
            .surface,
    );
    write(
        "reading-item-nested-list",
        &reading_item(&f, &common::nested_list_item(), 0, Orientation::Portrait)
            .0
            .surface,
    );
    let buf = common::gradient(600, 300);
    let look = |_: &str| {
        Some(ui::Gray {
            w: 600,
            h: 300,
            data: &buf[..],
        })
    };
    let im = common::image_item(Some("item-0/img/0.pgm"), 600, 300, "gradient");
    write(
        "reading-item-image",
        &ui::reading_item_with(&f, &im, 0, Orientation::Portrait, false, &look)
            .0
            .surface,
    );
    let ph = common::image_item(None, 600, 300, "A missing picture");
    write(
        "reading-item-image-placeholder",
        &reading_item(&f, &ph, 0, Orientation::Portrait).0.surface,
    );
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
            &reading_index(&f, &idx, 0, o, &HashSet::new(), None)
                .0
                .surface,
        );
        write(
            &format!("reading-index-pending{sfx}"),
            &reading_index(&f, &idx, 0, o, &HashSet::new(), Some("item-1"))
                .0
                .surface,
        );
        let read: HashSet<String> = ["item-0", "item-2"].iter().map(|s| s.to_string()).collect();
        write(
            &format!("reading-index-read-filtered{sfx}"),
            &reading_index(&f, &idx, 0, o, &read, None).0.surface,
        );
        let mut busy = common::dashboard_input(Some(30));
        busy.busy = true;
        write(
            &format!("dashboard-busy{sfx}"),
            &dashboard(&f, &busy, o).surface,
        );
        for (marked, name) in [(false, "unmarked"), (true, "marked")] {
            write(
                &format!("reading-item-{name}{sfx}"),
                &reading_item_with(&f, &it, 0, o, marked, &|_| None)
                    .0
                    .surface,
            );
        }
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
