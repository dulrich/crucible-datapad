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

// ---- weather-tracker /api/forecast (full document; astronomy subset) ----

/// The needed subset of the full `/api/forecast` document: `days[].astronomy` and `moonEvents`.
/// Every field is optional and unknown fields are ignored, so the device deserializes the whole
/// document straight into it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Astro {
    #[serde(default)]
    pub days: Vec<AstroDay>,
    #[serde(default, rename = "moonEvents")]
    pub moon_events: Vec<MoonEvent>,
    #[serde(default, rename = "fetchedAt")]
    pub fetched_at: Option<String>,
}

impl Astro {
    /// Day 0's astronomy block, if the document carries one.
    pub fn today(&self) -> Option<&Astronomy> {
        self.days.first().and_then(|d| d.astronomy.as_ref())
    }

    /// Day 0's `YYYY-MM-DD` date, if present.
    pub fn today_date(&self) -> Option<&str> {
        self.days.first().and_then(|d| d.date.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AstroDay {
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub astronomy: Option<Astronomy>,
}

/// Times are `"07:04"` or ISO `"2026-11-17T07:04..."`; read them with [`clock_minutes`].
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Astronomy {
    #[serde(default)]
    pub sunrise: Option<String>,
    #[serde(default)]
    pub sunset: Option<String>,
    #[serde(default, rename = "solarNoon")]
    pub solar_noon: Option<String>,
    #[serde(default, rename = "civilDawn")]
    pub civil_dawn: Option<String>,
    #[serde(default, rename = "civilDusk")]
    pub civil_dusk: Option<String>,
    #[serde(default, rename = "nauticalDawn")]
    pub nautical_dawn: Option<String>,
    #[serde(default, rename = "nauticalDusk")]
    pub nautical_dusk: Option<String>,
    #[serde(default, rename = "astronomicalDawn")]
    pub astronomical_dawn: Option<String>,
    #[serde(default, rename = "astronomicalDusk")]
    pub astronomical_dusk: Option<String>,
    #[serde(default)]
    pub moonrise: Option<String>,
    #[serde(default)]
    pub moonset: Option<String>,
    /// Kebab-case key, e.g. `first-quarter`.
    #[serde(default, rename = "moonPhase")]
    pub moon_phase: Option<String>,
    /// 0..=100.
    #[serde(default, rename = "moonIllumination")]
    pub moon_illumination: Option<f64>,
    #[serde(default, rename = "moonAgeDays")]
    pub moon_age_days: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct MoonEvent {
    /// `new`, `first-quarter`, `full`, `last-quarter` (kebab-case, kept verbatim).
    #[serde(default)]
    pub phase: Option<String>,
    /// ISO local time, e.g. `2026-11-24T08:54`.
    #[serde(default)]
    pub time: Option<String>,
}

/// Minutes since midnight of an `"HH:MM"` or ISO `"YYYY-MM-DDTHH:MM..."` time string.
pub fn clock_minutes(s: &str) -> Option<u32> {
    let t = if s.as_bytes().get(10) == Some(&b'T') {
        s.get(11..16)?
    } else {
        s.get(..5)?
    };
    let b = t.as_bytes();
    if b[2] != b':' || ![b[0], b[1], b[3], b[4]].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (h, m) = (t[..2].parse::<u32>().ok()?, t[3..].parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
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

// ---- fleet summary (exporter `/fleet.json`, projected from Command Center /api/fleet) ----
//
// One wire contract: the exporter serializes [`FleetSummary`], the device deserializes it.

/// Longest name list a [`FleetSummary`] carries (the full count is kept beside it).
pub const FLEET_NAMES_MAX: usize = 5;

/// A count plus the first [`FLEET_NAMES_MAX`] names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameList {
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub names: Vec<String>,
}

impl NameList {
    fn push(&mut self, name: &str) {
        self.count += 1;
        if self.names.len() < FLEET_NAMES_MAX {
            self.names.push(name.to_string());
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetSummary {
    /// Upstream `checkedAt`.
    #[serde(rename = "checkedAt", default)]
    pub checked_at: Option<String>,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub total: u32,
    /// Containers with `state != "running"` or `memPressure != "ok"`.
    #[serde(default)]
    pub unhealthy: NameList,
    /// Containers with `commitsBehind > 0`.
    #[serde(default)]
    pub behind: NameList,
    /// Host tools with `behind` truthy.
    #[serde(rename = "toolsBehind", default)]
    pub tools_behind: NameList,
    /// `hostVulnerabilities` surfaces with unacknowledged critical/high findings.
    #[serde(rename = "vulnSurfaces", default)]
    pub vuln_surfaces: u32,
}

fn truthy(v: Option<&serde_json::Value>) -> bool {
    match v {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

/// Unacknowledged = `acknowledged: false`, or (the measured shape) a severity-count object
/// where `counts.critical|high` exceeds `acknowledged.critical|high`.
fn unacknowledged(v: &serde_json::Value) -> bool {
    match v.get("acknowledged") {
        Some(serde_json::Value::Bool(b)) => !b,
        Some(ack @ serde_json::Value::Object(_)) => ["critical", "high"].iter().any(|k| {
            let n = |o: Option<&serde_json::Value>| {
                o.and_then(|o| o.get(*k))
                    .and_then(serde_json::Value::as_u64)
            };
            n(v.get("counts")).unwrap_or(0) > n(Some(ack)).unwrap_or(0)
        }),
        _ => false,
    }
}

impl FleetSummary {
    /// Projects a Command Center `/api/fleet` document. Every field is optional; an entry
    /// without a name is counted but listed as `?`.
    pub fn from_fleet(v: &serde_json::Value) -> FleetSummary {
        let arr = |k: &str| v.get(k).and_then(serde_json::Value::as_array);
        let name = |e: &serde_json::Value| {
            e.get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?")
                .to_string()
        };
        let mut s = FleetSummary {
            checked_at: v
                .get("checkedAt")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            ..FleetSummary::default()
        };
        for c in arr("containers").into_iter().flatten() {
            if !c.is_object() {
                continue;
            }
            let st = |k: &str| c.get(k).and_then(serde_json::Value::as_str);
            s.total += 1;
            let running = st("state") == Some("running");
            if running {
                s.running += 1;
            }
            if !running || st("memPressure").is_some_and(|p| p != "ok") {
                s.unhealthy.push(&name(c));
            }
            if c.get("commitsBehind")
                .and_then(serde_json::Value::as_f64)
                .is_some_and(|n| n > 0.0)
            {
                s.behind.push(&name(c));
            }
        }
        for t in arr("tools").into_iter().flatten() {
            if truthy(t.get("behind")) {
                s.tools_behind.push(&name(t));
            }
        }
        s.vuln_surfaces = arr("hostVulnerabilities")
            .into_iter()
            .flatten()
            .filter(|h| unacknowledged(h))
            .count() as u32;
        s
    }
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
    /// Reading queue; absent from old exporters or when untagged. The exporter writes the first
    /// of `queues` here for older devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<Queue>,
    /// Every queue the item is listed under, ordered today, works, backlog; `queue` is the first.
    /// Absent from old exporters, which means membership is just `queue`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<Queue>,
}

impl ReadingEntry {
    /// The queues this entry is a member of: `queues` when non-empty, else its single `queue`,
    /// else Backlog.
    pub fn membership(&self) -> &[Queue] {
        if !self.queues.is_empty() {
            &self.queues
        } else {
            std::slice::from_ref(self.queue.as_ref().unwrap_or(&Queue::Backlog))
        }
    }
}

/// A reading queue, in priority order (the derived `Ord` is the wire `queues` order). Serialized
/// lowercase; an unknown name deserializes to Backlog, never an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Queue {
    Today,
    Works,
    Backlog,
}

impl Queue {
    pub const ALL: [Queue; 3] = [Queue::Today, Queue::Works, Queue::Backlog];

    pub fn name(self) -> &'static str {
        match self {
            Queue::Today => "today",
            Queue::Works => "works",
            Queue::Backlog => "backlog",
        }
    }

    /// Exact name match; `None` for anything else (the exporter's `--source` check).
    pub fn parse(s: &str) -> Option<Queue> {
        Queue::ALL.into_iter().find(|q| q.name() == s)
    }
}

impl<'de> Deserialize<'de> for Queue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Queue, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Queue::parse(&s).unwrap_or(Queue::Backlog))
    }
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
    /// JSON `italic`: italic spans, same convention as `bold` (half-open Unicode scalar
    /// offsets into `text`, sorted, non-overlapping); absent when empty.
    #[serde(default)]
    pub italic: Vec<(u32, u32)>,
    /// JSON `notes`: note-reference spans `[[s,e,"note id"],…]` (char offsets as `bold`); the
    /// id names a [`Note`] in the book manifest's `notes`. Absent when empty.
    #[serde(default)]
    pub notes: Vec<(u32, u32, String)>,
}

impl Serialize for Block {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Block", 12)?;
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
        if self.italic.is_empty() {
            st.skip_field("italic")?;
        } else {
            st.serialize_field("italic", &self.italic)?;
        }
        if self.notes.is_empty() {
            st.skip_field("notes")?;
        } else {
            st.serialize_field("notes", &self.notes)?;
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

// ---- books (exporter `/books/*`) ----
//
// Every char offset below (spans, anchors, counts) is a Unicode scalar (`char`) offset into
// a block's source `text`, never a display or wrapped-line unit.

/// `GET /books/index.json`: OPF metadata only (counts live in the [`Book`] manifest).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndex {
    #[serde(default)]
    pub books: Vec<BookIndexEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookIndexEntry {
    /// Stable short id (hash of the file stem); route segment.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// EPUB file stem (Kindle `title_ASIN`), the join key to the device's `cc.db`.
    pub stem: String,
    /// Revision of the file; every `/books/<id>/<rev>/…` route is pinned to it.
    pub rev: String,
}

/// A text position: block `block` of section `section`, `char` chars into its `text`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Anchor {
    pub section: u32,
    pub block: u32,
    pub char: u32,
}

/// `GET /books/<id>/<rev>/book.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub id: String,
    pub rev: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// One entry per `/books/<id>/<rev>/<n>.json`, in reading order.
    #[serde(default)]
    pub sections: Vec<SectionInfo>,
    #[serde(default)]
    pub toc: Vec<TocEntry>,
    /// Footnote/endnote bodies, out of the flow; targets of [`Block::notes`] spans.
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Sum of `text.chars().count()` over every flow block (progress denominator).
    #[serde(default)]
    pub chars: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionInfo {
    /// Flow text chars in the section.
    pub chars: u32,
    /// Image blocks in the section.
    pub images: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntry {
    pub title: String,
    /// Nesting depth, 0 = top.
    #[serde(default)]
    pub level: u8,
    pub anchor: Anchor,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

/// `GET /books/<id>/<rev>/<n>.json`. Image `src` is `<id>/<rev>/img/<k>.pgm`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BookSection {
    pub index: u32,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub who: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// `GET /away/index.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayIndex {
    #[serde(default)]
    pub gallery: Vec<GalleryEntry>,
    #[serde(default)]
    pub quotes: Vec<Quote>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_span_fields_are_optional_on_the_wire() {
        let old = r#"{"kind":"paragraph","text":"ab","level":null,"bold":[[0,1]]}"#;
        let b: Block = serde_json::from_str(old).unwrap();
        assert!(b.italic.is_empty() && b.notes.is_empty());
        assert_eq!(serde_json::to_string(&b).unwrap(), old);
        let mut n = b.clone();
        n.italic = vec![(1, 2)];
        n.notes = vec![(0, 2, "fn1".into())];
        let j = serde_json::to_string(&n).unwrap();
        assert!(j.ends_with(r#""bold":[[0,1]],"italic":[[1,2]],"notes":[[0,2,"fn1"]]}"#));
        assert_eq!(serde_json::from_str::<Block>(&j).unwrap(), n);
    }

    #[test]
    fn book_contract_round_trips() {
        let book = Book {
            id: "a1".into(),
            rev: "r".into(),
            title: "T".into(),
            author: None,
            sections: vec![SectionInfo {
                chars: 3,
                images: 0,
            }],
            toc: vec![TocEntry {
                title: "C".into(),
                level: 0,
                anchor: Anchor::default(),
            }],
            notes: vec![Note {
                id: "n".into(),
                blocks: vec![],
            }],
            chars: 3,
        };
        let j = serde_json::to_string(&book).unwrap();
        assert!(!j.contains("author"));
        assert_eq!(serde_json::from_str::<Book>(&j).unwrap(), book);
        let idx: BookIndex = serde_json::from_str("{}").unwrap();
        assert!(idx.books.is_empty());
    }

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
            }],
        };
        let j = serde_json::to_string(&idx).unwrap();
        assert_eq!(
            j,
            r#"{"gallery":[{"id":"ab12","portrait":"01"}],"quotes":[{"text":"t","who":"w"}]}"#
        );
        assert_eq!(serde_json::from_str::<AwayIndex>(&j).unwrap(), idx);
        assert_eq!(idx.gallery[0].rev(Orientation::Landscape), None);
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

    #[test]
    fn astro_full_document_subset_ignores_unknown_fields() {
        let a: Astro = serde_json::from_str(
            r#"{"location":{"name":"Home"},"fetchedAt":"2026-11-17T15:00:00Z","days":[
              {"date":"2026-11-17","hi":13,"hours":[1,2],"astronomy":{"sunrise":"2026-11-17T07:04:00","sunset":"18:12",
               "solarNoon":"12:38","civilDawn":"06:41","civilDusk":"18:35","nauticalDawn":"06:09","nauticalDusk":"19:07",
               "astronomicalDawn":"05:38","astronomicalDusk":"19:38","moonrise":"13:28","moonset":null,
               "moonPhase":"first-quarter","moonIllumination":52.6,"moonAgeDays":7.4,"futureField":{"x":1}}},
              {"date":"2026-11-18"}],
             "moonEvents":[{"phase":"full","time":"2026-11-24T08:54","extra":1},{"phase":"last-quarter"}]}"#,
        )
        .unwrap();
        let d = a.today().unwrap();
        assert_eq!(d.sunrise.as_deref(), Some("2026-11-17T07:04:00"));
        assert_eq!(d.moonset, None);
        assert_eq!(d.moon_phase.as_deref(), Some("first-quarter"));
        assert_eq!(d.moon_illumination, Some(52.6));
        assert_eq!(a.today_date(), Some("2026-11-17"));
        assert_eq!(a.moon_events.len(), 2);
        assert_eq!(a.moon_events[1].time, None);
        let empty: Astro = serde_json::from_str("{}").unwrap();
        assert!(empty.today().is_none() && empty.moon_events.is_empty());
    }

    #[test]
    fn clock_minutes_accepts_plain_and_iso() {
        assert_eq!(clock_minutes("07:04"), Some(424));
        assert_eq!(clock_minutes("2026-11-17T18:12:00Z"), Some(1092));
        for bad in ["", "7:04", "24:00", "12:60", "ab:cd", "2026-11-17T1"] {
            assert_eq!(clock_minutes(bad), None, "{bad}");
        }
    }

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
    fn reading_queue_optional_round_trip() {
        let i: ReadingIndex = serde_json::from_str(
            r#"{"items":[{"id":"a","title":"T","publication":null,"minutes":null,"fetchedAt":"x"}]}"#,
        )
        .unwrap();
        assert_eq!(i.items[0].queue, None);
        assert!(!serde_json::to_string(&i).unwrap().contains("queue"));
        let j: ReadingIndex = serde_json::from_str(
            r#"{"items":[{"id":"a","title":"T","publication":null,"minutes":null,"fetchedAt":"x","queue":"today"}]}"#,
        )
        .unwrap();
        assert_eq!(j.items[0].queue, Some(Queue::Today));
        assert!(serde_json::to_string(&j)
            .unwrap()
            .contains(r#""queue":"today""#));
    }

    #[test]
    fn queue_membership_fallback() {
        let e = |extra: &str| -> ReadingEntry {
            serde_json::from_str(&format!(
                r#"{{"id":"a","title":"T","publication":null,"minutes":null,"fetchedAt":"x"{extra}}}"#
            ))
            .unwrap()
        };
        assert_eq!(e("").membership(), [Queue::Backlog]);
        assert_eq!(e(r#","queue":"weird""#).membership(), [Queue::Backlog]);
        assert_eq!(e(r#","queue":"works""#).membership(), [Queue::Works]);
        // `queues` beats `queue`; an unknown member is Backlog
        assert_eq!(
            e(r#","queue":"today","queues":["works","weird"]"#).membership(),
            [Queue::Works, Queue::Backlog]
        );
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

    #[test]
    fn fleet_projection_tolerates_odd_entries() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"checkedAt":"2026-11-14T03:02:43.525Z","ok":true,"host":{},"hostAcksWarning":null,
            "nvmVersions":[],"wireguardApply":null,
            "containers":[
              {"name":"command-center","displayName":"Command Center","state":"running","status":"Up","memPressure":"ok","commitsBehind":0},
              {"name":"conditioning","state":"running","memPressure":"high","commitsBehind":3},
              {"name":"old","state":"exited","memPressure":"ok"},
              {"state":"running"},
              {"name":"c1","state":"exited"},{"name":"c2","state":"exited"},{"name":"c3","state":"exited"},
              {"name":"c4","state":"exited"},{"name":"c5","state":"exited"},
              7
            ],
            "tools":[{"name":"trivy","behind":false},{"name":"bun","behind":true},{"behind":"yes"},{"name":"x"}],
            "hostVulnerabilities":[
              {"surfaceId":"a","counts":{"critical":0,"high":136},"acknowledged":{"critical":0,"high":0}},
              {"surfaceId":"b","counts":{"critical":0,"high":2},"acknowledged":{"critical":0,"high":2}},
              {"surfaceId":"c","acknowledged":false},
              {"surfaceId":"d"}
            ]}"#,
        )
        .unwrap();
        let s = FleetSummary::from_fleet(&v);
        assert_eq!(s.checked_at.as_deref(), Some("2026-11-14T03:02:43.525Z"));
        assert_eq!(
            (s.running, s.total),
            (3, 9),
            "a non-object entry is skipped"
        );
        assert_eq!(s.unhealthy.count, 7);
        assert_eq!(s.unhealthy.names, ["conditioning", "old", "c1", "c2", "c3"]);
        assert_eq!(s.behind.names, ["conditioning"]);
        assert_eq!(s.tools_behind.names, ["bun", "?"]);
        assert_eq!(s.vuln_surfaces, 2);
        let round: FleetSummary =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(round, s);
        assert_eq!(
            FleetSummary::from_fleet(&serde_json::json!({})),
            FleetSummary::default()
        );
    }
}
