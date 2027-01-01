//! `pdf-epub` entrypoint.

use pdf_epub::cli::{decide, run, Action, USAGE};
use pdf_epub::report::Verdict;
use std::ffi::OsString;
use std::process::ExitCode;

const BUILD_ID: &str = env!("FLEET_BUILD_ID");

fn version_line() -> String {
    format!("pdf-epub {} ({BUILD_ID})", env!("CARGO_PKG_VERSION"))
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match decide(&args) {
        Ok(Action::Help) => print!("{USAGE}"),
        Ok(Action::Build) => println!("{BUILD_ID}"),
        Ok(Action::Version) => println!("{}", version_line()),
        Ok(Action::Convert(job)) => match run(&job, &version_line()) {
            Ok((line, verdict)) => {
                println!("{line}");
                if verdict == Verdict::Refused {
                    return ExitCode::from(3);
                }
            }
            Err(e) => {
                eprintln!("pdf-epub: {e}");
                return ExitCode::FAILURE;
            }
        },
        Err(e) => {
            eprintln!("pdf-epub: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
