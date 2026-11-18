use serde::Deserialize;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::fx;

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
}
