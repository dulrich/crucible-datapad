use super::valid_item_id;
use serde::{Deserialize, Serialize};

// ---- away assets (exporter `/away/*`) ----
//
// One wire contract: the exporter serializes [`AwayIndex`], the device deserializes it and
// fetches `/away/<away_image_src(id, orientation)>` for each orientation whose rev is set.

pub use screen::Orientation;

/// The away image route id `<id>/<portrait|landscape>.pgm`.
pub fn away_image_src(id: &str, o: Orientation) -> String {
    format!("{id}/{}.pgm", o.name())
}

/// `<id>/<portrait|landscape>.pgm` -> `(id, orientation)`: exactly two segments, a valid id,
/// a known orientation. Anything else (traversal, unknown orientation) is `None`.
pub fn parse_away_src(src: &str) -> Option<(&str, Orientation)> {
    let (id, file) = src.split_once('/')?;
    if !valid_item_id(id) {
        return None;
    }
    Some((id, Orientation::parse(file.strip_suffix(".pgm")?)?))
}

/// One gallery image. Each orientation carries its own rev (hex hash of that PGM's bytes);
/// `None` means the exporter has no image for that orientation (e.g. a portrait-only PGM
/// sheet), so the device must not request it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portrait: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape: Option<String>,
    /// The 0.3.x compatibility field: where an old device places the quote (`None` = centre).
    /// A 0.4 exporter sends `Some(Off)` only when both orientations are no-quote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<QuoteAnchor>,
    /// How strongly this image is preferred under a quote in portrait; `None` = unassessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portrait_quotiness: Option<Quotiness>,
    /// As [`GalleryEntry::portrait_quotiness`], for landscape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape_quotiness: Option<Quotiness>,
    /// Quote regions in portrait frame coordinates. `None` = unassessed (the device uses the
    /// implicit centre region), `Some(empty)` = no-quote, otherwise those regions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portrait_regions: Option<Vec<Region>>,
    /// As [`GalleryEntry::portrait_regions`], in landscape frame coordinates (after the crop).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape_regions: Option<Vec<Region>>,
}

/// Where the away screen places its quote over a gallery image. `None` on the entry = `Centre`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuoteAnchor {
    Top,
    Centre,
    Bottom,
    /// No quote on this image.
    Off,
}

/// A quote region: a box in 0..=1000 frame coordinates of that orientation's panel box, with a
/// selection weight 1..=3 (absent = 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
    #[serde(default = "one")]
    pub weight: u8,
}

fn one() -> u8 {
    1
}

impl Region {
    /// `x0 < x1 <= 1000`, `y0 < y1 <= 1000`, `1 <= weight <= 3`.
    pub fn valid(&self) -> bool {
        self.x0 < self.x1
            && self.x1 <= 1000
            && self.y0 < self.y1
            && self.y1 <= 1000
            && (1..=3).contains(&self.weight)
    }
}

/// How well an image suits a quote over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quotiness {
    Low,
    Normal,
    High,
}

impl GalleryEntry {
    /// Quotiness for orientation `o`; `None` = unassessed (normal).
    pub fn quotiness(&self, o: Orientation) -> Option<Quotiness> {
        match o {
            Orientation::Portrait => self.portrait_quotiness,
            Orientation::Landscape => self.landscape_quotiness,
        }
    }

    /// The rev for `o`, if that orientation exists.
    pub fn rev(&self, o: Orientation) -> Option<&str> {
        match o {
            Orientation::Portrait => self.portrait.as_deref(),
            Orientation::Landscape => self.landscape.as_deref(),
        }
    }

