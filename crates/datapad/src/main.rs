//! datapad: stub entrypoint. Real behaviour lands in later plans.

use std::process::ExitCode;

const USAGE: &str = "usage: datapad [--help | --build | --version]\n\
\n\
Kindle PW3 desk dashboard (not implemented yet).\n\
\n\
  --help       print this usage and exit\n\
  --build      print the tool-scoped build id and exit\n\
  --version    print the build id and exit\n";

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Build,
    Version,
    Stub,
}

/// `--help` wins over `--build`, which wins over `--version`.
fn decide(args: &[String]) -> Action {
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--help") || has("-h") {
        Action::Help
    } else if has("--build") {
        Action::Build
    } else if has("--version") {
        Action::Version
    } else {
        Action::Stub
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match decide(&args) {
        Action::Help => print!("{USAGE}"),
        Action::Build | Action::Version => println!("{}", env!("FLEET_BUILD_ID")),
        Action::Stub => {
            eprintln!("datapad: not implemented yet");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_wins() {
        assert_eq!(decide(&v(&["--build", "--help"])), Action::Help);
    }

    #[test]
    fn flags_and_stub() {
        assert_eq!(decide(&v(&["--build"])), Action::Build);
        assert_eq!(decide(&v(&["--version"])), Action::Version);
        assert_eq!(decide(&v(&[])), Action::Stub);
    }
}
