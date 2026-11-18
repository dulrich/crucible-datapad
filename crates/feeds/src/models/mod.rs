//! Typed serde models for each consumed feed. Unknown fields are ignored (no `deny_unknown_fields`);
//! anything not essential to rendering is optional.

mod away;
mod books;
mod burn;
mod fleet;
mod reading;
mod weather;

pub use away::*;
pub use books::*;
pub use burn::*;
pub use fleet::*;
pub use reading::*;
pub use weather::*;

/// Read a feed fixture from `tests/fixtures/`.
#[cfg(test)]
fn fx(name: &str) -> String {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}
