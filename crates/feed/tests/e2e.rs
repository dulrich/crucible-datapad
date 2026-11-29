//! End to end: fake cv JSON-RPC server on a temp Unix socket + synthetic vault + real TCP
//! listener on 127.0.0.1:0. All note text is invented.

use datapad_feed::bundle::{default_sources, item_id, NoteCache};
use datapad_feed::cv::{watch_forever, Changes};
use datapad_feed::{fetch_bundle_at, http, timeutil};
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

/// view_run calls per bundle build: monthly + today's day note + works.
const PER_BUILD: usize = 3;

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

/// `note_set_bool` params the fake daemon received (only `mark_read_*` tests write).
static WRITES: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// Every method the exporter may send.
const ALLOWED_METHODS: [&str; 5] = [
    "hello",
    "subscribe",
    "views_list",
    "view_run",
    "note_set_bool",
];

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
                            assert_eq!(req["params"]["protocol_version"], 2);
                            assert_eq!(req["params"]["client"], "datapad-feed");
                            json!({"protocol_version": 2, "index_schema": 1, "vault_root": vault_root,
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
                        "note_set_bool" => {
                            let p = req["params"].clone();
                            let path = p["path"].as_str().unwrap().to_string();
                            WRITES.lock().unwrap().push(p);
                            // inbox/two.md is held by a job, inbox/five.md is gone
                            let err = match path.as_str() {
                                "inbox/two.md" => Some((1007, "held")),
                                "inbox/five.md" => Some((1004, "not found")),
                                _ => None,
                            };
                            if let Some((code, msg)) = err {
                                writeln!(w, "{}", json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":msg}})).unwrap();
                                continue;
                            }
                            json!({"hash": format!("h-{path}")})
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
        Box::new(move |now| fetch_bundle_at(&sock2, None, &default_sources(), now, 0, &mut cache)),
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
    // default sources tag queues; a path in several sources keeps the highest priority
    let queues: Vec<&str> = items.iter().map(|i| i["queue"].as_str().unwrap()).collect();
    assert_eq!(queues, ["today", "works", "backlog", "today", "works"]);
    // membership is the union over every source that listed the path (today, works, backlog)
    let member: Vec<Vec<&str>> = items
        .iter()
        .map(|i| {
            i.get("queues")
                .map(|q| {
                    q.as_array()
                        .unwrap()
                        .iter()
                        .map(|s| s.as_str().unwrap())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(
        member,
        [
            vec!["today", "backlog"],
            vec!["works", "backlog"],
            vec!["backlog"],
            vec!["today"],
            vec!["works"]
        ]
    );
    assert_eq!(items[0]["publication"], "Invented Weekly");
    assert_eq!(items[0]["minutes"], 6);
    assert_eq!(items[0]["fetchedAt"], timeutil::rfc3339_utc(t0()));
    let id = items[0]["id"].as_str().unwrap().to_string();
    assert!(!body.contains("inbox/"), "ids must not leak paths");
    let index_body = body.clone();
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
    // Pin: the served bytes are exactly the shared `feeds::models` contract (round-trip).
    let ri: feeds::models::ReadingIndex = serde_json::from_str(&index_body).unwrap();
    assert_eq!(serde_json::to_string(&ri).unwrap(), index_body);
    assert!(ri.items.iter().all(|e| e.rev.is_some()));
    let it: feeds::models::ReadingItem = serde_json::from_str(&body).unwrap();
    let again = serde_json::to_string(&it).unwrap();
    assert_eq!(again, body);
    assert_eq!(
        serde_json::from_str::<feeds::models::ReadingItem>(&again).unwrap(),
        it
    );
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

    // the GET path never writes: only the read methods were sent
    let seen = methods.lock().unwrap();
    assert!(seen
        .iter()
        .all(|m| ["hello", "subscribe", "view_run"].contains(&m.as_str())));
    // every served item carries a 16-hex rev
    assert!(idx["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["rev"].as_str().is_some_and(|r| r.len() == 16)));
}

/// A raw HTTP exchange with explicit headers and body; returns `(status, body)`.
fn raw(
    addr: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    cl: Option<&str>,
    body: &[u8],
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    let cl = cl.map_or(String::new(), |c| format!("Content-Length: {c}\r\n"));
    s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}{cl}\r\n").as_bytes())
        .unwrap();
    s.write_all(body).unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (
        head.split(' ').nth(1).unwrap().parse().unwrap(),
        body.to_string(),
    )
}

/// Serves `n` connections from `slot` on a thread; returns the address and the join handle.
fn serve_n(slot: http::Slot, n: usize) -> (String, std::thread::JoinHandle<()>) {
    let mut server = http::Server::new("sekrit".into(), slot);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || {
        for _ in 0..n {
            let (s, _) = listener.accept().unwrap();
            server.serve_one(s);
        }
    });
    (addr, h)
}

fn bundle_for(sock: &Path, vault: Option<&Path>) -> http::Slot {
    let b = fetch_bundle_at(
        sock,
        vault,
        &default_sources(),
        t0(),
        0,
        &mut NoteCache::default(),
    )
    .unwrap();
    Arc::new(Mutex::new(Some(Arc::new(b))))
}

#[test]
fn index_omits_queue_for_untagged_items() {
    let root = tmpdir("queue-untagged");
    let vault = root.join("vault");
    write_vault(&vault);
    let sock = root.join("cv.sock");
    fake_cv(
        &sock,
        Arc::new(Mutex::new(Vec::new())),
        vault.to_string_lossy().into_owned(),
    );
    let sources = [
        datapad_feed::bundle::parse_source("works#Unread").unwrap(),
        datapad_feed::bundle::parse_source("monthly-reading#Unread|created-desc|queue=backlog")
            .unwrap(),
    ];
    let b = fetch_bundle_at(&sock, None, &sources, t0(), 0, &mut NoteCache::default()).unwrap();
    let idx: Value = serde_json::from_str(&b.index_json).unwrap();
    let by_title = |t: &str| {
        idx["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["title"] == t)
            .unwrap()
            .clone()
    };
    // untagged only in `works`: key omitted; also listed by a tagged source: tagged
    assert!(by_title("Story Five").get("queue").is_none());
    assert_eq!(by_title("Story Two dup")["queue"], "backlog");
    assert_eq!(by_title("Story One")["queue"], "backlog");
}

#[test]
fn today_is_the_local_day_not_the_utc_day() {
    let root = tmpdir("local-day");
    let vault = root.join("vault");
    write_vault(&vault);
    let sock = root.join("cv.sock");
    fake_cv(
        &sock,
        Arc::new(Mutex::new(Vec::new())),
        vault.to_string_lossy().into_owned(),
    );
    let sources =
        [
            datapad_feed::bundle::parse_source("daily-reading-list#Reading List|day|queue=today")
                .unwrap(),
        ];
    let titles = |offset: i64| {
        // t0 is 2026-11-12 12:00 UTC; the fake daemon has rows only on the 12th
        let b = fetch_bundle_at(
            &sock,
            None,
            &sources,
            t0(),
            offset,
            &mut NoteCache::default(),
        )
        .unwrap();
        let idx: Value = serde_json::from_str(&b.index_json).unwrap();
        idx["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(0), ["Story Three", "Story One dup"]);
    assert_eq!(
        titles(11 * 3600),
        ["Story Three", "Story One dup"],
        "23:00 local, still the 12th"
    );
    assert!(
        titles(13 * 3600).is_empty(),
        "01:00 local on the 13th: no note rows"
    );
    assert!(
        titles(-13 * 3600).is_empty(),
        "23:00 local on the 11th: no note rows"
    );
}

#[test]
fn mark_read_write_round_trip_and_error_mapping() {
    let root = tmpdir("mark");
    let vault = root.join("vault");
    write_vault(&vault);
    let sock = root.join("cv.sock");
    let methods = Arc::new(Mutex::new(Vec::new()));
    fake_cv(&sock, methods.clone(), vault.to_string_lossy().into_owned());
    let slot = bundle_for(&sock, None);
    let url = |n: &str| format!("/reading/{}/read", item_id(n));
    let (one, two, five) = (
        url("inbox/one.md"),
        url("inbox/two.md"),
        url("inbox/five.md"),
    );
    let on = br#"{"read":true}"#;
    let (addr, h) = serve_n(slot, 17);
    let tok = Some("sekrit");
    let post = |path: &str, t: Option<&str>, cl: Option<&str>, body: &[u8]| {
        raw(&addr, "POST", path, t, cl, body)
    };
    let len = |b: &[u8]| Some(b.len().to_string());

    // 401: no / bad token (checked before the body is looked at)
    assert_eq!(post(&one, None, len(on).as_deref(), on).0, 401);
    assert_eq!(post(&one, Some("nope"), len(on).as_deref(), on).0, 401);
    // 200: writes {path, key, value} with the path taken from the bundle, never the client
    let (st, body) = post(&one, tok, len(on).as_deref(), on);
    assert_eq!((st, body.as_str()), (200, r#"{"hash":"h-inbox/one.md"}"#));
    let off = br#"{"read":false}"#;
    assert_eq!(post(&one, tok, len(off).as_deref(), off).0, 200);
    assert_eq!(
        *WRITES.lock().unwrap(),
        [
            json!({"path": "inbox/one.md", "key": "read", "value": true}),
            json!({"path": "inbox/one.md", "key": "read", "value": false}),
        ]
    );
    // 404 unknown id; 409 HELD; 502 any other cv error
    assert_eq!(
        post("/reading/deadbeef/read", tok, len(on).as_deref(), on).0,
        404
    );
    assert_eq!(post(&two, tok, len(on).as_deref(), on).0, 409);
    assert_eq!(post(&five, tok, len(on).as_deref(), on).0, 502);
    // 413: over 256 bytes
    let big = vec![b' '; 257];
    assert_eq!(post(&one, tok, len(&big).as_deref(), &big).0, 413);
    // 400: missing / invalid Content-Length, non-JSON, wrong shape; no coercion
    assert_eq!(post(&one, tok, None, on).0, 400);
    assert_eq!(post(&one, tok, Some("12x"), on).0, 400);
    assert_eq!(post(&one, tok, Some("8"), b"not json").0, 400);
    for bad in [
        &br#"{"read":"true"}"#[..],
        br#"{"read":1}"#,
        br#"{}"#,
        br#"[true]"#,
    ] {
        assert_eq!(post(&one, tok, len(bad).as_deref(), bad).0, 400);
    }
    // order: body validation precedes the id lookup
    assert_eq!(
        post("/reading/deadbeef/read", tok, Some("8"), b"not json").0,
        400
    );
    // 405: POST anywhere else
    assert_eq!(
        raw(&addr, "POST", "/reading/index.json", tok, None, b"").0,
        405
    );
    h.join().unwrap();
    assert_eq!(
        WRITES.lock().unwrap().len(),
        4,
        "only valid, known, enabled requests reach cv"
    );
    let seen = methods.lock().unwrap();
    assert!(seen.iter().all(|m| ALLOWED_METHODS.contains(&m.as_str())));
    assert_eq!(seen.iter().filter(|m| *m == "note_set_bool").count(), 4);
}

#[test]
fn mark_read_disabled_when_export_root_is_not_the_daemon_root() {
    let root = tmpdir("mark503");
    let vault = root.join("vault");
    write_vault(&vault);
    // a different directory with the same notes is what the exporter serves
    let other = root.join("other");
    write_vault(&other);
    let sock = root.join("cv.sock");
    let methods = Arc::new(Mutex::new(Vec::new()));
    fake_cv(&sock, methods.clone(), vault.to_string_lossy().into_owned());
    let slot = bundle_for(&sock, Some(&other));
    let id = item_id("inbox/one.md");
    assert!(slot
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .items
        .contains_key(&id));
    let (addr, h) = serve_n(slot, 4);
    let path = format!("/reading/{id}/read");
    let ok = br#"{"read":true}"#;
    let (st, body) = raw(&addr, "POST", &path, Some("sekrit"), Some("13"), ok);
    assert_eq!((st, body.as_str()), (503, r#"{"error":"writes disabled"}"#));
    // 503 precedes the id lookup; 400 and 401 precede 503
    assert_eq!(
        raw(
            &addr,
            "POST",
            "/reading/deadbeef/read",
            Some("sekrit"),
            Some("13"),
            ok
        )
        .0,
        503
    );
    assert_eq!(
        raw(&addr, "POST", &path, Some("sekrit"), Some("8"), b"not json").0,
        400
    );
    assert_eq!(raw(&addr, "POST", &path, None, Some("13"), ok).0, 401);
    h.join().unwrap();
    assert!(
        !methods.lock().unwrap().iter().any(|m| m == "note_set_bool"),
        "no cv write while disabled"
    );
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

#[test]
fn fleet_json_round_trip_through_a_fake_command_center() {
    // Fake Command Center: serves one /api/fleet document shaped like the measured upstream.
    let up = TcpListener::bind("127.0.0.1:0").unwrap();
    let up_url = format!("http://{}/api/fleet", up.local_addr().unwrap());
    let doc = json!({
        "checkedAt": "2026-11-14T03:02:43.525Z", "ok": true, "host": {}, "hostAcksWarning": null,
        "nvmVersions": [], "wireguardApply": null,
        "containers": [
            {"name": "command-center", "displayName": "Command Center", "state": "running",
             "status": "Up 17 hours (healthy)", "memPressure": "ok", "commitsBehind": 0},
            {"name": "conditioning", "state": "running", "memPressure": "ok", "commitsBehind": 2}
        ],
        "tools": [{"name": "trivy", "state": "ok", "behind": false, "installed": "1", "latest": "1"}],
        "hostVulnerabilities": [{"surfaceId": "s", "counts": {"high": 1}, "acknowledged": {"high": 0}}]
    })
    .to_string();
    let fake = std::thread::spawn(move || {
        let (mut s, _) = up.accept().unwrap();
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap() == 1 {
            head.push(b[0]);
        }
        assert!(head.starts_with(b"GET /api/fleet HTTP/1.1"));
        write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}",
            doc.len()
        )
        .unwrap();
    });
    let fslot: http::FleetSlot = Arc::new(Mutex::new(None));
    let mut fleet = http::Fleet::new(
        http::Fleet::upstream(up_url),
        Box::new(|| 1),
        http::FLEET_TTL_SECS,
        fslot.clone(),
    );
    // the producer (not the request) fetches: one deterministic step before serving
    assert!(fleet.step());
    let slot: http::Slot = Arc::new(Mutex::new(None));
    let mut server = http::Server::new("t".into(), slot).with_fleet(fslot);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || {
        for _ in 0..3 {
            let (s, _) = listener.accept().unwrap();
            server.serve_one(s);
        }
    });
    assert_eq!(get(&addr, "GET", "/fleet.json", None).0, 401);
    let (st, head, body) = get(&addr, "GET", "/fleet.json", Some("t"));
    assert_eq!(st, 200, "{head}");
    let s: feeds::models::FleetSummary = serde_json::from_str(&body).unwrap();
    assert_eq!((s.running, s.total), (2, 2));
    assert_eq!(s.behind.names, ["conditioning"]);
    assert_eq!(s.vuln_surfaces, 1);
    assert_eq!(s.checked_at.as_deref(), Some("2026-11-14T03:02:43.525Z"));
    // within the TTL the cached projection is served (the fake upstream accepted only once)
    assert_eq!(get(&addr, "GET", "/fleet.json", Some("t")).2, body);
    fake.join().unwrap();
    h.join().unwrap();
}

#[test]
fn away_index_and_image_round_trip() {
    use datapad_feed::away;
    use feeds::models::{away_image_src, AwayIndex, Orientation};
    let root = tmpdir("away");
    let (gallery, vault) = (root.join("gallery"), root.join("vault"));
    std::fs::create_dir_all(&gallery).unwrap();
    std::fs::create_dir_all(vault.join("daily/day/2026-11-01")).unwrap();
    let mut sheet = b"P5\n1072 1448\n255\n".to_vec();
    sheet.resize(sheet.len() + 1072 * 1448, 0x88);
    std::fs::write(gallery.join("trial.pgm"), &sheet).unwrap();
    // only assessed orientations are served
    std::fs::write(
        gallery.join("gallery.json"),
        r#"{"version":2,"images":{"trial.pgm":{"portrait":{"regions":[]},"landscape":{"regions":[]}}}}"#,
    )
    .unwrap();
    std::fs::write(
        vault.join("daily/day/2026-11-01/3-2-1 On things.md"),
        "## 2 QUOTES FROM OTHERS\n\nI.\n\nWriter **A. Person** on it:\n\n“Do the work.”\n\n*Source: Book (2001)*---\n\n## 1 QUESTION FOR YOU\n",
    )
    .unwrap();
    let a = away::AwayBuilder::new(gallery.clone()).step(Some(&vault));
    let slot: away::AwaySlot = Arc::new(Mutex::new(Some(a)));
    let mut server = http::Server::new("t".into(), Arc::new(Mutex::new(None))).with_away(slot);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let h = std::thread::spawn(move || {
        for _ in 0..3 {
            let (s, _) = listener.accept().unwrap();
            server.serve_one(s);
        }
    });
    assert_eq!(get(&addr, "GET", "/away/index.json", None).0, 401);
    let (st, _, body) = get(&addr, "GET", "/away/index.json", Some("t"));
    assert_eq!(st, 200);
    let idx: AwayIndex = serde_json::from_str(&body).unwrap();
    assert_eq!(idx.quotes.len(), 1);
    assert_eq!(idx.quotes[0].who, "A. Person");
    assert_eq!(idx.quotes[0].source.as_deref(), Some("Book (2001)"));
    assert_eq!(idx.gallery.len(), 1);
    let g = &idx.gallery[0];
    assert!(g.rev(Orientation::Portrait).is_some() && g.rev(Orientation::Landscape).is_none());
    let path = format!("/away/{}", away_image_src(&g.id, Orientation::Portrait));
    let mut s = TcpStream::connect(&addr).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = std::str::from_utf8(&raw[..split]).unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert!(head.contains("Content-Type: image/x-portable-graymap"));
    assert_eq!(&raw[split + 4..], sheet.as_slice());
    h.join().unwrap();
}

/// Audit pin (WP-R8): the fixed-input `/reading/index.json` body, captured before the WP-R8
/// exporter edits; the reading path must keep these bytes.
#[test]
fn reading_index_bytes_are_pinned() {
    let root = tmpdir("index-pin");
    let vault = root.join("vault");
    write_vault(&vault);
    let sock = root.join("cv.sock");
    fake_cv(
        &sock,
        Arc::new(Mutex::new(Vec::new())),
        vault.to_string_lossy().into_owned(),
    );
    let slot = bundle_for(&sock, None);
    let b = slot.lock().unwrap().clone().unwrap();
    let fnv = b
        .index_json
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, x| {
            (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3)
        });
    assert_eq!((b.index_json.len(), fnv), (1081, 0x7fc9_a532_3511_36d4));
}
