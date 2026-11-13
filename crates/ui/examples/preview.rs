//! Writes one full-frame PGM per golden fixture to `target/ui-preview/` (never into the tree).
#[path = "../tests/common/mod.rs"]
mod common;

use ui::Fonts;

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-preview");
    std::fs::create_dir_all(&dir).expect("create target/ui-preview");
    let f = Fonts::embedded();
    for (name, frame) in common::fixtures(&f) {
        let p = dir.join(format!("{name}.pgm"));
        frame.surface.write_pgm(&p).expect("write pgm");
        println!("wrote {}", p.display());
    }
}
