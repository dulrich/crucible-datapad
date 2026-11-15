//! datapad-probe: device measurement kit (input, waveforms, takeover screen, OTA check, sampling).

mod evdev;
mod font;
mod log;
mod probes;
mod sleep;
mod sysx;
mod usb;

use screen::Framebuffer;
use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "usage: datapad-probe <command> [options]\n\
       datapad-probe --help | --build | --version\n\
\n\
Kindle PW3 device measurement kit. Logs go to --log-dir (default /mnt/us/datapad/logs/).\n\
\n\
commands:\n\
  input [--seconds N] [--log-dir D]       enumerate input nodes, record raw events (default 30 s)\n\
  waveforms [--log-dir D]                 every waveform x {PARTIAL,FULL}, ghosting run, GC16 clean-up\n\
  takeover-screen [--timeout S] [--log-dir D]  draw the takeover screen, wait for any key or touch event (default 60 s)\n\
  ota-check [--root R]                    exit 0 only if the OTA binaries are blocked, else 3\n\
  sample [--minutes N] [--log-dir D]      log clock, uptime and battery every 60 s\n\
  sleep [--seconds N] [--suspend 0|1] [--method powerd-test|sysfs|natural] [--wake-wait S] [--rtc-wake S] [--cycles N] [--keep-prevent 0|1] [--log-dir D]\n\
      preventScreenSaver 0 observation (default 120 s); --suspend 1 also requests a suspend and measures the resume;\n\
      --rtc-wake S arms the RTC wake alarms S s ahead before each suspend; --cycles N repeats the suspend (drain);\n\
      --keep-prevent 1 leaves preventScreenSaver as it was (the product holds 1)\n\
  usb [--seconds N] [--export 0|1] [--log-dir D]  log uevents/lipc/mounts across cable plug and unplug (default 120 s);\n\
      --export 1 SIGCONTs volumd on plug; the live log is /tmp/datapad-usb.log\n\
\n\
  --help       print this usage and exit\n\
  --build      print the tool-scoped build id and exit\n\
  --version    print the build id and exit\n";

const DEFAULT_LOG_DIR: &str = "/mnt/us/datapad/logs/";

/// Parse `--key value` pairs; only keys in `allowed` are accepted.
fn parse_opts(args: &[String], allowed: &[&str]) -> Result<HashMap<String, String>, String> {
    let mut m = HashMap::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let k = a.strip_prefix("--").filter(|k| allowed.contains(k));
        let Some(k) = k else {
            return Err(format!("unknown option {a}"));
        };
        let v = it.next().ok_or_else(|| format!("--{k} needs a value"))?;
        m.insert(k.to_string(), v.clone());
    }
    Ok(m)
}

/// Strict 0/1 flag option (anything else is rejected, not coerced).
fn flag(m: &HashMap<String, String>, key: &str) -> Result<bool, String> {
    match m.get(key).map(String::as_str) {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(v) => Err(format!("--{key} must be 0 or 1, got {v:?}")),
    }
}

/// Strict positive integer option (no rounding or coercion).
fn num(m: &HashMap<String, String>, key: &str, default: u64) -> Result<u64, String> {
    match m.get(key) {
        None => Ok(default),
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!("--{key} must be a positive integer, got {v:?}")),
        },
    }
}

fn run(cmd: &str, rest: &[String]) -> Result<u8, String> {
    let (allowed, name): (&[&str], &str) = match cmd {
        "input" => (&["seconds", "log-dir"], "input"),
        "waveforms" => (&["log-dir"], "waveforms"),
        "takeover-screen" => (&["timeout", "log-dir"], "takeover-screen"),
        "ota-check" => (&["root"], "ota-check"),
        "sample" => (&["minutes", "log-dir"], "sample"),
        "sleep" => (
            &[
                "seconds",
                "suspend",
                "method",
                "wake-wait",
                "rtc-wake",
                "cycles",
                "keep-prevent",
                "log-dir",
            ],
            "sleep",
        ),
        "usb" => (&["seconds", "export", "log-dir"], "usb"),
        other => return Err(format!("unknown command {other}")),
    };
    let o = parse_opts(rest, allowed)?;
    if name == "ota-check" {
        let root = o.get("root").map_or("/", String::as_str);
        return Ok(match feeds::ota_check(Path::new(root)) {
            Ok(()) => {
                println!("ota-check: OTA block verified under {root}");
                0
            }
            Err(bad) => {
                for b in bad {
                    println!("ota-check: FAILED: {b}");
                }
                3
            }
        });
    }
    if name == "usb" {
        let opts = usb::Opts {
            seconds: num(&o, "seconds", 120)?,
            export: flag(&o, "export")?,
            log_dir: o
                .get("log-dir")
                .map_or(DEFAULT_LOG_DIR, String::as_str)
                .to_string(),
        };
        usb::run(&opts, feeds::cache::now_secs())?;
        return Ok(0);
    }
    let secs = num(&o, "seconds", 30)?;
    let tmo = num(&o, "timeout", 60)?;
    let mins = num(&o, "minutes", 20)?;
    let dir = o.get("log-dir").map_or(DEFAULT_LOG_DIR, String::as_str);
    let mut log = log::Log::create(dir, name).map_err(|e| format!("log in {dir}: {e}"))?;
    let fb = || Framebuffer::open("/dev/fb0").map_err(|e| e.to_string());
    match name {
        "input" => probes::input(&mut fb()?, &mut log, secs)?,
        "waveforms" => probes::waveforms(&mut fb()?, &mut log, Duration::from_millis(1200))?,
        "takeover-screen" => {
            let (mut nodes, errs) = evdev::Nodes::open_all();
            for e in errs {
                log.line(&e);
            }
            probes::takeover_screen(&mut fb()?, &mut log, Duration::from_secs(tmo), &mut nodes)?
        }
        "sleep" => {
            let opts = sleep::Opts {
                seconds: num(&o, "seconds", 120)?,
                suspend: flag(&o, "suspend")?,
                method: sleep::parse_method(o.get("method").map_or("powerd-test", String::as_str))?,
                wake_wait: num(&o, "wake-wait", 120)?,
                rtc_wake: num(&o, "rtc-wake", 0)?,
                cycles: num(&o, "cycles", 1)?,
                keep_prevent: flag(&o, "keep-prevent")?,
            };
            let (mut nodes, errs) = evdev::Nodes::open_all();
            for e in errs {
                log.line(&e);
            }
            sleep::run(&mut fb()?, &mut log, &mut nodes, &opts)?
        }
        _ => probes::sample(&mut log, mins),
    }
    Ok(0)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // --help first, before any I/O.
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--build" || a == "--version") {
        println!("{}", env!("FLEET_BUILD_ID"));
        return ExitCode::SUCCESS;
    }
    let Some((cmd, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(cmd, rest) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("datapad-probe: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn option_parsing_is_strict() {
        let m = parse_opts(&v(&["--seconds", "5"]), &["seconds"]).unwrap();
        assert_eq!(num(&m, "seconds", 30), Ok(5));
        assert_eq!(num(&m, "timeout", 60), Ok(60));
        assert!(parse_opts(&v(&["--bogus", "1"]), &["seconds"]).is_err());
        let bad = parse_opts(&v(&["--seconds", "1.5"]), &["seconds"]).unwrap();
        assert!(num(&bad, "seconds", 30).is_err());
    }
}