    /// The quote regions for `o` (`None` = unassessed, empty = no-quote).
    pub fn regions(&self, o: Orientation) -> Option<&[Region]> {
        match o {
            Orientation::Portrait => self.portrait_regions.as_deref(),
            Orientation::Landscape => self.landscape_regions.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub who: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The quote set (dataset) id; a 0.18 exporter sends none, which means [`SET_321_QUOTES`].
    #[serde(default = "default_set")]
    pub set: String,
}

/// The 3-2-1 "quotes" set id (the only source before quote sets).
pub const SET_321_QUOTES: &str = "321-quotes";
/// The 3-2-1 "ideas" set id.
pub const SET_321_IDEAS: &str = "321-ideas";
/// The 3-2-1 "questions" set id.
pub const SET_321_QUESTIONS: &str = "321-questions";

fn default_set() -> String {
    SET_321_QUOTES.to_string()
}

impl Default for Quote {
    fn default() -> Quote {
        Quote {
            text: String::new(),
            who: String::new(),
            source: None,
            set: default_set(),
        }
    }
}

/// One published quote set: its id, a display label and the number of quotes served for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteSet {
    pub id: String,
    pub label: String,
    pub count: u32,
}

/// `GET /away/index.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayIndex {
    #[serde(default)]
    pub gallery: Vec<GalleryEntry>,
    #[serde(default)]
    pub quotes: Vec<Quote>,
    /// Every non-empty set, in a stable order; a 0.18 exporter sends none.
    #[serde(default)]
    pub sets: Vec<QuoteSet>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_src_round_trip_and_rejection() {
        for o in Orientation::ALL {
            let s = away_image_src("ab12", o);
            assert_eq!(parse_away_src(&s), Some(("ab12", o)));
        }
        for bad in [
            "ab12/square.pgm",
            "ab12/portrait.png",
            "ab12/portrait",
            "../portrait.pgm",
            "ab12/../portrait.pgm",
            "ab12/x/portrait.pgm",
            "/portrait.pgm",
            "a b/portrait.pgm",
            "ab12",
        ] {
            assert_eq!(parse_away_src(bad), None, "{bad}");
        }
        let idx = AwayIndex {
            gallery: vec![GalleryEntry {
                id: "ab12".into(),
                portrait: Some("01".into()),
                landscape: None,
                ..GalleryEntry::default()
            }],
            quotes: vec![Quote {
                text: "t".into(),
                who: "w".into(),
                source: None,
                set: SET_321_QUOTES.into(),
            }],
            sets: vec![QuoteSet {
                id: SET_321_QUOTES.into(),
                label: "3-2-1 quotes".into(),
                count: 1,
            }],
        };
        let j = serde_json::to_string(&idx).unwrap();
        assert_eq!(
            j,
            r#"{"gallery":[{"id":"ab12","portrait":"01"}],"quotes":[{"text":"t","who":"w","set":"321-quotes"}],"sets":[{"id":"321-quotes","label":"3-2-1 quotes","count":1}]}"#
        );
        assert_eq!(serde_json::from_str::<AwayIndex>(&j).unwrap(), idx);
        assert_eq!(idx.gallery[0].rev(Orientation::Landscape), None);
    }

    #[test]
    fn index_without_sets_parses_as_321_quotes() {
        let old: AwayIndex =
            serde_json::from_str(r#"{"gallery":[],"quotes":[{"text":"t","who":"w"}]}"#).unwrap();
        assert_eq!(old.quotes[0].set, SET_321_QUOTES);
        assert!(old.sets.is_empty());
        assert_eq!(Quote::default().set, SET_321_QUOTES);
    }

    #[test]
    fn gallery_quote_anchor_round_trip_and_old_entry() {
        for (a, w) in [
            (QuoteAnchor::Top, "top"),
            (QuoteAnchor::Centre, "centre"),
            (QuoteAnchor::Bottom, "bottom"),
            (QuoteAnchor::Off, "off"),
        ] {
            let e = GalleryEntry {
                id: "ab12".into(),
                quote: Some(a),
                ..GalleryEntry::default()
            };
            let j = serde_json::to_string(&e).unwrap();
            assert_eq!(j, format!(r#"{{"id":"ab12","quote":"{w}"}}"#));
            assert_eq!(serde_json::from_str::<GalleryEntry>(&j).unwrap(), e);
        }
        let old: GalleryEntry = serde_json::from_str(r#"{"id":"ab12","portrait":"01"}"#).unwrap();
        assert_eq!(old.quote, None, "an entry without the field means centre");
    }

    #[test]
    fn gallery_regions_quotiness_round_trip_and_old_entry() {
        let old: GalleryEntry =
            serde_json::from_str(r#"{"id":"ab12","portrait":"01","quote":"off"}"#).unwrap();
        assert_eq!(
            (
                old.quotiness(Orientation::Portrait),
                old.quotiness(Orientation::Landscape),
                old.regions(Orientation::Portrait),
                old.regions(Orientation::Landscape)
            ),
            (None, None, None, None)
        );
        let e = GalleryEntry {
            id: "ab12".into(),
            portrait_quotiness: Some(Quotiness::High),
            landscape_quotiness: Some(Quotiness::Low),
            portrait_regions: Some(vec![Region {
                x0: 0,
                y0: 750,
                x1: 1000,
                y1: 1000,
                weight: 2,
            }]),
            landscape_regions: Some(Vec::new()),
            ..GalleryEntry::default()
        };
        let j = serde_json::to_string(&e).unwrap();
        assert_eq!(
            j,
            r#"{"id":"ab12","portrait_quotiness":"high","landscape_quotiness":"low","portrait_regions":[{"x0":0,"y0":750,"x1":1000,"y1":1000,"weight":2}],"landscape_regions":[]}"#
        );
        assert_eq!(serde_json::from_str::<GalleryEntry>(&j).unwrap(), e);
        assert_eq!(e.regions(Orientation::Landscape), Some(&[][..]));
        assert_eq!(e.quotiness(Orientation::Landscape), Some(Quotiness::Low));
        let r: Region = serde_json::from_str(r#"{"x0":1,"y0":2,"x1":3,"y1":4}"#).unwrap();
        assert_eq!(r.weight, 1);
        assert!(r.valid());
        for bad in [
            (5, 0, 5, 9, 1),
            (0, 0, 1001, 9, 1),
            (0, 9, 9, 9, 1),
            (0, 0, 9, 9, 0),
            (0, 0, 9, 9, 4),
        ] {
            let r = Region {
                x0: bad.0,
                y0: bad.1,
                x1: bad.2,
                y1: bad.3,
                weight: bad.4,
            };
            assert!(!r.valid(), "{r:?}");
        }
    }
}
