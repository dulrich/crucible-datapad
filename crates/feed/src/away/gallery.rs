//! Gallery listing, encoding (both orientations, rotation, landscape crop) and the stamp cache.

use super::*;

/// At most this many gallery images are served (sorted by file name).
pub const MAX_GALLERY: usize = 48;
/// Gallery source files larger than this are skipped (mirrors the reading images' limit).
pub const MAX_GALLERY_BYTES: u64 = 25 * 1024 * 1024;
const GALLERY_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "pgm"];

/// Gallery source files in `dir`: non-recursive, regular files with an image extension
/// (case-insensitive), at most [`MAX_GALLERY_BYTES`], sorted by file name, capped at
/// [`MAX_GALLERY`]. A missing or unreadable directory is an empty list.
pub fn gallery_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| GALLERY_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        })
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_GALLERY_BYTES))
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files.truncate(MAX_GALLERY);
    files
}

/// P5 header `(w, h, pixel offset)`, whitespace- and comment-tolerant; maxval must be 255.
pub fn pgm_header(b: &[u8]) -> Option<(u32, u32, usize)> {
    feeds::pgm::header(b, feeds::pgm::Syntax::Lenient)
}

/// The PGM for orientation `o` from a source file's bytes. A P5 PGM is passed through
/// unchanged only when it is exactly the panel box (there is no PNM decoder); any other image
/// is cover-cropped to the box through the encoder, the crop window at `crop` (0..=1000, 500 =
/// centre) along the overflowing axis.
pub fn encode_for(bytes: &[u8], o: Orientation, crop: u16) -> Option<Vec<u8>> {
    let (bw, bh) = o.size();
    if bytes.starts_with(b"P5") {
        let (w, h, off) = pgm_header(bytes)?;
        let ok = (w, h) == (bw, bh) && bytes.len() == off + (w as usize) * (h as usize);
        return ok.then(|| bytes.to_vec());
    }
    let opts = EncodeOpts {
        box_w: bw,
        box_h: bh,
        fit: Fit::Cover,
        crop,
        ..EncodeOpts::default()
    };
    encode_pgm_with(bytes, &opts).map(|(_, _, pgm)| pgm)
}

/// Rotates a P5 PGM by 90 degrees (`clockwise`) or 270, re-writing the header for the swapped
/// size. `None` for anything that is not a well-formed 8-bit P5 of the exact raster length.
pub fn rotate_pgm(pgm: &[u8], clockwise: bool) -> Option<Vec<u8>> {
    let (w, h, off) = pgm_header(pgm)?;
    let (w, h) = (w as usize, h as usize);
    let raster = pgm.get(off..)?;
    if raster.len() != w * h {
        return None;
    }
    let mut out = format!("P5\n{h} {w}\n255\n").into_bytes();
    out.reserve(w * h);
    // Output is h wide, w tall: out(x, y) reads src column/row per direction.
    for y in 0..w {
        for x in 0..h {
            let (sx, sy) = if clockwise {
                (y, h - 1 - x)
            } else {
                (w - 1 - y, x)
            };
            out.push(raster[sy * w + sx]);
        }
    }
    Some(out)
}

/// The landscape PGM: the cover crop at `crop`, or, when `rotate` is `Some(90)` (clockwise) /
/// `Some(270)`, the portrait encoding turned into the landscape box (`crop` ignored). Any other
/// `rotate` value is `None`.
pub fn encode_landscape(bytes: &[u8], crop: u16, rotate: Option<u16>) -> Option<Vec<u8>> {
    match rotate {
        None => encode_for(bytes, Orientation::Landscape, crop),
        Some(d @ (90 | 270)) => {
            let p = encode_for(bytes, Orientation::Portrait, DEFAULT_CROP)?;
            rotate_pgm(&p, d == 90)
        }
        Some(_) => None,
    }
}

type Encoded = [Option<Arc<Vec<u8>>>; 2];

/// What a cached encode depends on: the file stamp, the landscape crop, which orientations are
/// usable ([`ImageMeta::usable`](crate::manifest::ImageMeta::usable), portrait then landscape)
/// and rotate.
type EncodeKey = (Stamp, u16, [bool; 2], Option<u16>);

