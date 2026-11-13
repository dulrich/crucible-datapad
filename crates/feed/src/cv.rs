//! Minimal crucible-vault JSON-RPC 2.0 client (newline-delimited, Unix stream) and the
//! slice of `ViewResult` this exporter reads. Only `hello`, `subscribe`, `views_list`,
//! `view_run` and `note_set_bool` are ever sent. The first four are read-only; the one write is
//! `note_set_bool` (the mark-read route sets frontmatter `read`, on a path from the exporter's
//! own bundle).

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

/// A failed call: message, and the JSON-RPC error code when the daemon returned one.
struct RpcError(String, Option<i64>);

/// cv error code: a daemon job owns the note.
pub const CODE_HELD: i64 = 1007;

/// Why a `note_set_bool` failed.
#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The note is held by a daemon job (`HELD`, 1007).
    Held,
    /// Anything else (connect failure, `NOT_FOUND`, protocol error).
    Other(String),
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
        self.call_rpc(method, params).map_err(|e| e.0)
    }

    /// Like `call`, keeping the JSON-RPC error code of an error response.
    fn call_rpc(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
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
            .map_err(|e| RpcError(format!("cv write: {e}"), None))?;
        loop {
            let mut buf = String::new();
            let n = self
                .reader
                .read_line(&mut buf)
                .map_err(|e| RpcError(format!("cv read: {e}"), None))?;
            if n == 0 {
                return Err(RpcError("cv socket closed".into(), None));
            }
            let v: Value = serde_json::from_str(buf.trim())
                .map_err(|e| RpcError(format!("cv json: {e}"), None))?;
            if v.get("id") != Some(&json!(id)) {
                continue; // notification or stray frame
            }
            if let Some(err) = v.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("error");
                let code = err.get("code").and_then(Value::as_i64);
                return Err(RpcError(format!("cv {method}: {msg}"), code));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn views_list(&mut self) -> Result<Vec<String>, String> {
        let r = self.call("views_list", Value::Null)?;
        let ids = r.get("view_ids").cloned().unwrap_or(Value::Null);
        serde_json::from_value(ids).map_err(|e| format!("views_list shape: {e}"))
    }

    /// Sets frontmatter `key` to a boolean on the vault-relative note `path`; returns the new
    /// content `hash`. The exporter's only write.
    pub fn note_set_bool(
        &mut self,
        path: &str,
        key: &str,
        value: bool,
    ) -> Result<String, WriteError> {
        let r = self
            .call_rpc(
                "note_set_bool",
                json!({"path": path, "key": key, "value": value}),
            )
            .map_err(|e| match e.1 {
                Some(CODE_HELD) => WriteError::Held,
                _ => WriteError::Other(e.0),
            })?;
        r.get("hash")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| WriteError::Other("note_set_bool: no hash in response".into()))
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

/// Vault-change notifications the exporter rebuilds on.
pub const WATCH_TOPICS: [&str; 2] = ["file_changed", "index_generation"];

/// Live change counter fed by a `subscribe` connection: `changes` advances on every
/// `file_changed` / `index_generation` notification and on every (re)connect (changes may have
/// been missed while down); `connected` is false while the connection is down.
#[derive(Debug, Default)]
pub struct Changes {
    pub changes: std::sync::atomic::AtomicU64,
    pub connected: std::sync::atomic::AtomicBool,
}

impl Changes {
    /// The counter while subscribed; an error while the connection is down.
    pub fn probe(&self) -> Result<u64, String> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.connected.load(SeqCst) {
            Ok(self.changes.load(SeqCst))
        } else {
            Err("cv change subscription down".into())
        }
    }
}

impl Client {
    /// `subscribe` to `topics`, then count notifications into `out` until the connection ends.
    pub fn watch(mut self, topics: &[&str], out: &Changes) -> Result<(), String> {
        use std::sync::atomic::Ordering::SeqCst;
        self.call("subscribe", json!({ "topics": topics }))?;
        // No read timeout: the connection idles until the vault changes.
        self.reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(|e| e.to_string())?;
        out.changes.fetch_add(1, SeqCst);
        out.connected.store(true, SeqCst);
        let r = loop {
            let mut buf = String::new();
            match self.reader.read_line(&mut buf) {
                Ok(0) => break Err("cv socket closed".to_string()),
                Err(e) => break Err(format!("cv read: {e}")),
                Ok(_) => {}
            }
            let Ok(v) = serde_json::from_str::<Value>(buf.trim()) else {
                continue;
            };
            let m = v.get("method").and_then(Value::as_str);
            if v.get("id").is_none() && m.is_some_and(|m| topics.contains(&m)) {
                out.changes.fetch_add(1, SeqCst);
            }
        };
        out.connected.store(false, SeqCst);
        r
    }
}

/// Keeps a change subscription to the daemon at `socket` alive forever (reconnects with a
/// capped backoff); never returns.
pub fn watch_forever(socket: &Path, out: &Changes) {
    let mut wait = Duration::from_secs(1);
    loop {
        let before = out.changes.load(std::sync::atomic::Ordering::SeqCst);
        let r = Client::connect(socket).and_then(|c| c.watch(&WATCH_TOPICS, out));
        if out.changes.load(std::sync::atomic::Ordering::SeqCst) != before {
            wait = Duration::from_secs(1); // it was up: restart the backoff
        }
        if let Err(e) = r {
            eprintln!("datapad-feed: change subscription: {e}; retry in {wait:?}");
        }
        std::thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}
