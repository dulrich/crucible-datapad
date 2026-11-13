//! End to end: fake cv JSON-RPC server on a temp Unix socket + synthetic vault + real TCP
//! listener on 127.0.0.1:0. All note text is invented.

use datapad_feed::bundle::{default_sources, NoteCache};
use datapad_feed::cv::{watch_forever, Changes};
use datapad_feed::{fetch_bundle, http, timeutil};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dpfeed-e2e-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 2026-11-12 00:00:00 UTC plus 12 h.
fn t0() -> u64 {
    u64::try_from(timeutil::days_from_civil(2026, 11, 12)).unwrap() * 86_400 + 43_200
}

/// view_run calls per bundle build: monthly + 32 day notes + works.
const PER_BUILD: usize = 34;

fn link_cell(path: &str, title: &str) -> Value {
    json!({"t": "link", "path": path, "label": title})
}

/// monthly-reading#Unread: rows deliberately out of Created order; includes a path escape, a
/// missing file and an old note (no date bound applies to this source).
fn monthly() -> Value {
    let row = |path: &str, title: &str, created: &str| {
        json!({
            "path": path,
            "cells": [
                link_cell(path, title),
                {"t": "text", "v": "free"},
                {"t": "text", "v": "Invented Weekly"},
                {"t": "number", "v": 6.0},
                {"t": "date", "v": created}
            ],
            "unknown_row_field": 1
        })
    };
    json!({
        "kind": "table",
        "unknown_top": true,
        "columns": [
            {"key": "file.name", "label": "Note"},
            {"key": "formula.access", "label": "Access"},
            {"key": "note.publication", "label": "Publication"},
            {"key": "formula.minutes", "label": "Minutes"},
            {"key": "note.created", "label": "Created"}
        ],
        "groups": [{"rows": [
            row("inbox/two.md", "Story Two", "2026-11-02T09:00:00"),
            row("inbox/stale.md", "Too Old", "2026-09-01"),
            row("../outside.md", "Escapee", "2026-11-10"),
            row("inbox/one.md", "Story One", "2026-11-11"),
            row("inbox/missing.md", "Gone", "2026-11-10")
        ]}],
        "summaries": [],
        "notices": []
    })
}

/// daily-reading-list#Reading List: only one day note has rows; "Only open" drops read rows.
fn daily(this_path: Option<&str>) -> Value {
    let row = |path: &str, title: &str, read: bool| json!({"path": path, "cells": [link_cell(path, title), {"t": "bool", "v": read}]});
    let rows = if this_path == Some("daily/day/2026-11-12.md") {
        vec![
            row("inbox/three.md", "Story Three", false),
            row("inbox/four.md", "Already Read", true),
            row("inbox/one.md", "Story One dup", false),
        ]
    } else {
        vec![]
    };
    json!({
        "kind": "table",
        "columns": [
            {"key": "file.name", "label": "Note"},
            {"key": "note.read", "label": "Read", "role": {"kind": "checkbox", "key": "read"}}
        ],
        "groups": [{"rows": rows}]
    })
}

/// works#Unread: no read column, no created column.
fn works() -> Value {
    let row = |path: &str, title: &str| json!({"path": path, "cells": [link_cell(path, title)]});
    json!({
        "kind": "table",
        "columns": [{"key": "file.name", "label": "Note"}],
        "groups": [{"rows": [row("inbox/two.md", "Story Two dup"), row("inbox/five.md", "Story Five")]}]
    })
}

