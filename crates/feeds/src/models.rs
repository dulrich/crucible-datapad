//! Typed serde models for each consumed feed. Unknown fields are ignored (no `deny_unknown_fields`);
//! anything not essential to rendering is optional.

use serde::{Deserialize, Serialize};

// ---- weather-tracker /api/forecast/summary ----

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Forecast {
    pub location: Option<Location>,
    #[serde(default)]
    pub stale: bool,
    #[serde(rename = "fetchedAt")]
    pub fetched_at: Option<String>,
    pub now: Option<Now>,
    #[serde(default)]
    pub days: Vec<Day>,
    #[serde(default)]
    pub hours: Vec<Hour>,
    pub moon: Option<Moon>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Location {
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Now {
    pub temp: Option<f64>,
    pub label: Option<String>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Day {
    pub date: String,
    pub hi: Option<f64>,
    pub lo: Option<f64>,
    #[serde(rename = "precipChance")]
    pub precip_chance: Option<f64>,
    #[serde(rename = "precipMm")]
    pub precip_mm: Option<f64>,
    pub sunrise: Option<String>,
    pub sunset: Option<String>,
    pub label: Option<String>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Hour {
    /// ISO local-time string, kept verbatim.
    pub time: String,
    pub temp: Option<f64>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Moon {
    /// Kebab-case key, e.g. `waxing-gibbous`.
    pub phase: Option<String>,
    /// 0..=100.
    pub illumination: Option<f64>,
}

// ---- token-burn ----

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RateLimits {
    #[serde(default)]
    pub sources: Vec<RateSource>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RateSource {
    pub source: String,
    #[serde(default)]
    pub windows: Vec<RateWindow>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RateWindow {
    #[serde(rename = "windowKey")]
    pub window_key: String,
    pub label: Option<String>,
    #[serde(rename = "usedPercent")]
    pub used_percent: Option<f64>,
    #[serde(rename = "resetsAt")]
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Daily {
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub calls: Option<u64>,
}

/// `/api/daily` shape is not pinned: accept a top-level object, or the first element of a top-level array.
impl<'de> Deserialize<'de> for Daily {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Daily, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            #[serde(rename = "totalTokens")]
            total_tokens: Option<u64>,
            #[serde(rename = "costUsd")]
            cost_usd: Option<f64>,
            calls: Option<u64>,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Shape {
            One(Fields),
            Many(Vec<Fields>),
        }
        let f = match Shape::deserialize(d)? {
            Shape::One(f) => f,
            Shape::Many(v) => v
                .into_iter()
                .next()
                .ok_or_else(|| serde::de::Error::custom("empty /api/daily array"))?,
        };
        Ok(Daily {
            total_tokens: f.total_tokens,
            cost_usd: f.cost_usd,
            calls: f.calls,
        })
    }
}

// ---- Command Center /api/status ----

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Status {
    #[serde(default)]
    pub hosts: Vec<Host>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Host {
    #[serde(rename = "hostId")]
    pub host_id: String,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub services: Vec<serde_json::Value>,
}

// ---- reading feed (WP-4 exporter contract) ----
//
// One wire contract: the exporter (`datapad-feed`) serializes these types and the device
// deserializes them.

/// Cache-key prefix of a cached reading item (see [`item_key`]).
pub const ITEM_KEY_PREFIX: &str = "reading-item-";

/// Longest valid item id: [`item_key`] of any valid id fits the cache key limit.
pub const MAX_ITEM_ID_LEN: usize = crate::cache::MAX_KEY_LEN - ITEM_KEY_PREFIX.len();

/// Cache key of a cached reading item.
pub fn item_key(id: &str) -> String {
    format!("{ITEM_KEY_PREFIX}{id}")
}

/// The item-id grammar: `[0-9A-Za-z_-]{1,MAX_ITEM_ID_LEN}` (real ids are 32-char hex).
pub fn valid_item_id(id: &str) -> bool {
    (1..=MAX_ITEM_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The image route id `<id>/img/<n>.pgm`.
pub fn image_src(id: &str, n: usize) -> String {
    format!("{id}/img/{n}.pgm")
}

/// `<id>/img/<n>.pgm` -> `(id, n)`: exactly three segments, a valid id, `img`, 1–6 digits,
/// `.pgm`. Anything else (traversal, non-numeric `n`) is `None`.
pub fn parse_image_src(src: &str) -> Option<(&str, u32)> {
    let mut it = src.split('/');
    let (id, img, file) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() || img != "img" || !valid_item_id(id) {
        return None;
    }
    let n = file.strip_suffix(".pgm")?;
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, n.parse().ok()?))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadingIndex {
    #[serde(default)]
    pub items: Vec<ReadingEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadingEntry {
    pub id: String,
    pub title: String,
    pub publication: Option<String>,
    pub minutes: Option<u32>,
    #[serde(rename = "fetchedAt")]
    pub fetched_at: String,
    /// Per-item revision; old exporters send none, which never invalidates a cached item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// Index (created) date `YYYY-MM-DD`; absent from old exporters or when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadingItem {
    pub id: String,
    pub title: String,
    pub publication: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

/// Serialization omits empty/unset fields; `src` is written only on image blocks, where `None`
/// is `null` (unrenderable image) — see the `Serialize` impl.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Block {
    pub kind: BlockKind,
    #[serde(default)]
    pub text: String,
    /// Heading size, or list nesting depth (`null` = top level = 0).
    pub level: Option<u8>,
    /// Inside a callout or blockquote: draw the quote bar.
    #[serde(default)]
    pub quoted: bool,
    #[serde(default, rename = "calloutType")]
    pub callout_type: Option<String>,
    /// Image route id `<item id>/img/<n>.pgm`; `null` for an unrenderable image.
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub w: Option<u32>,
    #[serde(default)]
    pub h: Option<u32>,
    #[serde(default)]
    pub alt: Option<String>,
    /// Bold spans: half-open char offsets into `text` (`[[s,e],…]`), sorted, non-overlapping.
    #[serde(default)]
    pub bold: Vec<(u32, u32)>,
}

impl Serialize for Block {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Block", 10)?;
        st.serialize_field("kind", &self.kind)?;
        if self.text.is_empty() {
            st.skip_field("text")?;
        } else {
            st.serialize_field("text", &self.text)?;
        }
        st.serialize_field("level", &self.level)?;
        if self.quoted {
            st.serialize_field("quoted", &true)?;
        } else {
            st.skip_field("quoted")?;
        }
        opt(&mut st, "calloutType", &self.callout_type)?;
        if self.kind == BlockKind::Image {
            st.serialize_field("src", &self.src)?;
        } else {
            st.skip_field("src")?;
        }
        opt(&mut st, "w", &self.w)?;
        opt(&mut st, "h", &self.h)?;
        opt(&mut st, "alt", &self.alt)?;
        if self.bold.is_empty() {
            st.skip_field("bold")?;
        } else {
            st.serialize_field("bold", &self.bold)?;
        }
        st.end()
    }
}

fn opt<S: serde::ser::SerializeStruct, T: Serialize>(
    st: &mut S,
    key: &'static str,
    v: &Option<T>,
) -> Result<(), S::Error> {
    match v {
        Some(v) => st.serialize_field(key, v),
        None => st.skip_field(key),
    }
}

/// Unknown kinds land in `Other`; consumers skip them (the exporter never emits it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BlockKind {
    #[serde(rename = "heading")]
    Heading,
    #[serde(rename = "paragraph")]
    Paragraph,
    #[serde(rename = "listItem")]
    ListItem,
    #[serde(rename = "quote")]
    Quote,
    #[serde(rename = "callout")]
    Callout,
    #[serde(rename = "image")]
    Image,
    #[serde(other)]
    #[default]
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fx(name: &str) -> String {
        let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn reading_old_shape_defaults_date_and_bold() {
        let i: ReadingIndex =
            serde_json::from_str(r#"{"items":[{"id":"a","title":"T","publication":null,"minutes":null,"fetchedAt":"x"}]}"#)
                .unwrap();
        assert_eq!(i.items[0].date, None);
        let b: Block =
            serde_json::from_str(r#"{"kind":"paragraph","text":"hi","level":null}"#).unwrap();
        assert!(b.bold.is_empty());
    }

    #[test]
    fn reading_new_shape_parses_date_and_bold() {
        let i: ReadingIndex = serde_json::from_str(
            r#"{"items":[{"id":"a","title":"T","publication":null,"minutes":null,"fetchedAt":"x","date":"2026-11-13"}]}"#,
        )
        .unwrap();
        assert_eq!(i.items[0].date.as_deref(), Some("2026-11-13"));
        let b: Block = serde_json::from_str(
            r#"{"kind":"paragraph","text":"ab cd","level":null,"bold":[[0,2],[3,5]]}"#,
        )
        .unwrap();
        assert_eq!(b.bold, vec![(0, 2), (3, 5)]);
    }

    #[test]
    fn item_id_bound_fits_the_cache_key() {
        let max = "a".repeat(MAX_ITEM_ID_LEN);
        assert!(valid_item_id(&max));
        let dir = std::env::temp_dir().join(format!("feeds-idbound-{}", std::process::id()));
        let cache = crate::cache::Cache::new(dir.clone());
        cache.write(&item_key(&max), "{}").unwrap();
        assert!(!valid_item_id(&"a".repeat(MAX_ITEM_ID_LEN + 1)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forecast_parses_with_unknown_fields() {
        let f: Forecast = serde_json::from_str(&fx("forecast.json")).unwrap();
        assert_eq!(f.location.unwrap().name.as_deref(), Some("Testville"));
        assert!(!f.stale);
        assert_eq!(f.now.unwrap().temp, Some(12.5));
        assert_eq!(f.days.len(), 2);
        assert_eq!(f.days[0].precip_chance, Some(40.0));
        assert_eq!(f.days[1].sunrise, None);
        assert_eq!(f.hours[0].time, "2026-11-12T14:00");
        let m = f.moon.unwrap();
        assert_eq!(m.phase.as_deref(), Some("waxing-gibbous"));
        assert_eq!(m.illumination, Some(73.0));
    }

    #[test]
    fn forecast_minimal() {
        let f: Forecast = serde_json::from_str("{}").unwrap();
        assert!(f.now.is_none() && f.days.is_empty());
    }

    #[test]
    fn rate_limits_parse() {
        let r: RateLimits = serde_json::from_str(&fx("rate-limits.json")).unwrap();
        assert_eq!(r.sources.len(), 2);
        let w = &r.sources[0].windows[0];
        assert_eq!(w.window_key, "5h");
        assert_eq!(w.used_percent, Some(41.5));
        assert!(r.sources[1].windows[0].resets_at.is_none());
    }

    #[test]
    fn daily_accepts_object_or_array() {
        let a = serde_json::from_str::<Daily>(&fx("daily-object.json")).unwrap();
        assert_eq!(a.total_tokens, Some(1234567));
        assert_eq!(a.cost_usd, Some(8.25));
        assert_eq!(a.calls, Some(42));
        let b = serde_json::from_str::<Daily>(
            r#"[{"totalTokens":5,"costUsd":0.5,"calls":1,"day":"x"}]"#,
        )
        .unwrap();
        assert_eq!(b.total_tokens, Some(5));
        assert!(serde_json::from_str::<Daily>("[]").is_err());
        assert!(serde_json::from_str::<Daily>("\"nope\"").is_err());
    }

    #[test]
    fn status_parses() {
        let s: Status = serde_json::from_str(&fx("status.json")).unwrap();
        assert_eq!(s.hosts.len(), 2);
        assert_eq!(s.hosts[0].host_id, "alpha");
        assert!(s.hosts[0].ok && !s.hosts[1].ok);
        assert_eq!(s.hosts[0].services.len(), 2);
    }

    #[test]
    fn reading_index_and_item_parse() {
        let i: ReadingIndex = serde_json::from_str(&fx("reading-index.json")).unwrap();
        assert_eq!(i.items.len(), 2);
        assert_eq!(i.items[0].minutes, Some(7));
        assert_eq!(i.items[1].publication, None);
        let it: ReadingItem = serde_json::from_str(&fx("reading-item.json")).unwrap();
        let kinds: Vec<_> = it.blocks.iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            [
                BlockKind::Heading,
                BlockKind::Paragraph,
                BlockKind::ListItem,
                BlockKind::Quote,
                // The fixture's `{"kind":"image","src":"x"}` is a (sparse) image block now.
                BlockKind::Image
            ]
        );
        assert_eq!(it.blocks[0].level, Some(2));
        assert_eq!(it.blocks[4].text, "");
    }

    #[test]
    fn callout_image_and_nested_list_parse() {
        let it: ReadingItem = serde_json::from_str(
            r#"{"id":"x","title":"t","blocks":[
            {"kind":"callout","text":"Note","level":null,"calloutType":"warning"},
            {"kind":"paragraph","text":"body","level":null,"quoted":true},
            {"kind":"listItem","text":"deep","level":2},
            {"kind":"image","level":null,"src":"x/img/0.pgm","w":600,"h":300,"alt":"a"},
            {"kind":"image","level":null,"src":null,"w":10,"h":10,"alt":"b"},
            {"kind":"future","text":"?"}]}"#,
        )
        .unwrap();
        let b = &it.blocks;
        assert_eq!(b[0].kind, BlockKind::Callout);
        assert_eq!(b[0].callout_type.as_deref(), Some("warning"));
        assert!(b[1].quoted && !b[0].quoted);
        assert_eq!((b[2].kind, b[2].level), (BlockKind::ListItem, Some(2)));
        assert_eq!(b[3].kind, BlockKind::Image);
        assert_eq!(b[3].text, "", "text omitted on images");
        assert_eq!(b[3].src.as_deref(), Some("x/img/0.pgm"));
        assert_eq!((b[3].w, b[3].h), (Some(600), Some(300)));
        assert_eq!(b[4].src, None);
        assert_eq!(b[4].alt.as_deref(), Some("b"));
        assert_eq!(b[5].kind, BlockKind::Other);
    }
}
