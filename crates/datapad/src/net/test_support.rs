//! Shared test helpers for the net modules.

use std::path::PathBuf;

use crate::net::Job;

pub(super) fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datapad-net-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub(super) fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

pub(super) fn bi(id: &str, rev: &str, section: u32) -> Job {
    Job::BookImages {
        id: id.into(),
        rev: rev.into(),
        section,
    }
}
