//! The gallery manifest `<gallery_dir>/gallery.json`: per-image quote regions, quotiness and
//! landscape suitability / crop. v2 is
//! `{"version": 2, "images": {"<file>": {"quotiness", "portrait": {"regions"},
//! "landscape": {"ok", "crop", "regions"}}}}`, every field optional; a document without
//! `"version": 2` is v1 (`{"<file>": {"quote": "top|centre|bottom|off"}}`) and migrates in
//! memory. Parsing is lenient: a bad part is dropped alone with a warning.

use feeds::models::{Orientation, QuoteAnchor, Quotiness, Region};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// File name of the manifest inside the gallery directory (not a gallery image).
pub const GALLERY_MANIFEST: &str = "gallery.json";
/// The manifest is ignored (with a warning) when larger than this.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// Landscape crop position when absent: centre (today's cover crop).
pub const DEFAULT_CROP: u16 = 500;

/// v1 `top` migrates to this band (centre = today's `hi/8` placement).
pub const TOP_BAND: Region = Region {
    x0: 0,
    y0: 0,
    x1: 1000,
    y1: 250,
    weight: 1,
};
/// v1 `bottom` migrates to this band (centre = today's `hi*7/8` placement).
pub const BOTTOM_BAND: Region = Region {
    x0: 0,
    y0: 750,
    x1: 1000,
    y1: 1000,
    weight: 1,
};

/// A parsed manifest (always v2 in memory).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub version: u32,
    pub images: BTreeMap<String, ImageMeta>,
}

/// One image's annotations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImageMeta {
    /// Parsed fallback only (0.4.0 saves): applies to an orientation without its own value and is
    /// never serialized (see [`to_json`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quotiness: Option<Quotiness>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portrait: Option<PortraitMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landscape: Option<LandscapeMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PortraitMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quotiness: Option<Quotiness>,
    /// `None` = unassessed, `Some(empty)` = no-quote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regions: Option<Vec<Region>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LandscapeMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quotiness: Option<Quotiness>,
    /// `90` (clockwise) or `270`: serve the portrait frame rotated instead of the crop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotate: Option<u16>,
    /// `Some(false)` = unsuitable: no landscape image is served. Absent = ok.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// Cover-crop position 0..=1000 along the overflowing axis; absent = [`DEFAULT_CROP`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<u16>,
    /// `None` = unassessed, `Some(empty)` = no-quote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regions: Option<Vec<Region>>,
}

impl ImageMeta {
    /// Regions for `o`: `None` = unassessed, empty = no-quote.
    pub fn regions(&self, o: Orientation) -> Option<&[Region]> {
        match o {
            Orientation::Portrait => self.portrait.as_ref()?.regions.as_deref(),
            Orientation::Landscape => self.landscape.as_ref()?.regions.as_deref(),
        }
    }

    /// False only when landscape is explicitly marked unsuitable.
    pub fn landscape_ok(&self) -> bool {
        self.landscape.as_ref().and_then(|l| l.ok) != Some(false)
    }

    /// Whether `o` is served: only an assessed orientation (regions or no-quote) is used, and
    /// landscape also needs not to be marked unsuitable. Unassessed = not used in that mode.
    pub fn usable(&self, o: Orientation) -> bool {
        self.regions(o).is_some() && (o == Orientation::Portrait || self.landscape_ok())
    }

    /// Quotiness for `o`: the orientation's own value, else the top-level fallback.
    pub fn quotiness(&self, o: Orientation) -> Option<Quotiness> {
        let own = match o {
            Orientation::Portrait => self.portrait.as_ref().and_then(|p| p.quotiness),
            Orientation::Landscape => self.landscape.as_ref().and_then(|l| l.quotiness),
        };
        own.or(self.quotiness)
    }

    /// The landscape rotation (`90` cw or `270` ccw), if set.
    pub fn rotate(&self) -> Option<u16> {
        self.landscape.as_ref().and_then(|l| l.rotate)
    }