/// Encoded gallery images kept across rebuilds, keyed by source path, invalidated when the
/// file stamp or its landscape crop / suitability changes.
#[derive(Debug, Default)]
pub struct GalleryCache {
    entries: HashMap<PathBuf, (EncodeKey, Encoded)>,
    /// Files reused / encoded by the last build.
    pub reused: usize,
    pub encoded: usize,
    /// Manifest problems logged by the last build, so an unchanged bad manifest logs once.
    manifest_warned: HashSet<String>,
}

/// The gallery entries and images for `dir`, reusing `cache` for unchanged files (the cache is
/// pruned to this build's files). A file with no image in either orientation is skipped.
pub fn build_gallery(dir: &Path, cache: &mut GalleryCache) -> (Vec<GalleryEntry>, AwayImages) {
    cache.reused = 0;
    cache.encoded = 0;
    let mut keep = HashSet::new();
    let (mut entries, mut images) = (Vec::new(), HashMap::new());
    let paths = gallery_files(dir);
    let names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let (manifest, warns) = read_manifest(dir, &names);
    let now_warned: HashSet<String> = warns.into_iter().collect();
    let mut fresh: Vec<&String> = now_warned.difference(&cache.manifest_warned).collect();
    fresh.sort();
    for w in fresh {
        eprintln!("datapad-feed: gallery {w}");
    }
    cache.manifest_warned = now_warned;
    for path in paths {
        let Some(st) = stamp(&path) else { continue };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = manifest.images.get(&name).cloned().unwrap_or_default();
        let usable = Orientation::ALL.map(|o| meta.usable(o));
        let key: EncodeKey = (st, meta.crop(), usable, meta.rotate());
        let enc = match cache.entries.get(&path) {
            Some((k, e)) if *k == key => {
                cache.reused += 1;
                e.clone()
            }
            _ => {
                cache.encoded += 1;
                let bytes = std::fs::read(&path).unwrap_or_default();
                let (crop, usable, rotate) = (key.1, key.2, key.3);
                let e: Encoded = [0, 1].map(|i| match Orientation::ALL[i] {
                    _ if !usable[i] => None,
                    o @ Orientation::Portrait => encode_for(&bytes, o, 500).map(Arc::new),
                    Orientation::Landscape => encode_landscape(&bytes, crop, rotate).map(Arc::new),
                });
                for (i, img) in e.iter().enumerate() {
                    let o = Orientation::ALL[i];
                    if img.is_none() && usable[i] {
                        eprintln!(
                            "datapad-feed: gallery {name:?}: no {} image (undecodable or a PGM of another size)",
                            o.name()
                        );
                    }
                }
                cache.entries.insert(path.clone(), (key, e.clone()));
                e
            }
        };
        keep.insert(path);
        if enc.iter().all(Option::is_none) {
            continue;
        }
        let id = item_id(&name);
        let rev = |i: usize| {
            enc[i]
                .as_ref()
                .map(|b| item_rev("", std::slice::from_ref(b)))
        };
        entries.push(GalleryEntry {
            id: id.clone(),
            portrait: rev(0),
            landscape: rev(1),
            quote: meta.compat_anchor(),
            portrait_quotiness: meta.quotiness(Orientation::Portrait),
            landscape_quotiness: meta.quotiness(Orientation::Landscape),
            portrait_regions: meta.regions(Orientation::Portrait).map(<[_]>::to_vec),
            landscape_regions: meta.regions(Orientation::Landscape).map(<[_]>::to_vec),
        });
        for (o, img) in Orientation::ALL.into_iter().zip(enc) {
            if let Some(img) = img {
                images.insert((id.clone(), o), img);
            }
        }
    }
    cache.entries.retain(|p, _| keep.contains(p));
    (entries, images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::testkit::*;
    use feeds::models::QuoteAnchor;
    use std::fs;

    /// The exporter keeps its wide acceptance set on the shared tokenizer: comments and any ASCII
    /// whitespace are accepted, and the raster length is not its check.
    #[test]
    fn pgm_header_shared_tokenizer_verdicts() {
        let cases: [(&[u8], _); 4] = [
            (b"P5\n# c\n2 1\n255\n\x01\x02", Some((2, 1, 15))),
            (b"P5 2 2 255\n\x00", Some((2, 2, 11))),
            (b"P5\x0c2 1 255\n", Some((2, 1, 11))),
            (b"P5 2 1 255#\n", None),
        ];
        for (b, want) in cases {
            assert_eq!(pgm_header(b), want, "{b:?}");
        }
    }

    #[test]
    fn gallery_listing_filter_cap_missing() {
        let d = tmp("list");
        assert!(gallery_files(&d.join("missing")).is_empty());
        for i in 0..MAX_GALLERY + 6 {
            fs::write(d.join(format!("img{i:02}.PNG")), b"x").unwrap();
        }
        fs::write(d.join("a.txt"), b"x").unwrap();
        fs::write(d.join("a.jpeg"), b"x").unwrap();
        fs::create_dir_all(d.join("sub.png")).unwrap();
        let f = gallery_files(&d);
        assert_eq!(f.len(), MAX_GALLERY);
        assert_eq!(f[0].file_name().unwrap(), "a.jpeg");
        assert_eq!(f[1].file_name().unwrap(), "img00.PNG");
        assert!(f.iter().all(|p| p.is_file()));
    }

    #[test]
    fn pgm_passthrough_and_cache() {
        let d = tmp("pgm");
        let sheet = pgm(1072, 1448);
        fs::write(d.join("sheet.pgm"), &sheet).unwrap();
        fs::write(d.join("small.pgm"), pgm(4, 4)).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::new_luma8(40, 20)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        fs::write(d.join("photo.png"), &png).unwrap();
        assess_all(&d, &["sheet.pgm", "small.pgm", "photo.png"]);
        let mut cache = GalleryCache::default();
        let (entries, images) = build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 3);
        assert_eq!(entries.len(), 2, "wrong-size PGM skipped entirely");
        let sheet_e = entries
            .iter()
            .find(|e| e.id == item_id("sheet.pgm"))
            .unwrap();
        assert!(sheet_e.portrait.is_some() && sheet_e.landscape.is_none());
        let got = images
            .get(&(sheet_e.id.clone(), Orientation::Portrait))
            .unwrap();
        assert_eq!(
            got.as_slice(),
            sheet.as_slice(),
            "byte-identical passthrough"
        );
        let photo = entries
            .iter()
            .find(|e| e.id == item_id("photo.png"))
            .unwrap();
        for o in Orientation::ALL {
            let b = images.get(&(photo.id.clone(), o)).unwrap();
            let (w, h, off) = pgm_header(b).unwrap();
            assert_eq!((w, h), o.size());
            assert_eq!(b.len(), off + (w * h) as usize);
        }
        let _ = build_gallery(&d, &mut cache);
        assert_eq!(
            (cache.reused, cache.encoded),
            (3, 0),
            "unchanged files not re-encoded"
        );
    }

    #[test]
    fn manifest_sets_anchors_and_bad_parts_are_ignored() {
        let d = tmp("manifest");
        fs::write(d.join("a.pgm"), pgm(1072, 1448)).unwrap();
        fs::write(d.join("b.pgm"), pgm(1072, 1448)).unwrap();
        // missing manifest: silent, no anchors
        let (e, _) = build_gallery(&d, &mut GalleryCache::default());
        assert!(e.iter().all(|e| e.quote.is_none()));
        let files = ["a.pgm".to_string(), "b.pgm".to_string()];
        let (m, w) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && w.is_empty());
        fs::write(
            d.join(GALLERY_MANIFEST),
            r#"{"a.pgm":{"quote":"bottom"},"b.pgm":{"quote":"sideways"},"gone.png":{"quote":"top"}}"#,
        )
        .unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert_eq!(
            m.images["a.pgm"].regions(Orientation::Portrait),
            Some(&[crate::manifest::BOTTOM_BAND][..])
        );
        assert_eq!(m.images["b.pgm"], crate::manifest::ImageMeta::default());
        assert_eq!(warns.len(), 2, "{warns:?}");
        let mut cache = GalleryCache::default();
        let (e, _) = build_gallery(&d, &mut cache);
        let by = |n: &str| e.iter().find(|e| e.id == item_id(n)).cloned();
        let a = by("a.pgm").unwrap();
        assert_eq!(a.quote, None, "bottom is not off on the wire");
        assert_eq!(
            a.regions(Orientation::Landscape),
            Some(&[crate::manifest::BOTTOM_BAND][..])
        );
        assert!(by("b.pgm").is_none(), "b unassessed: not served");
        assert_eq!(cache.manifest_warned.len(), 2);
        // unparsable and oversized manifests are ignored whole
        fs::write(d.join(GALLERY_MANIFEST), "{nope").unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && warns.len() == 1);
        fs::write(
            d.join(GALLERY_MANIFEST),
            vec![b' '; crate::manifest::MAX_MANIFEST_BYTES as usize + 1],
        )
        .unwrap();
        let (m, warns) = read_manifest(&d, &files);
        assert!(m.images.is_empty() && warns.len() == 1);
        // .json is not a gallery image
        assert!(gallery_files(&d)
            .iter()
            .all(|p| p.extension().unwrap() == "pgm"));
    }

    fn gradient_png(w: u32, h: u32) -> Vec<u8> {
        let img =
            image::GrayImage::from_fn(w, h, |x, y| image::Luma([((x * 7 + y * 3) % 256) as u8]));
        let mut png = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn landscape_crop_positions_and_centre_is_today() {
        let src = gradient_png(60, 120);
        let l = Orientation::Landscape;
        let centre = encode_for(&src, l, 500).unwrap();
        let today = encode_pgm_with(
            &src,
            &EncodeOpts {
                box_w: 1448,
                box_h: 1072,
                fit: Fit::Cover,
                ..EncodeOpts::default()
            },
        )
        .unwrap()
        .2;
        assert_eq!(centre, today);
        let (top, bottom) = (
            encode_for(&src, l, 0).unwrap(),
            encode_for(&src, l, 1000).unwrap(),
        );
        assert!(top != centre && bottom != centre && top != bottom);
        assert_eq!(top.len(), centre.len());
    }

    #[test]
    fn manifest_v2_drives_landscape_and_wire() {
        let d = tmp("v2");
        fs::write(d.join("a.png"), gradient_png(60, 120)).unwrap();
        fs::write(d.join("b.png"), gradient_png(60, 120)).unwrap();
        let mut cache = GalleryCache::default();
        assess_all(&d, &["a.png", "b.png"]);
        let (_, before) = build_gallery(&d, &mut cache);
        let ida = item_id("a.png");
        let manifest = |crop: u16| {
            format!(
                r#"{{"version":2,"images":{{
                "a.png":{{"portrait":{{"regions":[]}},"landscape":{{"crop":{crop},"regions":[]}}}},
                "b.png":{{"portrait":{{"quotiness":"high","regions":[]}},"landscape":{{"ok":false,"quotiness":"low"}}}}}}}}"#
            )
        };
        fs::write(d.join(GALLERY_MANIFEST), manifest(500)).unwrap();
        let (e, imgs) = build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 1, "only b (ok changed) re-encodes");
        let by = |n: &str| e.iter().find(|x| x.id == item_id(n)).unwrap().clone();
        let (a, b) = (by("a.png"), by("b.png"));
        assert_eq!(
            a.quote,
            Some(QuoteAnchor::Off),
            "both orientations no-quote"
        );
        assert_eq!(b.quote, None, "landscape unassessed");
        assert_eq!(b.portrait_quotiness, Some(feeds::models::Quotiness::High));
        assert_eq!(b.landscape_quotiness, Some(feeds::models::Quotiness::Low));
        assert!(b.landscape.is_none() && b.portrait.is_some());
        assert!(!imgs.contains_key(&(b.id.clone(), Orientation::Landscape)));
        assert_eq!(
            imgs[&(ida.clone(), Orientation::Landscape)],
            before[&(ida.clone(), Orientation::Landscape)],
            "crop 500 is the default-crop bytes"
        );
        fs::write(d.join(GALLERY_MANIFEST), manifest(0)).unwrap();
        let (e2, imgs2) = build_gallery(&d, &mut cache);
        assert_eq!(
            (cache.encoded, cache.reused),
            (1, 1),
            "crop-only change re-encodes a"
        );
        assert_ne!(
            imgs2[&(ida.clone(), Orientation::Landscape)],
            imgs[&(ida.clone(), Orientation::Landscape)]
        );
        assert_eq!(
            imgs2[&(ida.clone(), Orientation::Portrait)],
            imgs[&(ida, Orientation::Portrait)]
        );
        assert_ne!(
            e2.iter().find(|x| x.id == a.id).unwrap().landscape,
            a.landscape
        );
    }

    fn pgm_of(w: usize, h: usize, px: &[u8]) -> Vec<u8> {
        let mut v = format!("P5\n{w} {h}\n255\n").into_bytes();
        v.extend_from_slice(px);
        v
    }

    #[test]
    fn rotate_pgm_turns_both_ways_and_round_trips() {
        // 2 wide x 3 tall:  1 2 / 3 4 / 5 6
        let src = pgm_of(2, 3, &[1, 2, 3, 4, 5, 6]);
        let cw = rotate_pgm(&src, true).unwrap();
        assert_eq!(cw, pgm_of(3, 2, &[5, 3, 1, 6, 4, 2]));
        let ccw = rotate_pgm(&src, false).unwrap();
        assert_eq!(ccw, pgm_of(3, 2, &[2, 4, 6, 1, 3, 5]));
        assert_eq!(rotate_pgm(&cw, false).unwrap(), src);
        assert_eq!(rotate_pgm(&ccw, true).unwrap(), src);
        assert!(rotate_pgm(b"P5\n2 3\n255\n\x01", true).is_none());
        assert!(rotate_pgm(b"junk", true).is_none());
    }

    #[test]
    fn landscape_rotate_is_the_portrait_frame_turned_and_changes_the_rev() {
        let src = gradient_png(60, 120);
        let portrait = encode_for(&src, Orientation::Portrait, 500).unwrap();
        let cw = encode_landscape(&src, 0, Some(90)).unwrap();
        let ccw = encode_landscape(&src, 1000, Some(270)).unwrap();
        assert_eq!(cw, rotate_pgm(&portrait, true).unwrap());
        assert_eq!(ccw, rotate_pgm(&portrait, false).unwrap());
        assert_eq!(pgm_header(&cw).map(|(w, h, _)| (w, h)), Some((1448, 1072)));
        assert_eq!(
            encode_landscape(&src, 0, None),
            encode_for(&src, Orientation::Landscape, 0),
            "absent rotate is the crop"
        );
        assert!(encode_landscape(&src, 0, Some(45)).is_none());

        let d = tmp("rotate");
        fs::write(d.join("a.png"), &src).unwrap();
        let rev_with = |rot: &str| {
            let m = format!(
                r#"{{"version":2,"images":{{"a.png":{{"landscape":{{"crop":0,"regions":[]{rot}}}}}}}}}"#
            );
            fs::write(d.join(GALLERY_MANIFEST), m).unwrap();
            let (e, imgs) = build_gallery(&d, &mut GalleryCache::default());
            let img = imgs[&(item_id("a.png"), Orientation::Landscape)].clone();
            (e[0].landscape.clone().unwrap(), img)
        };
        let (r0, i0) = rev_with("");
        let (r90, i90) = rev_with(r#","rotate":90"#);
        let (r270, i270) = rev_with(r#","rotate":270"#);
        assert!(
            r0 != r90 && r0 != r270 && r90 != r270,
            "three distinct revs"
        );
        assert_eq!(*i90, cw, "crop ignored when rotated");
        assert_eq!(*i270, rotate_pgm(&portrait, false).unwrap());
        assert_eq!(*i0, encode_for(&src, Orientation::Landscape, 0).unwrap());
        // changing only rotate re-encodes through the cache
        let mut cache = GalleryCache::default();
        build_gallery(&d, &mut cache);
        fs::write(
            d.join(GALLERY_MANIFEST),
            r#"{"version":2,"images":{"a.png":{"landscape":{"crop":0,"regions":[]}}}}"#,
        )
        .unwrap();
        build_gallery(&d, &mut cache);
        assert_eq!(cache.encoded, 1, "rotate change re-encodes");
        build_gallery(&d, &mut cache);
        assert_eq!((cache.encoded, cache.reused), (0, 1));
        let _ = fs::remove_dir_all(&d);
    }
}
