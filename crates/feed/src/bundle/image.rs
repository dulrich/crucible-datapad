//! Image handling for the bundle: attachment lookup, scale + dither to 16-gray PGM.

use super::{resolve_under, stamp, Stamp};
use crate::markdown;
use feeds::models::{image_src, BlockKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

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
    dither(px, w, h, Dither::FloydSteinberg);
}

/// Dither algorithm for the 16-level quantiser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dither {
    /// Nearest of the 16 levels, no diffusion.
    None,
    FloydSteinberg,
    /// 4x4 ordered (Bayer) matrix.
    Bayer,
    /// Atkinson: diffuses only 6/8 of the error, so extremes are crisper.
    Atkinson,
}

impl Dither {
    pub fn name(self) -> &'static str {
        match self {
            Dither::None => "none",
            Dither::FloydSteinberg => "floyd-steinberg",
            Dither::Bayer => "bayer4",
            Dither::Atkinson => "atkinson",
        }
    }
}

/// How the decoded image meets the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Scale down to fit inside the box, keep aspect, never upscale.
    Fit,
    /// Scale (up or down) to cover the box, then centre-crop: output is exactly the box.
    Cover,
}

/// Tone curve applied to luma before sharpening and quantising. `gamma > 1` lightens
/// midtones (`v^(1/gamma)`); `contrast` scales around mid-grey. 1.0/1.0 is an exact no-op.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub gamma: f32,
    pub contrast: f32,
}

impl Tone {
    pub const IDENTITY: Tone = Tone {
        gamma: 1.0,
        contrast: 1.0,
    };

    fn is_identity(&self) -> bool {
        self.gamma == 1.0 && self.contrast == 1.0
    }

    fn lut(&self) -> [u8; 256] {
        let mut lut = [0u8; 256];
        for (i, o) in lut.iter_mut().enumerate() {
            let v = (i as f32 / 255.0).powf(1.0 / self.gamma);
            let v = (v - 0.5) * self.contrast + 0.5;
            *o = (v * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        lut
    }
}

/// Encoder options. `Default` is the shipped behaviour since 0.2.0 (992x800 fit box, Triangle
/// filter, gamma 1.2 / contrast 1.15, light sharpen, Atkinson), picked on the panel in the
/// 2026-11-13 device session; [`EncodeOpts::LEGACY`] is the 0.1.x encode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncodeOpts {
    pub box_w: u32,
    pub box_h: u32,
    pub fit: Fit,
    pub tone: Tone,
    /// Unsharp-mask amount (0.5 = light) applied after tone, before dithering.
    pub sharpen: Option<f32>,
    pub dither: Dither,
    /// [`Fit::Cover`] crop position along the overflowing axis: 0 = top/left, 500 = centre
    /// (exactly `resize_to_fill`), 1000 = bottom/right. Clamped to 0..=1000; ignored by [`Fit::Fit`].
    pub crop: u16,
}

impl Default for EncodeOpts {
    fn default() -> Self {
        EncodeOpts {
            tone: Tone {
                gamma: 1.2,
                contrast: 1.15,
            },
            sharpen: Some(0.5),
            dither: Dither::Atkinson,
            ..EncodeOpts::LEGACY
        }
    }
}

impl EncodeOpts {
    /// The 0.1.x encode: identity tone, no sharpen, Floyd-Steinberg (the trial sheet baseline).
    pub const LEGACY: EncodeOpts = EncodeOpts {
        box_w: MAX_IMG_W,
        box_h: MAX_IMG_H,
        fit: Fit::Fit,
        tone: Tone::IDENTITY,
        sharpen: None,
        dither: Dither::FloydSteinberg,
        crop: 500,
    };