    /// Folds the top-level fallback quotiness into each orientation lacking its own and drops it.
    fn fold_quotiness(&mut self) {
        let Some(q) = self.quotiness.take() else {
            return;
        };
        let p = self.portrait.get_or_insert_with(Default::default);
        p.quotiness.get_or_insert(q);
        let l = self.landscape.get_or_insert_with(Default::default);
        l.quotiness.get_or_insert(q);
    }

    /// The landscape crop position (0..=1000).
    pub fn crop(&self) -> u16 {
        self.landscape
            .as_ref()
            .and_then(|l| l.crop)
            .unwrap_or(DEFAULT_CROP)
    }

    /// The 0.3.x wire anchor: `Off` iff both orientations are no-quote.
    pub fn compat_anchor(&self) -> Option<QuoteAnchor> {
        let none = |o| self.regions(o).is_some_and(<[Region]>::is_empty);
        (none(Orientation::Portrait) && none(Orientation::Landscape)).then_some(QuoteAnchor::Off)
    }

    fn set_regions(&mut self, o: Orientation, r: Vec<Region>) {
        match o {
            Orientation::Portrait => {
                self.portrait.get_or_insert_with(Default::default).regions = Some(r)
            }
            Orientation::Landscape => {
                self.landscape.get_or_insert_with(Default::default).regions = Some(r)
            }
        }
    }
}

/// The manifest as v2 JSON: pretty, stable key order, absent fields omitted.
pub fn to_json(m: &Manifest) -> String {
    let mut m = Manifest {
        version: 2,
        images: m.images.clone(),
    };
    for meta in m.images.values_mut() {
        meta.fold_quotiness();
    }
    let mut s = serde_json::to_string_pretty(&m).unwrap_or_default();
    s.push('\n');
    s
}

/// Parses manifest bytes (v1 or v2) into a v2 [`Manifest`] plus one message per problem.
/// `files`, when given, are the gallery file names; entries for other names are dropped with a
/// warning. An unparsable document is empty with one message; a bad part is dropped alone.
pub fn parse_manifest(bytes: &[u8], files: Option<&[String]>) -> (Manifest, Vec<String>) {
    let mut m = Manifest {
        version: 2,
        ..Manifest::default()
    };
    let doc: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => return (m, vec![format!("{GALLERY_MANIFEST}: unparsable: {e}")]),
    };
    let Some(map) = doc.as_object() else {
        return (m, vec![format!("{GALLERY_MANIFEST}: not a JSON object")]);
    };
    let mut warns = Vec::new();
    let v2 = map.get("version").and_then(Value::as_u64) == Some(2);
    let entries = if v2 {
        match map.get("images") {
            None => return (m, warns),
            Some(Value::Object(i)) => i,
            Some(_) => {
                return (
                    m,
                    vec![format!("{GALLERY_MANIFEST}: \"images\" is not an object")],
                )
            }
        }
    } else {
        map
    };
    for (name, v) in entries {
        if files.is_some_and(|f| !f.contains(name)) {
            warns.push(format!(
                "{GALLERY_MANIFEST}: {name:?} is not a gallery file"
            ));
            continue;
        }
        let meta = if v2 {
            parse_v2_entry(name, v, &mut warns)
        } else {
            parse_v1_entry(name, v, &mut warns)
        };
        m.images.insert(name.clone(), meta);
    }
    (m, warns)
}

fn parse_v1_entry(name: &str, v: &Value, warns: &mut Vec<String>) -> ImageMeta {
    let mut meta = ImageMeta::default();
    let Some(q) = v.get("quote") else {
        return meta;
    };
    let band = match serde_json::from_value::<QuoteAnchor>(q.clone()) {
        Ok(QuoteAnchor::Centre) => return meta,
        Ok(QuoteAnchor::Off) => Vec::new(),
        Ok(QuoteAnchor::Top) => vec![TOP_BAND],
        Ok(QuoteAnchor::Bottom) => vec![BOTTOM_BAND],
        Err(_) => {
            warns.push(format!(
                "{GALLERY_MANIFEST}: {name:?}: invalid quote anchor {q} (top|centre|bottom|off)"
            ));
            return meta;
        }
    };
    for o in Orientation::ALL {
        meta.set_regions(o, band.clone());
    }
    meta
}

