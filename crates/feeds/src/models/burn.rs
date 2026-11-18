use serde::Deserialize;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::fx;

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
}
