//! Test client for the kernel WireGuard test bed; not shipped.
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tunnel::{failure, parse_key, Config, Tunnel, DEFAULT_MTU};

const USAGE: &str = "\
usage: client --key FILE --server-key FILE [--psk FILE] --endpoint IP:PORT --address IP
              --to IP:PORT [--mtu N] [--timeout-ms N] [--repeat N] [--out FILE] PATH...

GET each PATH over HTTP through a WireGuard tunnel and print its size and timing.
Keys are files in the format of `wg genkey`. --out keeps the last body.";

fn bad(what: &str) -> String {
    format!("{what}\n{USAGE}")
}

fn key(path: &str) -> Result<[u8; 32], String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    parse_key(&text).ok_or_else(|| format!("{path}: not a key"))
}

struct Args {
    config: Config,
    to: SocketAddrV4,
    timeout: Duration,
    repeat: u32,
    out: Option<String>,
    paths: Vec<String>,
}

fn args() -> Result<Option<Args>, String> {
    let (mut private, mut server, mut preshared) = (None, None, None);
    let (mut endpoint, mut address, mut to) = (None, None, None);
    let (mut mtu, mut timeout, mut repeat) = (DEFAULT_MTU, 8000, 1);
    let (mut out, mut paths) = (None, vec![]);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--help" {
            return Ok(None);
        }
        if !a.starts_with("--") {
            paths.push(a);
            continue;
        }
        let v = it
            .next()
            .ok_or_else(|| bad(&format!("{a} needs a value")))?;
        let e = |_| bad(&format!("bad value for {a}"));
        match a.as_str() {
            "--key" => private = Some(key(&v)?),
            "--server-key" => server = Some(key(&v)?),
            "--psk" => preshared = Some(key(&v)?),
            "--endpoint" => endpoint = Some(v.parse::<SocketAddrV4>().map_err(|_| e(()))?),
            "--to" => to = Some(v.parse::<SocketAddrV4>().map_err(|_| e(()))?),
            "--address" => address = Some(v.parse::<Ipv4Addr>().map_err(|_| e(()))?),
            "--mtu" => mtu = v.parse().map_err(|_| e(()))?,
            "--timeout-ms" => timeout = v.parse().map_err(|_| e(()))?,
            "--repeat" => repeat = v.parse().map_err(|_| e(()))?,
            "--out" => out = Some(v),
            _ => return Err(bad(&format!("unknown option {a}"))),
        }
    }
    let need = |name: &str| bad(&format!("{name} is required"));
    Ok(Some(Args {
        config: Config {
            server_public: server.ok_or_else(|| need("--server-key"))?,
            private: tunnel::Key(private.ok_or_else(|| need("--key"))?),
            preshared: preshared.map(tunnel::Key),
            endpoint: endpoint.ok_or_else(|| need("--endpoint"))?,
            address: address.ok_or_else(|| need("--address"))?,
            mtu,
        },
        to: to.ok_or_else(|| need("--to"))?,
        timeout: Duration::from_millis(timeout),
        repeat,
        out,
        paths,
    }))
}

fn get(t: &mut Tunnel, a: &Args, path: &str) -> io::Result<(Vec<u8>, Duration)> {
    let stop = AtomicBool::new(false);
    let t0 = Instant::now();
    let mut s = t.connect(*a.to.ip(), a.to.port(), a.timeout, &stop)?;
    let connected = t0.elapsed();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())?;
    let mut v = vec![];
    s.read_to_end(&mut v)?;
    let head = v.windows(4).position(|w| w == b"\r\n\r\n");
    v.drain(..head.map_or(0, |i| i + 4));
    Ok((v, connected))
}

fn run() -> Result<(), String> {
    let Some(a) = args()? else {
        println!("{USAGE}");
        return Ok(());
    };
    let mut t = Tunnel::new(&a.config).map_err(|e| e.to_string())?;
    let mut errors = 0;
    for path in (0..a.repeat).flat_map(|_| &a.paths) {
        let t0 = Instant::now();
        let r = get(&mut t, &a, path);
        let total = t0.elapsed().as_micros() as f64 / 1000.0;
        match r {
            Ok((body, c)) => {
                let c = c.as_micros() as f64 / 1000.0;
                println!(
                    "{path} {} bytes connect {c:.1} total {total:.1} ms",
                    body.len()
                );
                if let Some(o) = &a.out {
                    std::fs::write(o, body).map_err(|e| format!("{o}: {e}"))?;
                }
            }
            Err(e) => {
                errors += 1;
                println!("{path} ERR {e} ({:?}) after {total:.1} ms", failure(&e));
            }
        }
    }
    println!("handshakes {}", t.handshakes());
    match errors {
        0 => Ok(()),
        n => Err(format!("{n} failed")),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
