//! Shared fixtures for the away tests.

use super::*;
use std::fs;

pub(super) fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dpfeed-away-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// Writes a v2 manifest marking every one of `names` assessed (no-quote) in both orientations.
pub(super) fn assess_all(dir: &Path, names: &[&str]) {
    let body: Vec<String> = names
        .iter()
        .map(|n| format!(r#""{n}":{{"portrait":{{"regions":[]}},"landscape":{{"regions":[]}}}}"#))
        .collect();
    let m = format!(r#"{{"version":2,"images":{{{}}}}}"#, body.join(","));
    fs::write(dir.join(GALLERY_MANIFEST), m).unwrap();
}

pub(super) const NOTE: &str = "# 3-2-1\n\n## 3 IDEAS FROM ME\n\nI.\n\nnot a quote\n\n## 2 QUOTES FROM OTHERS\n\nI.\n\nJournalist and author **Hunter S. Thompson** on going for it:\n\n“Who is the happier man, he who has braved the storm of life and lived?”\n\n*Source: Security (1955)*---\n\nII.\n\n**Mike Deegan,** head coach, on success:\n\n“Show up every day.\n\nDo it with joy.”\n\n*Source:* [*The Denisonian*](https://example.com/x)\n\nIII.\n\nNobody in bold on this one:\n\n“Orphan text.”\n\nIV.\n\nWriter **Roger Ebert** on life:\n\n“We must try.”\n\n## 1 QUESTION FOR YOU\n\nII.\n\n**Not** “a quote”\n";

pub(super) fn pgm(w: u32, h: u32) -> Vec<u8> {
    let mut b = format!("P5\n# trial\n{w} {h}\n255\n").into_bytes();
    b.extend((0..w * h).map(|i| (i % 16 * 17) as u8));
    b
}