fn parse_regions(
    name: &str,
    o: Orientation,
    v: &Value,
    warns: &mut Vec<String>,
) -> Option<Vec<Region>> {
    let Some(list) = v.as_array() else {
        warns.push(format!(
            "{GALLERY_MANIFEST}: {name:?}: {} regions is not a list",
            o.name()
        ));
        return None;
    };
    let mut out = Vec::new();
    for r in list {
        match serde_json::from_value::<Region>(r.clone()) {
            Ok(reg) if reg.valid() => out.push(reg),
            _ => warns.push(format!(
                "{GALLERY_MANIFEST}: {name:?}: invalid {} region {r} dropped",
                o.name()
            )),
        }
    }
    Some(out)
}

fn parse_quotiness(name: &str, v: &Value, warns: &mut Vec<String>) -> Option<Quotiness> {
    let q = v.get("quotiness")?;
    match serde_json::from_value::<Quotiness>(q.clone()) {
        Ok(q) => Some(q),
        Err(_) => {
            warns.push(format!(
                "{GALLERY_MANIFEST}: {name:?}: invalid quotiness {q} (low|normal|high)"
            ));
            None
        }
    }
}

fn parse_v2_entry(name: &str, v: &Value, warns: &mut Vec<String>) -> ImageMeta {
    let mut meta = ImageMeta {
        quotiness: parse_quotiness(name, v, warns),
        ..ImageMeta::default()
    };
    if let Some(p) = v.get("portrait") {
        let regions = p
            .get("regions")
            .and_then(|r| parse_regions(name, Orientation::Portrait, r, warns));
        meta.portrait = Some(PortraitMeta {
            quotiness: parse_quotiness(name, p, warns),
            regions,
        });
    }
    if let Some(l) = v.get("landscape") {
        let mut lm = LandscapeMeta {
            quotiness: parse_quotiness(name, l, warns),
            ..LandscapeMeta::default()
        };
        if let Some(r) = l.get("rotate") {
            match r.as_u64() {
                Some(d @ (90 | 270)) => lm.rotate = Some(d as u16),
                _ => warns.push(format!(
                    "{GALLERY_MANIFEST}: {name:?}: invalid landscape rotate {r} (90|270) dropped"
                )),
            }
        }
        if let Some(ok) = l.get("ok") {
            match ok.as_bool() {
                Some(b) => lm.ok = Some(b),
                None => warns.push(format!(
                    "{GALLERY_MANIFEST}: {name:?}: invalid landscape ok {ok}"
                )),
            }
        }
        if let Some(c) = l.get("crop") {
            match c.as_f64() {
                Some(f) => {
                    let clamped = f.round().clamp(0.0, 1000.0);
                    if clamped != f {
                        warns.push(format!(
                            "{GALLERY_MANIFEST}: {name:?}: landscape crop {c} clamped to {clamped}"
                        ));
                    }
                    lm.crop = Some(clamped as u16);
                }
                None => warns.push(format!(
                    "{GALLERY_MANIFEST}: {name:?}: invalid landscape crop {c}"
                )),
            }
        }
        lm.regions = l
            .get("regions")
            .and_then(|r| parse_regions(name, Orientation::Landscape, r, warns));
        meta.landscape = Some(lm);
    }
    meta
}

