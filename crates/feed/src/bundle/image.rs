//! Image handling for the bundle: attachment lookup, scale + dither to 16-gray PGM.

use super::{resolve_under, stamp, Stamp};
use crate::markdown;
use feeds::models::{image_src, BlockKind};
use std::path::{Path, PathBuf};

/// Images are scaled to fit this box (never upscaled).
pub const MAX_IMG_W: u32 = 992;
pub const MAX_IMG_H: u32 = 800;
/// At most this many images are rendered per item; the rest become placeholders.
pub const MAX_IMAGES_PER_ITEM: usize = 24;
/// Source image files larger than this are not decoded.
const MAX_IMG_BYTES: u64 = 25 * 1024 * 1024;
/// Bound on directory entries visited by the `_attachments/` lookup.
const ATTACH_SCAN_LIMIT: usize = 2000;
const ATTACH_SCAN_DEPTH: usize = 4;

/// Floyd-Steinberg dither of 8-bit luma to 16 levels (multiples of 17), in place.
pub fn dither16(px: &mut [u8], w: usize, h: usize) {
    let mut err = vec![0i32; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let want = (i32::from(px[i]) + err[i]).clamp(0, 255);
            let q = ((want + 8) / 17) * 17;
            px[i] = q as u8;
            let e = want - q;
            if x + 1 < w {
                err[i + 1] += e * 7 / 16;
            }
            if y + 1 < h {
                if x > 0 {
                    err[i + w - 1] += e * 3 / 16;
                }
                err[i + w] += e * 5 / 16;
                if x + 1 < w {
                    err[i + w + 1] += e / 16;
                }
            }
        }
    }
}

/// Decodes `bytes`, scales to fit 992x800 (no upscale), composites alpha over white,
/// dithers to 16 grays and returns `(w, h, PGM P5 bytes)`.
pub fn encode_pgm(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    use image::ImageReader;
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut img = reader.decode().ok()?;
    if img.width() > MAX_IMG_W || img.height() > MAX_IMG_H {
        img = img.resize(MAX_IMG_W, MAX_IMG_H, image::imageops::FilterType::Triangle);
    }
    let la = img.to_luma_alpha8();
    let (w, h) = (la.width(), la.height());
    if w == 0 || h == 0 {
        return None;
    }
    let mut px: Vec<u8> = la
        .pixels()
        .map(|p| {
            let (l, a) = (u32::from(p.0[0]), u32::from(p.0[1]));
            ((l * a + 255 * (255 - a) + 127) / 255) as u8
        })
        .collect();
    dither16(&mut px, w as usize, h as usize);
    let mut out = format!("P5\n{w} {h}\n255\n").into_bytes();
    out.extend_from_slice(&px);
    Some((w, h, out))
}

fn join_rel(dir: &str, p: &str) -> String {
    if dir.is_empty() {
        p.to_string()
    } else {
        format!("{dir}/{p}")
    }
}