/// Fake daemon: records every method it receives; accepts connections until the process ends.
fn fake_cv(sock: &Path, methods: Arc<Mutex<Vec<String>>>, vault_root: String) {
    let l = UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(s) = conn else { return };
            let (methods, vault_root) = (methods.clone(), vault_root.clone());
            std::thread::spawn(move || {
                let mut w = s.try_clone().unwrap();
                for line in BufReader::new(s).lines() {
                    let Ok(line) = line else { return };
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let m = req["method"].as_str().unwrap().to_string();
                    methods.lock().unwrap().push(m.clone());
                    let result = match m.as_str() {
                        "hello" => {
                            assert_eq!(req["params"]["protocol_version"], 1);
                            assert_eq!(req["params"]["client"], "datapad-feed");
                            json!({"protocol_version": 1, "index_schema": 1, "vault_root": vault_root,
                                   "index_db": "x", "state_db": "y", "generation": 1})
                        }
                        "subscribe" => {
                            assert_eq!(
                                req["params"]["topics"],
                                json!(["file_changed", "index_generation"])
                            );
                            writeln!(w, "{}", json!({"jsonrpc":"2.0","id":req["id"],"result":{"topics":req["params"]["topics"]}})).unwrap();
                            // one vault change, then an unrelated notification
                            writeln!(w, "{}", json!({"jsonrpc":"2.0","method":"file_changed","params":{"path":"inbox/one.md","kind":"modified","origin":"external"}})).unwrap();
                            writeln!(
                                w,
                                "{}",
                                json!({"jsonrpc":"2.0","method":"job_updated","params":{}})
                            )
                            .unwrap();
                            continue;
                        }
                        "views_list" => {
                            assert!(req.get("params").is_none());
                            json!({"view_ids": ["monthly-reading#Unread"]})
                        }
                        "view_run" => {
                            let this = req["params"]["this_path"].as_str();
                            // a stray notification before the response must be tolerated
                            writeln!(
                                w,
                                "{}",
                                json!({"jsonrpc":"2.0","method":"event","params":{}})
                            )
                            .unwrap();
                            match req["params"]["view_id"].as_str().unwrap() {
                                "monthly-reading#Unread" => monthly(),
                                "daily-reading-list#Reading List" => daily(this),
                                "works#Unread" => works(),
                                other => panic!("unexpected view {other}"),
                            }
                        }
                        _ => {
                            writeln!(w, "{}", json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32601,"message":"nope"}})).unwrap();
                            continue;
                        }
                    };
                    writeln!(
                        w,
                        "{}",
                        json!({"jsonrpc":"2.0","id":req["id"],"result":result})
                    )
                    .unwrap();
                }
            });
        }
    });
}

fn write_vault(vault: &Path) {
    std::fs::create_dir_all(vault.join("inbox")).unwrap();
    std::fs::write(
        vault.join("inbox/one.md"),
        "---\nread: false\n---\n# Invented Heading\n\nFirst [link text](https://example.invalid/x) and [[Some Note|alias]].\n\n![[pic.png]]\n\n```\ncode here\n```\n\n- bullet\n\n> quoted\n",
    )
    .unwrap();
    std::fs::write(vault.join("inbox/two.md"), "Just a paragraph.\n").unwrap();
    for n in ["three", "four", "five", "stale"] {
        std::fs::write(
            vault.join(format!("inbox/{n}.md")),
            format!("Body of {n}.\n"),
        )
        .unwrap();
    }
    std::fs::write(
        vault.parent().unwrap().join("outside.md"),
        "should never be served",
    )
    .unwrap();
}

fn get(addr: &str, method: &str, path: &str, token: Option<&str>) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}\r\n").unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_string(), body.to_string())
}