    /// One-line description for the trial legend.
    pub fn describe(&self) -> String {
        let mut s = format!(
            "dither={} gamma={} contrast={}",
            self.dither.name(),
            self.tone.gamma,
            self.tone.contrast
        );
        match self.sharpen {
            Some(a) => s.push_str(&format!(" sharpen={a}")),
            None => s.push_str(" sharpen=off"),
        }
        s
    }
}

const BAYER4: [[i32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

fn quant(v: i32) -> i32 {
    ((v.clamp(0, 255) + 8) / 17) * 17
}

/// Quantises 8-bit luma to 16 levels (multiples of 17), in place.
pub fn dither(px: &mut [u8], w: usize, h: usize, algo: Dither) {
    match algo {
        Dither::None => px.iter_mut().for_each(|p| *p = quant(i32::from(*p)) as u8),
        Dither::Bayer => {
            for y in 0..h {
                for x in 0..w {
                    let off = (BAYER4[y % 4][x % 4] * 17 + 8) / 16 - 8;
                    let p = &mut px[y * w + x];
                    *p = quant(i32::from(*p) + off) as u8;
                }
            }
        }
        Dither::FloydSteinberg => {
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
        Dither::Atkinson => {
            let mut err = vec![0i32; w * h];
            for y in 0..h {
                for x in 0..w {
                    let i = y * w + x;
                    let want = (i32::from(px[i]) + err[i]).clamp(0, 255);
                    let q = ((want + 8) / 17) * 17;
                    px[i] = q as u8;
                    let e = (want - q) / 8;
                    for (dx, dy) in [(1i64, 0i64), (2, 0), (-1, 1), (0, 1), (1, 1), (0, 2)] {
                        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                        if nx >= 0 && (nx as usize) < w && (ny as usize) < h {
                            err[ny as usize * w + nx as usize] += e;
                        }
                    }
                }
            }
        }
    }
}

/// Unsharp mask with a 3x3 box blur: `p + amount * (p - blur)`, edges clamped.
fn sharpen(px: &mut [u8], w: usize, h: usize, amount: f32) {
    let src = px.to_vec();
    let at = |x: i64, y: i64| -> i32 {
        let xx = x.clamp(0, w as i64 - 1) as usize;
        let yy = y.clamp(0, h as i64 - 1) as usize;
        i32::from(src[yy * w + xx])
    };
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    sum += at(x as i64 + dx, y as i64 + dy);
                }
            }
            let c = i32::from(src[y * w + x]) as f32;
            let blur = sum as f32 / 9.0;
            px[y * w + x] = (c + amount * (c - blur)).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Cover `img` to `(bw, bh)` with the crop window at `crop` (0..=1000) along the overflowing
/// axis: the same cover scale as `resize_to_fill`, a non-centred crop.
fn cover_at(
    img: &image::DynamicImage,
    bw: u32,
    bh: u32,
    crop: u16,
    filter: image::imageops::FilterType,
) -> image::DynamicImage {
    let (w, h) = (
        u64::from(img.width().max(1)),
        u64::from(img.height().max(1)),
    );
    let (bw64, bh64) = (u64::from(bw), u64::from(bh));
    // scale so both sides cover the box (ceil keeps the covered side >= the box)
    let (sw, sh) = if bw64 * h >= bh64 * w {
        (bw64, (h * bw64).div_ceil(w).max(bh64))
    } else {
        ((w * bh64).div_ceil(h).max(bw64), bh64)
    };
    let scaled = img.resize_exact(sw as u32, sh as u32, filter);
    let c = u64::from(crop.min(1000));
    let x = ((sw - bw64) * c / 1000) as u32;
    let y = ((sh - bh64) * c / 1000) as u32;
    scaled.crop_imm(x, y, bw, bh)
}

/// Decodes `bytes` and runs the pipeline decode -> resize -> alpha-over-white composite ->
/// tone -> sharpen -> dither. Returns `(w, h, 16-level luma pixels)`.
pub fn render_gray(bytes: &[u8], o: &EncodeOpts) -> Option<(u32, u32, Vec<u8>)> {
    use image::ImageReader;
    if o.box_w == 0 || o.box_h == 0 {
        return None;
    }
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let mut img = reader.decode().ok()?;
    let filter = image::imageops::FilterType::Triangle;
    match o.fit {
        Fit::Fit => {
            if img.width() > o.box_w || img.height() > o.box_h {
                img = img.resize(o.box_w, o.box_h, filter);
            }
        }
        Fit::Cover if o.crop == 500 => img = img.resize_to_fill(o.box_w, o.box_h, filter),
        Fit::Cover => img = cover_at(&img, o.box_w, o.box_h, o.crop, filter),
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
    if !o.tone.is_identity() {
        let lut = o.tone.lut();
        px.iter_mut().for_each(|p| *p = lut[usize::from(*p)]);
    }
    if let Some(a) = o.sharpen {
        sharpen(&mut px, w as usize, h as usize, a);
    }
    dither(&mut px, w as usize, h as usize, o.dither);
    Some((w, h, px))
}

/// [`render_gray`] wrapped as a PGM P5 file: `(w, h, PGM bytes)`.
pub fn encode_pgm_with(bytes: &[u8], o: &EncodeOpts) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, px) = render_gray(bytes, o)?;
    let mut out = format!("P5\n{w} {h}\n255\n").into_bytes();
    out.extend_from_slice(&px);
    Some((w, h, out))
}

/// Decodes `bytes`, scales to fit 992x800 (no upscale), composites alpha over white,
/// dithers to 16 grays and returns `(w, h, PGM P5 bytes)`.
pub fn encode_pgm(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    encode_pgm_with(bytes, &EncodeOpts::default())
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

/// Bump whenever [`EncodeOpts::default`] or the encode pipeline changes: it is part of every
/// note's rev (the served PGM bytes are no longer hashed), so a change re-revs image items.
pub const ENCODER_VERSION: &str = "pgm-0.2.0-atkinson-g1.2-c1.15-s0.5";

/// Decoder limits shared by [`render_gray`] and the header probe.
fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits
}
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// One kept note image, encoded on request: where it is, its stamp at build time, and the
/// output dimensions the doc advertises (exactly what [`encode_pgm`] produces for it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSource {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub w: u32,
    pub h: u32,
}

/// The output size of [`render_gray`] for a `(sw, sh)` source under `o`: [`Fit::Fit`] mirrors
/// `DynamicImage::resize` (image 0.25 `resize_dimensions`, `fill = false`), never upscaling;
/// [`Fit::Cover`] is exactly the box.
pub fn output_dims(sw: u32, sh: u32, o: &EncodeOpts) -> (u32, u32) {
    match o.fit {
        Fit::Cover => (o.box_w, o.box_h),
        Fit::Fit if sw <= o.box_w && sh <= o.box_h => (sw, sh),
        Fit::Fit if (o.box_w, o.box_h) == (sw, sh) => (sw, sh),
        Fit::Fit => {
            let wr = f64::from(o.box_w) / f64::from(sw);
            let hr = f64::from(o.box_h) / f64::from(sh);
            let r = wr.min(hr);
            let nw = ((f64::from(sw) * r).round() as u64).max(1);
            let nh = ((f64::from(sh) * r).round() as u64).max(1);
            (
                nw.min(u64::from(u32::MAX)) as u32,
                nh.min(u64::from(u32::MAX)) as u32,
            )
        }
    }
}

/// Header-only probe of `path` (format guessed from content, as [`render_gray`] does) under
/// the same decoder limits: the source dimensions, or `None` if the decode would be refused.
pub fn probe_dims(path: &Path) -> Option<(u32, u32)> {
    use image::{ImageDecoder, ImageReader};
    let f = std::fs::File::open(path).ok()?;
    let mut reader = ImageReader::new(std::io::BufReader::new(f))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let dec = reader.into_decoder().ok()?;
    let (w, h) = dec.dimensions();
    (w > 0 && h > 0 && dec.total_bytes() <= MAX_DECODE_ALLOC).then_some((w, h))
}

/// [`probe_dims`] over in-memory bytes (an EPUB member).
pub fn probe_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::{ImageDecoder, ImageReader};
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let dec = reader.into_decoder().ok()?;
    let (w, h) = dec.dimensions();
    (w > 0 && h > 0 && dec.total_bytes() <= MAX_DECODE_ALLOC).then_some((w, h))
}