/// Bounded search of `<dir>/_attachments/` for a file named `name`.
fn find_attachment(vault: &Path, dir: &str, name: &str) -> Option<PathBuf> {
    let base = join_rel(dir, "_attachments");
    let mut queue = vec![(base, 0usize)];
    let mut visited = 0usize;
    while let Some((rel, depth)) = queue.pop() {
        let Some(dir_path) = resolve_under(vault, &rel) else {
            continue;
        };
        let Ok(rd) = std::fs::read_dir(dir_path) else {
            continue;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > ATTACH_SCAN_LIMIT {
                return None;
            }
            let fname = e.file_name().to_string_lossy().into_owned();
            let child = format!("{rel}/{fname}");
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && depth < ATTACH_SCAN_DEPTH {
                queue.push((child, depth + 1));
            } else if fname == name {
                if let Some(p) = resolve_under(vault, &child) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Finds the image file: note-relative, then vault-relative, then (wikilink embeds only)
/// under the note directory's `_attachments/` subtree. Always through [`resolve_under`].
fn locate_image(vault: &Path, note_path: &str, r: &markdown::ImgRef) -> Option<PathBuf> {
    let dir = note_path.rsplit_once('/').map_or("", |(d, _)| d);
    let p = r.path.trim_start_matches("./");
    resolve_under(vault, &join_rel(dir, p))
        .or_else(|| resolve_under(vault, p))
        .or_else(|| {
            (r.wiki && !p.contains('/'))
                .then(|| find_attachment(vault, dir, p))
                .flatten()
        })
}

/// Fills `src`/`w`/`h` of the image blocks; returns the PGM bytes in `n` order.
pub(super) fn process_images(
    blocks: &mut [markdown::Block],
    vault: &Path,
    note_path: &str,
    id: &str,
    deps: &mut Vec<(PathBuf, Option<Stamp>)>,
) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for b in blocks.iter_mut().filter(|b| b.kind == BlockKind::Image) {
        let Some(r) = b.img.as_ref() else { continue };
        if out.len() >= MAX_IMAGES_PER_ITEM {
            continue;
        }
        let ext = r.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("avif" | "svg")) {
            continue;
        }
        let Some(path) = locate_image(vault, note_path, r) else {
            continue;
        };
        deps.push((path.clone(), stamp(&path)));
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_IMG_BYTES) {
            continue;
        }
        let Some((w, h, pgm)) = std::fs::read(&path).ok().and_then(|d| encode_pgm(&d)) else {
            continue;
        };
        b.src = Some(image_src(id, out.len()));
        b.w = Some(w);
        b.h = Some(h);
        out.push(pgm);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::build::build;
    use crate::bundle::item_id;
    use crate::bundle::testkit::{cand, pgm_dims, vault_dir};
    use std::fs;

    #[test]
    fn images_build_to_pgm_png_and_jpeg() {
        let d = vault_dir("imgs");
        fs::create_dir_all(d.join("in/_attachments/sub")).unwrap();
        image::RgbImage::from_fn(2000, 1000, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        })
        .save(d.join("in/big.png"))
        .unwrap();
        image::RgbImage::from_fn(100, 50, |x, _| image::Rgb([x as u8 * 2, 10, 200]))
            .save(d.join("in/_attachments/sub/small.jpg"))
            .unwrap();
        fs::write(d.join("in/bad.png"), b"not a png").unwrap();
        fs::write(d.join("in/pic.svg"), b"<svg/>").unwrap();
        fs::write(
            d.join("in/n.md"),
            "![big](big.png)\n\ntext ![[small.jpg]] ![nope](missing.png) ![b](bad.png) ![s](pic.svg) ![r](http://x.test/a.png)\n",
        )
        .unwrap();
        let b = build(&[cand("in/n.md")], &d, 5);
        let id = item_id("in/n.md");
        let doc: serde_json::Value = serde_json::from_str(&b.items[&id].doc).unwrap();
        let blocks = doc["blocks"].as_array().unwrap();
        let imgs: Vec<_> = blocks.iter().filter(|b| b["kind"] == "image").collect();
        assert_eq!(imgs.len(), 6);
        assert_eq!(imgs[0]["src"], format!("{id}/img/0.pgm"));
        assert_eq!(imgs[1]["src"], format!("{id}/img/1.pgm"));
        for (i, a) in [(2, "nope"), (3, "b"), (4, "s"), (5, "r")] {
            assert_eq!(imgs[i]["src"], serde_json::Value::Null, "{a}");
            assert_eq!(imgs[i]["alt"], a);
            assert!(imgs[i].get("w").is_none() && imgs[i].get("h").is_none());
        }
        let pgms = &b.items[&id].images;
        assert_eq!(pgms.len(), 2);
        let (w, h) = pgm_dims(&pgms[0]);
        assert!(w <= MAX_IMG_W && h <= MAX_IMG_H);
        assert_eq!((w, h), (992, 496), "aspect kept");
        assert_eq!(
            (imgs[0]["w"].as_u64(), imgs[0]["h"].as_u64()),
            (Some(992), Some(496))
        );
        assert_eq!(pgm_dims(&pgms[1]), (100, 50), "never upscaled");
    }

    #[test]
    fn escaping_image_path_is_refused() {
        let d = vault_dir("imgesc");
        let outside = d
            .parent()
            .unwrap()
            .join(format!("dpfeed-out-{}.png", std::process::id()));
        image::RgbImage::new(4, 4).save(&outside).unwrap();
        fs::write(
            d.join("in/e.md"),
            format!(
                "![a](../../etc/passwd.png)\n\n![b]({})\n\n![[../{}]]\n",
                outside.display(),
                outside.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, d.join("in/link.png")).unwrap();
        fs::write(d.join("in/l.md"), "![c](link.png)\n").unwrap();
        let b = build(&[cand("in/e.md"), cand("in/l.md")], &d, 5);
        assert!(b.items.values().all(|i| i.images.is_empty()));
        for p in ["in/e.md", "in/l.md"] {
            let doc: serde_json::Value = serde_json::from_str(&b.items[&item_id(p)].doc).unwrap();
            for blk in doc["blocks"].as_array().unwrap() {
                assert_eq!(blk["src"], serde_json::Value::Null);
            }
        }
        let _ = fs::remove_file(outside);
    }

    #[test]
    fn image_cap_per_item() {
        let d = vault_dir("imgcap");
        image::RgbImage::new(2, 2).save(d.join("in/t.png")).unwrap();
        let md = "![t](t.png)\n\n".repeat(MAX_IMAGES_PER_ITEM + 2);
        fs::write(d.join("in/c.md"), md).unwrap();
        let b = build(&[cand("in/c.md")], &d, 5);
        let id = item_id("in/c.md");
        assert_eq!(b.items[&id].images.len(), MAX_IMAGES_PER_ITEM);
        let doc: serde_json::Value = serde_json::from_str(&b.items[&id].doc).unwrap();
        let nulls = doc["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["src"].is_null())
            .count();
        assert_eq!(nulls, 2);
    }

    #[test]
    fn dither_uses_sixteen_levels() {
        let mut px: Vec<u8> = (0..=255).collect();
        dither16(&mut px, 16, 16);
        assert!(px.iter().all(|v| v % 17 == 0));
        assert_eq!((px[0], px[255]), (0, 255));
    }
}
