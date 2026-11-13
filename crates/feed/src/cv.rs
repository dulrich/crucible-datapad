//! Minimal crucible-vault JSON-RPC 2.0 client (newline-delimited, Unix stream) and the
//! slice of `ViewResult` this exporter reads. Only `hello`, `views_list` and `view_run`
//! are ever sent.

use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize, Default)]
pub struct Cell {
    #[serde(default)]
    pub t: String,
    #[serde(default)]
    pub v: Value,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Role {
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct Column {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub role: Option<Role>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Row {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cells: Vec<Cell>,
}

#[derive(Debug, Deserialize, Default)]
pub struct Group {
    #[serde(default)]
    pub rows: Vec<Row>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ViewResult {
    #[serde(default)]
    pub columns: Vec<Column>,
    #[serde(default)]
    pub groups: Vec<Group>,
}

impl ViewResult {
    pub fn row_count(&self) -> usize {
        self.groups.iter().map(|g| g.rows.len()).sum()
    }
}

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    /// The vault root the daemon reported in `hello`.
    pub vault_root: Option<String>,
}

impl Client {
    /// Connects and performs the `hello` handshake.
    pub fn connect(socket: &Path) -> Result<Client, String> {
        let s = UnixStream::connect(socket).map_err(|e| format!("cv socket connect: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(30))).ok();
        s.set_write_timeout(Some(Duration::from_secs(10))).ok();
        let writer = s.try_clone().map_err(|e| e.to_string())?;
        let mut c = Client {
            reader: BufReader::new(s),
            writer,
            next_id: 1,
            vault_root: None,
        };
        let hello = c.call(
            "hello",
            json!({"protocol_version": 1, "client": "datapad-feed"}),
        )?;
        c.vault_root = hello
            .get("vault_root")
            .and_then(Value::as_str)
            .map(str::to_string);
        Ok(c)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if !params.is_null() {
            req["params"] = params;
        }
        let mut line = req.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .map_err(|e| format!("cv write: {e}"))?;
        loop {
            let mut buf = String::new();
            let n = self
                .reader
                .read_line(&mut buf)
                .map_err(|e| format!("cv read: {e}"))?;
            if n == 0 {
                return Err("cv socket closed".into());
            }
            let v: Value = serde_json::from_str(buf.trim()).map_err(|e| format!("cv json: {e}"))?;
            if v.get("id") != Some(&json!(id)) {
                continue; // notification or stray frame
            }
            if let Some(err) = v.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("error");
                return Err(format!("cv {method}: {msg}"));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn views_list(&mut self) -> Result<Vec<String>, String> {
        let r = self.call("views_list", Value::Null)?;
        let ids = r.get("view_ids").cloned().unwrap_or(Value::Null);
        serde_json::from_value(ids).map_err(|e| format!("views_list shape: {e}"))
    }

    pub fn view_run(
        &mut self,
        view_id: &str,
        this_path: Option<&str>,
    ) -> Result<ViewResult, String> {
        let mut p = json!({"view_id": view_id});
        if let Some(t) = this_path {
            p["this_path"] = json!(t);
        }
        let r = self.call("view_run", p)?;
        serde_json::from_value(r).map_err(|e| format!("view_run shape: {e}"))
    }
}