/// Images whose header probed fine but whose encode failed, by (path, stamp): the next build
/// renders them `src: null`. Each is logged once.
fn failed() -> &'static Mutex<HashSet<(PathBuf, Stamp)>> {
    static F: OnceLock<Mutex<HashSet<(PathBuf, Stamp)>>> = OnceLock::new();
    F.get_or_init(Mutex::default)
}

pub(super) fn is_failed(path: &Path, s: &Stamp) -> bool {
    failed()
        .lock()
        .is_ok_and(|f| f.contains(&(path.to_path_buf(), *s)))
}

fn mark_failed(src: &ImageSource, why: &str) {
    let fresh = failed()
        .lock()
        .is_ok_and(|mut f| f.insert((src.path.clone(), src.stamp)));
    if fresh {
        eprintln!(
            "datapad-feed: image encode failed: {}: {why}",
            src.path.display()
        );
    }
}

/// Encodes `src` now with [`encode_pgm`]. `None` (the route answers 404) when the file changed
/// since the build, or the decode fails or disagrees with the advertised dims; a decode
/// failure is recorded so the next build drops the image (`src: null`).
pub fn encode_source(src: &ImageSource) -> Option<Vec<u8>> {
    if stamp(&src.path) != Some(src.stamp) {
        return None;
    }
    let bytes = std::fs::read(&src.path).ok()?;
    match encode_pgm(&bytes) {
        Some((w, h, pgm)) if (w, h) == (src.w, src.h) => Some(pgm),
        Some((w, h, _)) => {
            mark_failed(src, &format!("dims {w}x{h} != {}x{}", src.w, src.h));
            None
        }
        None => {
            mark_failed(src, "decode");
            None
        }
    }
}

