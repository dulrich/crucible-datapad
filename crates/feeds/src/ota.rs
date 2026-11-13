//! The OTA precondition shared by Wi-Fi control and the probe's `ota-check` subcommand.

use std::path::Path;

/// OTA precondition: both `~` backups exist and both live binaries are gone.
pub fn ota_check(root: &Path) -> Result<(), Vec<String>> {
    let bin = root.join("usr/bin");
    let mut bad = Vec::new();
    for n in ["otaupd", "otav3"] {
        if !bin.join(format!("{n}~")).exists() {
            bad.push(format!(
                "{} is missing (blocked backup expected)",
                bin.join(format!("{n}~")).display()
            ));
        }
        if bin.join(n).exists() {
            bad.push(format!(
                "{} still exists (OTA not blocked)",
                bin.join(n).display()
            ));
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(bad)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn temp_root(tag: &str, files: &[&str]) -> std::path::PathBuf {
        let r = std::env::temp_dir().join(format!("feeds-ota-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("usr/bin")).unwrap();
        for f in files {
            std::fs::write(r.join("usr/bin").join(f), b"x").unwrap();
        }
        r
    }

    #[test]
    fn ota_check_all_four_combinations() {
        let ok = temp_root("ok", &["otaupd~", "otav3~"]);
        assert!(ota_check(&ok).is_ok());
        let live = temp_root("live", &["otaupd~", "otav3~", "otaupd"]);
        let e = ota_check(&live).unwrap_err();
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("otaupd"));
        let nobak = temp_root("nobak", &["otaupd~"]);
        assert_eq!(ota_check(&nobak).unwrap_err().len(), 1);
        let stock = temp_root("stock", &["otaupd", "otav3"]);
        assert_eq!(ota_check(&stock).unwrap_err().len(), 4);
        assert!(ota_check(Path::new("/tmp/nonexistent-root")).is_err());
    }
}
