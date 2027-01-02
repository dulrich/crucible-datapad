//! `probe-books`.

use super::{parse_book, Books, Library};
use std::path::Path;

/// `probe-books`: per-book counts and diagnostics, the duplicate and the failed files, then totals.
pub fn probe_books(dir: &Path) -> Result<String, String> {
    let lib = Library::new(dir.to_path_buf());
    lib.refresh();
    let Books::Ready(catalog) = lib.books() else {
        return Err(format!("books dir {} is unavailable", dir.display()));
    };
    let mut out = String::from("stem\tsections\tchars\timages\ttoc\tnote_refs\tnotes\tunresolved_toc\tunresolved_notes\terrors\n");
    let mut tot = [0usize; 8];
    let mut failed = catalog.failures().len();
    for e in catalog.books() {
        match parse_book(&e.path, &e.meta.id, &e.meta.rev) {
            Ok(p) => {
                let row = [
                    p.sections.len(),
                    p.book.chars as usize,
                    p.images.len(),
                    p.book.toc.len(),
                    p.stats.note_refs,
                    p.book.notes.len(),
                    p.stats.unresolved_toc,
                    p.stats.unresolved_notes,
                ];
                for (t, v) in tot.iter_mut().zip(row) {
                    *t += v;
                }
                let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
                out.push_str(&format!(
                    "{}\t{}\t{}\n",
                    e.meta.stem,
                    cells.join("\t"),
                    p.stats.errors.len()
                ));
                for err in p.stats.errors.iter().take(3) {
                    out.push_str(&format!("  error: {err}\n"));
                }
            }
            Err(err) => {
                failed += 1;
                out.push_str(&format!("{}\tparse failed: {err}\n", e.meta.stem));
            }
        }
    }
    for (dup, first) in catalog.duplicates() {
        out.push_str(&format!(
            "duplicate\t{}\tserved: {}\n",
            dup.path.display(),
            first.path.display()
        ));
    }
    for f in catalog.failures() {
        out.push_str(&format!("failed\t{}\t{}\n", f.path.display(), f.error));
    }
    let cells: Vec<String> = tot.iter().map(ToString::to_string).collect();
    out.push_str(&format!(
        "total {} books ({failed} failed, {} duplicates)\t{}\n",
        catalog.books().len(),
        catalog.duplicates().len(),
        cells.join("\t")
    ));
    Ok(out)
}