#[test]
fn full_stack() {
    let root = tmpdir("full");
    let vault = root.join("vault");
    write_vault(&vault);
    let sock = root.join("cv.sock");
    let methods = Arc::new(Mutex::new(Vec::new()));
    fake_cv(&sock, methods.clone(), vault.to_string_lossy().into_owned());

    let clock = Arc::new(AtomicU64::new(t0()));
    let c2 = clock.clone();
    let sock2 = sock.clone();
    let slot: http::Slot = Arc::new(Mutex::new(None));
    let changes = Arc::new(Changes::default());
    let (sock3, watch) = (sock.clone(), changes.clone());
    std::thread::spawn(move || watch_forever(&sock3, &watch));
    // connect (+1) and the one file_changed (+1); job_updated is not counted
    let t = std::time::Instant::now();
    while changes.probe() != Ok(2) {
        assert!(
            t.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            changes.probe()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let probe = changes.clone();
    let mut cache = NoteCache::default();
    let mut builder = http::Builder::new(
        // vault comes from the fake daemon's hello
        Box::new(move |now| fetch_bundle(&sock2, None, &default_sources(), now, &mut cache)),
        Box::new(move || probe.probe()),
        Box::new(move || c2.load(Ordering::SeqCst)),
        http::TTL_SECS,
        slot.clone(),
    );
    assert!(builder.step(), "first build");
    let mut server = http::Server::new("sekrit".into(), slot);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let n_requests = 9;
    let h = std::thread::spawn(move || {
        for _ in 0..n_requests {
            let (s, _) = listener.accept().unwrap();
            server.serve_one(s);
        }
    });

    // 401s
    let (st, head, _) = get(&addr, "GET", "/reading/index.json", None);
    assert_eq!(st, 401);
    assert!(head.contains("Content-Type: application/json"));
    assert!(head.contains("Connection: close"));
    assert_eq!(
        get(&addr, "GET", "/reading/index.json", Some("wrong")).0,
        401
    );
    // 405
    assert_eq!(
        get(&addr, "POST", "/reading/index.json", Some("sekrit")).0,
        405
    );
    // 200 index
    let (st, head, body) = get(&addr, "GET", "/reading/index.json", Some("sekrit"));
    assert_eq!(st, 200);
    assert!(head.contains(&format!("Content-Length: {}", body.len())));
    let idx: Value = serde_json::from_str(&body).unwrap();
    let items = idx["items"].as_array().unwrap();
    // monthly (Created DESC), daily (open rows, per day note), works; deduplicated by path;
    // the path escape and the missing file are excluded at build time
    let titles: Vec<&str> = items.iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(
        titles,
        [
            "Story One",
            "Story Two",
            "Too Old",
            "Story Three",
            "Story Five"
        ]
    );
    assert_eq!(items[0]["publication"], "Invented Weekly");
    assert_eq!(items[0]["minutes"], 6);
    assert_eq!(items[0]["fetchedAt"], timeutil::rfc3339_utc(t0()));
    let id = items[0]["id"].as_str().unwrap().to_string();
    assert!(!body.contains("inbox/"), "ids must not leak paths");
    // 200 item
    let (st, _, body) = get(&addr, "GET", &format!("/reading/{id}.json"), Some("sekrit"));
    assert_eq!(st, 200);
    let doc: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(doc["id"], id.as_str());
    assert_eq!(doc["title"], "Story One");
    assert_eq!(
        doc["blocks"],
        json!([
            {"kind": "heading", "text": "Invented Heading", "level": 1},
            {"kind": "paragraph", "text": "First link text and alias.", "level": null},
            {"kind": "image", "level": null, "src": null, "alt": "pic"},
            {"kind": "listItem", "text": "bullet", "level": null},
            {"kind": "quote", "text": "quoted", "level": null}
        ])
    );
    assert!(!body.contains("never be served"));
    // 404 unknown id
    assert_eq!(
        get(&addr, "GET", "/reading/deadbeef.json", Some("sekrit")).0,
        404
    );
    assert_eq!(get(&addr, "GET", "/nope", Some("sekrit")).0, 404);

    // builder: the same generation within the TTL is no view traffic; past the TTL, a rebuild
    let view_runs = || {
        methods
            .lock()
            .unwrap()
            .iter()
            .filter(|m| *m == "view_run")
            .count()
    };
    assert_eq!(view_runs(), PER_BUILD);
    assert!(!builder.step());
    get(&addr, "GET", "/reading/index.json", Some("sekrit"));
    assert_eq!(view_runs(), PER_BUILD);
    clock.store(t0() + http::TTL_SECS + 1, Ordering::SeqCst);
    assert!(builder.step());
    let (_, _, body) = get(&addr, "GET", "/reading/index.json", Some("sekrit"));
    assert_eq!(view_runs(), 2 * PER_BUILD);
    let idx: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        idx["items"][0]["fetchedAt"],
        timeutil::rfc3339_utc(t0() + http::TTL_SECS + 1)
    );
    h.join().unwrap();

    // only read-only methods were ever sent
    let seen = methods.lock().unwrap();
    assert!(seen
        .iter()
        .all(|m| ["hello", "subscribe", "views_list", "view_run"].contains(&m.as_str())));
}

#[test]
fn stalled_client_does_not_wedge_the_server() {
    // A client that connects and sends nothing is dropped by the read timeout; the next
    // client is still served. (Uses the handler-level server with a trivial source.)
    let bundle = datapad_feed::bundle::Bundle {
        built_at: 1,
        index_json: "{\"items\":[]}".into(),
        ..Default::default()
    };
    let slot: http::Slot = Arc::new(Mutex::new(Some(Arc::new(bundle))));
    let mut server = http::Server::new("t".into(), slot);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || {
        for _ in 0..2 {
            let (s, _) = listener.accept().unwrap();
            server.serve_one(s);
        }
    });
    let stalled = TcpStream::connect(&addr).unwrap();
    // The stalled connection is served first and times out (5 s); then the real one works.
    let started = std::time::Instant::now();
    let (st, ..) = get(&addr, "GET", "/reading/index.json", Some("t"));
    assert_eq!(st, 200);
    assert!(started.elapsed() < std::time::Duration::from_secs(9));
    drop(stalled);
    h.join().unwrap();
}
