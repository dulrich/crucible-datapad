use serde::{Deserialize, Serialize};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::fx;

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
