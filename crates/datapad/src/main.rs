//! datapad: the Kindle PW3 desk dashboard session binary.

mod away;
mod books;
mod bookshelf;
mod clock;
mod coalesce;
mod config;
mod display;
mod effects;
mod event_loop;
mod input;
mod lifecycle;
mod light;
mod log;
mod net;
mod relaunch;
mod sched;
mod session;
mod state;
mod store;
mod suspend;
mod sysops;
mod tunnel_config;
mod uevent;
mod usb;
mod view;
mod waiter;
mod watchdog;

use std::process::ExitCode;

/// `datapad <semver> (<build id>)`.
fn version_line() -> String {
    format!(
        "datapad {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("FLEET_BUILD_ID")
    )
}

const USAGE: &str = "usage: datapad run\n\
       datapad watchdog --pid <primary> --heartbeat <file>\n\
       datapad relaunch-wait\n\
       datapad book-wait <encoded-path>\n\
       datapad [--help | --build | --version]\n\
\n\
Kindle PW3 desk dashboard.\n\
\n\
  run          freeze the stock UI, show the dashboard until the exit long-press, restore\n\
  watchdog     (internal) restore the stock UI if the primary hangs or dies\n\
  relaunch-wait (internal) after the USB button: relaunch once the host ejects the drive\n\
  book-wait    (internal) after a Bookshelf open: relaunch when the reader closes to the Library\n\
  --help       print this usage and exit\n\
  --build      print the tool-scoped build id and exit\n\
  --version    print the name, semver and build id and exit\n\
\n\
Config /mnt/us/datapad/config.json, logs /mnt/us/datapad/logs/, cache /mnt/us/datapad/cache/.\n";

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Build,
    Version,
    Run,
    Watchdog { pid: i32, heartbeat: String },
    RelaunchWait,
    BookWait(String),
    Usage(String),
}

/// `--help` wins over `--build`, which wins over `--version`, which win over subcommands.
fn decide(args: &[String]) -> Action {
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--help") || has("-h") {
        return Action::Help;
    }
    if has("--build") {
        return Action::Build;
    }
    if has("--version") {
        return Action::Version;
    }
    match args.first().map(String::as_str) {
        Some("run") if args.len() == 1 => Action::Run,
        Some("relaunch-wait") if args.len() == 1 => Action::RelaunchWait,
        Some("book-wait") => match args.get(1) {
            Some(p) if args.len() == 2 && p.starts_with('/') => Action::BookWait(p.clone()),
            _ => Action::Usage("book-wait needs one encoded absolute path".into()),
        },
        Some("watchdog") => {
            let val = |f: &str| {
                args.iter()
                    .position(|a| a == f)
                    .and_then(|i| args.get(i + 1))
                    .cloned()
            };
            match (
                val("--pid").and_then(|p| p.parse().ok()),
                val("--heartbeat"),
            ) {
                (Some(pid), Some(heartbeat)) if pid > 0 => Action::Watchdog { pid, heartbeat },
                _ => Action::Usage("watchdog needs --pid <n> --heartbeat <file>".into()),
            }
        }
        Some(other) => Action::Usage(format!("unknown arguments starting at {other:?}")),
        None => Action::Usage("missing command".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match decide(&args) {
        Action::Help => print!("{USAGE}"),
        Action::Build => println!("{}", env!("FLEET_BUILD_ID")),
        Action::Version => println!("{}", version_line()),
        Action::Run => return ExitCode::from(lifecycle::run() as u8),
        Action::Watchdog { pid, heartbeat } => {
            return ExitCode::from(watchdog::run(pid, &heartbeat) as u8)
        }
        Action::RelaunchWait => return ExitCode::from(relaunch::run() as u8),
        Action::BookWait(p) => return ExitCode::from(bookshelf::run(&p) as u8),
        Action::Usage(m) => {
            eprint!("datapad: {m}\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_has_name_and_semver() {
        assert!(version_line().starts_with(concat!("datapad ", env!("CARGO_PKG_VERSION"), " (")));
    }

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_wins() {
        assert_eq!(decide(&v(&["--build", "--help"])), Action::Help);
        assert_eq!(decide(&v(&["run", "--help"])), Action::Help);
    }

    #[test]
    fn flags_and_commands() {
        assert_eq!(decide(&v(&["--build"])), Action::Build);
        assert_eq!(decide(&v(&["--version"])), Action::Version);
        assert_eq!(decide(&v(&["run"])), Action::Run);
        assert_eq!(decide(&v(&["relaunch-wait"])), Action::RelaunchWait);
        assert_eq!(decide(&v(&["relaunch-wait", "--help"])), Action::Help);
        assert_eq!(decide(&v(&["book-wait", "--help"])), Action::Help);
        assert_eq!(
            decide(&v(&["book-wait", "/mnt/us/documents/A%20b.kfx"])),
            Action::BookWait("/mnt/us/documents/A%20b.kfx".into())
        );
        assert!(matches!(decide(&v(&["book-wait"])), Action::Usage(_)));
        assert!(matches!(decide(&v(&["book-wait", "x"])), Action::Usage(_)));
        assert!(matches!(decide(&v(&[])), Action::Usage(_)));
        assert!(matches!(decide(&v(&["run", "x"])), Action::Usage(_)));
        assert_eq!(
            decide(&v(&["watchdog", "--pid", "42", "--heartbeat", "/tmp/h"])),
            Action::Watchdog {
                pid: 42,
                heartbeat: "/tmp/h".into()
            }
        );
        assert!(matches!(
            decide(&v(&["watchdog", "--pid", "0"])),
            Action::Usage(_)
        ));
    }
}