/// Reads `<dir>/gallery.json` through [`parse_manifest`]. A missing manifest is silent and
/// empty; an unreadable or oversized one is empty with a message.
pub fn read_manifest(dir: &Path, files: &[String]) -> (Manifest, Vec<String>) {
    let empty = Manifest {
        version: 2,
        ..Manifest::default()
    };
    let Ok(f) = std::fs::File::open(dir.join(GALLERY_MANIFEST)) else {
        return (empty, Vec::new());
    };
    let mut raw = Vec::new();
    if let Err(e) = f.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut raw) {
        return (empty, vec![format!("{GALLERY_MANIFEST}: unreadable: {e}")]);
    }
    if raw.len() as u64 > MAX_MANIFEST_BYTES {
        let m = format!("{GALLERY_MANIFEST}: over {MAX_MANIFEST_BYTES} bytes, ignored");
        return (empty, vec![m]);
    }
    parse_manifest(&raw, Some(files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<String> {
        vec!["a.jpg".into(), "b.jpg".into()]
    }

    #[test]
    fn v1_migrates_each_anchor() {
        for (q, want) in [
            ("off", Some(Vec::new())),
            ("top", Some(vec![TOP_BAND])),
            ("bottom", Some(vec![BOTTOM_BAND])),
            ("centre", None),
        ] {
            let doc = format!(r#"{{"a.jpg":{{"quote":"{q}"}}}}"#);
            let (m, w) = parse_manifest(doc.as_bytes(), Some(&files()));
            assert!(w.is_empty(), "{w:?}");
            let e = &m.images["a.jpg"];
            for o in Orientation::ALL {
                assert_eq!(e.regions(o).map(<[Region]>::to_vec), want, "{q} {o:?}");
            }
            assert_eq!(e.compat_anchor(), (q == "off").then_some(QuoteAnchor::Off));
            assert!(e.landscape_ok() && e.crop() == 500);
        }
        // band centres are today's hi/8 and hi*7/8 placements
        assert_eq!(u32::from(TOP_BAND.y0 + TOP_BAND.y1) * 1448 / 2000, 1448 / 8);
        assert_eq!(
            u32::from(BOTTOM_BAND.y0 + BOTTOM_BAND.y1) * 1448 / 2000,
            1448 * 7 / 8
        );
    }

    #[test]
    fn v2_round_trips_through_to_json() {
        let mut m = Manifest::default();
        m.images.insert(
            "b.jpg".into(),
            ImageMeta {
                quotiness: None,
                portrait: Some(PortraitMeta {
                    quotiness: Some(Quotiness::Low),
                    regions: Some(vec![Region {
                        x0: 10,
                        y0: 20,
                        x1: 300,
                        y1: 400,
                        weight: 3,
                    }]),
                }),
                landscape: Some(LandscapeMeta {
                    quotiness: Some(Quotiness::High),
                    rotate: Some(270),
                    ok: Some(true),
                    crop: Some(0),
                    regions: Some(Vec::new()),
                }),
            },
        );
        m.images.insert("a.jpg".into(), ImageMeta::default());
        let j = to_json(&m);
        assert!(j.find("\"a.jpg\"").unwrap() < j.find("\"b.jpg\"").unwrap());
        let (back, w) = parse_manifest(j.as_bytes(), Some(&files()));
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(back.images, m.images);
        assert_eq!(back.version, 2);
        assert_eq!(to_json(&back), j, "stable");
    }

    #[test]
    fn bad_parts_dropped_alone_and_crop_clamped() {
        let doc = r#"{"version":2,"images":{
            "a.jpg":{"quotiness":"meh","portrait":{"regions":[{"x0":5,"y0":0,"x1":5,"y1":9},{"x0":0,"y0":0,"x1":9,"y1":9}]},
                     "landscape":{"crop":1500,"ok":false}},
            "b.jpg":{"landscape":{"crop":-3}},
            "gone.jpg":{}}}"#;
        let (m, w) = parse_manifest(doc.as_bytes(), Some(&files()));
        assert_eq!(w.len(), 5, "{w:?}");
        let a = &m.images["a.jpg"];
        assert_eq!(a.quotiness, None);
        assert_eq!(a.regions(Orientation::Portrait).unwrap().len(), 1);
        assert_eq!(a.regions(Orientation::Landscape), None);
        assert_eq!((a.crop(), a.landscape_ok()), (1000, false));
        assert_eq!(m.images["b.jpg"].crop(), 0);
        assert!(!m.images.contains_key("gone.jpg"));
        assert_eq!(a.compat_anchor(), None);
    }

    #[test]
    fn quotiness_fallback_override_and_fold() {
        let doc = r#"{"version":2,"images":{
            "a.jpg":{"quotiness":"high"},
            "b.jpg":{"quotiness":"high","portrait":{"quotiness":"low"},"landscape":{"quotiness":"normal"}}}}"#;
        let (m, w) = parse_manifest(doc.as_bytes(), Some(&files()));
        assert!(w.is_empty(), "{w:?}");
        let a = &m.images["a.jpg"];
        for o in Orientation::ALL {
            assert_eq!(a.quotiness(o), Some(Quotiness::High));
        }
        let b = &m.images["b.jpg"];
        assert_eq!(b.quotiness(Orientation::Portrait), Some(Quotiness::Low));
        assert_eq!(b.quotiness(Orientation::Landscape), Some(Quotiness::Normal));
        let j = to_json(&m);
        let v: Value = serde_json::from_str(&j).unwrap();
        for n in ["a.jpg", "b.jpg"] {
            assert!(v["images"][n].get("quotiness").is_none(), "{j}");
        }
        let (back, w) = parse_manifest(j.as_bytes(), Some(&files()));
        assert!(w.is_empty(), "{w:?}");
        for n in ["a.jpg", "b.jpg"] {
            for o in Orientation::ALL {
                assert_eq!(back.images[n].quotiness(o), m.images[n].quotiness(o));
            }
            assert_eq!(back.images[n].quotiness, None);
        }
    }

    #[test]
    fn only_assessed_orientations_are_usable() {
        let doc = r#"{"version":2,"images":{
            "a.jpg":{"portrait":{"regions":[]},"landscape":{"crop":0,"rotate":90}},
            "b.jpg":{"landscape":{"ok":false,"regions":[]}},
            "c.jpg":{"landscape":{"ok":true,"regions":[{"x0":0,"y0":0,"x1":500,"y1":500}]}}}}"#;
        let all: Vec<String> = ["a.jpg", "b.jpg", "c.jpg"].map(String::from).to_vec();
        let (m, w) = parse_manifest(doc.as_bytes(), Some(&all));
        assert!(w.is_empty(), "{w:?}");
        let u = |n: &str| {
            Orientation::ALL.map(|o| m.images.get(n).cloned().unwrap_or_default().usable(o))
        };
        assert_eq!(
            u("a.jpg"),
            [true, false],
            "a fit without regions is unassessed"
        );
        assert_eq!(u("b.jpg"), [false, false], "not ok wins over assessed");
        assert_eq!(u("c.jpg"), [false, true]);
        assert_eq!(u("unlisted.jpg"), [false, false]);
    }

    #[test]
    fn rotate_parses_90_270_and_drops_others() {
        let doc = r#"{"version":2,"images":{
            "a.jpg":{"landscape":{"rotate":90}},
            "b.jpg":{"landscape":{"rotate":45}}}}"#;
        let (m, w) = parse_manifest(doc.as_bytes(), Some(&files()));
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(m.images["a.jpg"].rotate(), Some(90));
        assert_eq!(m.images["b.jpg"].rotate(), None);
        let (m, w) = parse_manifest(
            br#"{"version":2,"images":{"a.jpg":{"landscape":{"rotate":270}}}}"#,
            Some(&files()),
        );
        assert!(w.is_empty());
        assert_eq!(m.images["a.jpg"].rotate(), Some(270));
    }
}
