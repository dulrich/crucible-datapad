use serde::{Deserialize, Serialize};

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

#[cfg(test)]
mod tests {
    use super::*;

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