/// Fills `src`/`w`/`h` of the image blocks from a header probe; returns the sources in `n` order.
pub(super) fn process_images(
    blocks: &mut [markdown::Block],
    vault: &Path,
    note_path: &str,
    id: &str,
    deps: &mut Vec<(PathBuf, Option<Stamp>)>,
) -> Vec<ImageSource> {
    let opts = EncodeOpts::default();
    let mut out: Vec<ImageSource> = Vec::new();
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
        let st = stamp(&path);
        deps.push((path.clone(), st));
        let Some(st) = st else { continue };
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_IMG_BYTES) {
            continue;
        }
        if is_failed(&path, &st) {
            continue;
        }
        let Some((sw, sh)) = probe_dims(&path) else {
            continue;
        };
        let (w, h) = output_dims(sw, sh, &opts);
        b.src = Some(image_src(id, out.len()));
        b.w = Some(w);
        b.h = Some(h);
        out.push(ImageSource {
            path,
            stamp: st,
            w,
            h,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::item_id;
    use crate::bundle::testkit::{build, cand, pgm_dims, vault_dir};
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
        let srcs = &b.items[&id].images;
        assert_eq!(srcs.len(), 2);
        let pgms: Vec<Vec<u8>> = srcs.iter().map(|s| encode_source(s).unwrap()).collect();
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

    fn fnv1a(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf29ce484222325u64, |h, &x| {
            (h ^ u64::from(x)).wrapping_mul(0x100000001b3)
        })
    }

    /// Deterministic 1200x900 RGBA source with a partially transparent region (resize + alpha).
    fn synth_png() -> Vec<u8> {
        let img = image::RgbaImage::from_fn(1200, 900, |x, y| {
            let a = if (300..700).contains(&x) && (200..500).contains(&y) {
                ((x + y) % 200) as u8
            } else {
                255
            };
            image::Rgba([
                (x * 255 / 1199) as u8,
                (y * 255 / 899) as u8,
                ((x * y) % 251) as u8,
                a,
            ])
        });
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn legacy_encode_is_byte_identical_to_pinned_hash() {
        // Hash captured on the pre-refactor encode_pgm (commit 7a457f0): LEGACY is the 0.1.x encode.
        let src = synth_png();
        let (w, h, pgm) = encode_pgm_with(&src, &EncodeOpts::LEGACY).unwrap();
        assert_eq!((w, h), (992, 744));
        assert_eq!(fnv1a(&pgm), 0x53eddccce90952c8);
    }

    #[test]
    fn default_encode_is_the_0_2_0_pick_and_pinned() {
        // Deliberate re-pin at 0.2.0: the panel pick (trial r3c2), so image-bearing items re-rev once.
        let src = synth_png();
        assert_eq!(EncodeOpts::default(), crate::bundle::trial::variants()[5]);
        let (w, h, pgm) = encode_pgm(&src).unwrap();
        assert_eq!((w, h), (992, 744));
        assert_eq!(fnv1a(&pgm), 0xb7cb2ca8d31fca84);
    }

    #[test]
    fn every_dither_emits_sixteen_levels() {
        for d in [
            Dither::None,
            Dither::FloydSteinberg,
            Dither::Bayer,
            Dither::Atkinson,
        ] {
            let mut px: Vec<u8> = (0..64 * 64)
                .map(|i| (i * 255 / (64 * 64 - 1)) as u8)
                .collect();
            dither(&mut px, 64, 64, d);
            assert!(px.iter().all(|v| v % 17 == 0), "{d:?}");
        }
    }

    #[test]
    fn probed_dims_match_real_encodes() {
        // invariant (a): the doc's w/h (header probe + output_dims) equals the served PGM's dims
        let d = vault_dir("dimsweep");
        let sizes = [
            (992, 800),
            (993, 801),
            (1985, 1601),
            (3000, 7),
            (7, 3000),
            (2000, 1000),
            (1000, 2000),
            (991, 799),
            (100, 50),
            (1, 1),
            (1240, 1001),
            (4000, 3),
            (1985, 800),
            (992, 1601),
            (2977, 2401),
        ];
        let mut md = String::new();
        for (i, (w, h)) in sizes.iter().enumerate() {
            image::GrayImage::from_fn(*w, *h, |x, y| image::Luma([((x ^ y) & 0xff) as u8]))
                .save(d.join(format!("in/s{i}.png")))
                .unwrap();
            md.push_str(&format!("![s](s{i}.png)\n\n"));
        }
        fs::write(d.join("in/n.md"), md).unwrap();
        let b = build(&[cand("in/n.md")], &d, 5);
        let item = &b.items[&item_id("in/n.md")];
        let doc: serde_json::Value = serde_json::from_str(&item.doc).unwrap();
        let blocks: Vec<_> = doc["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["kind"] == "image")
            .collect();
        assert_eq!(
            (blocks.len(), item.images.len()),
            (sizes.len(), sizes.len())
        );
        for (i, ((sw, sh), src)) in sizes.iter().zip(item.images.iter()).enumerate() {
            let pgm = encode_source(src).unwrap();
            let got = pgm_dims(&pgm);
            let want = (
                blocks[i]["w"].as_u64().unwrap() as u32,
                blocks[i]["h"].as_u64().unwrap() as u32,
            );
            assert_eq!(got, want, "{sw}x{sh}");
            assert!(got.0 <= MAX_IMG_W && got.1 <= MAX_IMG_H);
            if *sw <= MAX_IMG_W && *sh <= MAX_IMG_H {
                assert_eq!(got, (*sw, *sh), "never upscaled");
            }
        }
    }

    #[test]
    fn decode_failure_after_good_probe_drops_the_image_next_build() {
        // invariant (c): header fine, body truncated -> encode fails once, next build src null
        let d = vault_dir("decfail");
        let mut png = Vec::new();
        image::GrayImage::from_fn(300, 300, |x, y| {
            image::Luma([((x * 7919 + y * 104_729) % 251) as u8])
        })
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        fs::write(d.join("in/t.png"), &png[..png.len() / 2]).unwrap();
        fs::write(d.join("in/n.md"), "![t](t.png)\n").unwrap();
        let mut cache = crate::bundle::NoteCache::default();
        let id = item_id("in/n.md");
        let b1 = crate::bundle::build_with(&[cand("in/n.md")], &d, 5, &mut cache);
        let i1 = &b1.items[&id];
        assert!(i1.doc.contains(&format!("{id}/img/0.pgm")), "probe passes");
        assert_eq!(encode_source(&i1.images[0]), None);
        let b2 = crate::bundle::build_with(&[cand("in/n.md")], &d, 6, &mut cache);
        let i2 = &b2.items[&id];
        assert!(i2.images.is_empty() && !i2.doc.contains("img/0.pgm"));
        assert_ne!(i1.rev, i2.rev);
        // stable afterwards: the failure is already reflected
        let b3 = crate::bundle::build_with(&[cand("in/n.md")], &d, 7, &mut cache);
        assert_eq!(
            (cache.reused, b3.items[&id].rev.as_str()),
            (1, i2.rev.as_str())
        );
    }

    #[test]
    fn cover_crops_to_exact_box() {
        let src = synth_png();
        for (bw, bh) in [(500, 300), (300, 500), (2000, 1500)] {
            let o = EncodeOpts {
                box_w: bw,
                box_h: bh,
                fit: Fit::Cover,
                ..EncodeOpts::default()
            };
            let (w, h, px) = render_gray(&src, &o).unwrap();
            assert_eq!((w, h), (bw, bh));
            assert_eq!(px.len(), (bw * bh) as usize);
        }
    }
}
