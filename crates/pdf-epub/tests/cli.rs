//! The command: arguments, files, exit codes.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/text.rs"]
mod text;

use pdf_epub::cli::{decide, Action};
use pdf_epub::run::sha256_hex;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use text::{pdf, Setup, Sheet};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("pdf-epub-cli-{}-{name}", std::process::id()));
        fs::create_dir_all(p.join("out")).unwrap();
        Folder(p)
    }

    /// Names in the output folder, sorted.
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.0.join("out"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pdf-epub"))
        .args(args)
        .output()
        .unwrap()
}

fn convert(pdf: &Path, out: &Path, more: &[&str]) -> Output {
    let mut args = vec![
        "convert",
        pdf.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    args.extend(more);
    run(&args)
}

fn sample() -> Vec<u8> {
    let mut s = Sheet::new();
    s.title("One").prose(0, 6);
    let setup = Setup {
        outline: vec![("One", 0)],
        ..Setup::default()
    };
    pdf(&[s], &setup)
}

#[test]
fn a_conversion_writes_the_folder_and_the_report() {
    let f = Folder::new("write");
    let (source, out) = (f.0.join("My Book.PDF"), f.0.join("out"));
    fs::write(&source, sample()).unwrap();
    let o = convert(&source, &out, &[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(
        String::from_utf8(o.stdout).unwrap(),
        "clean My Book (0 reasons)\n"
    );
    assert_eq!(f.names(), ["My Book", "My Book.report.txt"]);
    assert_eq!(fs::read_dir(out.join("My Book")).unwrap().count(), 2);
    let copy = fs::read(out.join("My Book/My Book.pdf")).unwrap();
    assert_eq!(copy, sample());
    let epub = fs::read(out.join("My Book/My Book.epub")).unwrap();
    let report = fs::read_to_string(out.join("My Book.report.txt")).unwrap();
    let version = String::from_utf8(run(&["--version"]).stdout).unwrap();
    let head: Vec<&str> = report.lines().take(7).collect();
    assert_eq!(
        head,
        [
            "pdf-epub-report: 1",
            "verdict: clean",
            "stem: My Book",
            &format!("pdf-sha256: {}", sha256_hex(&copy)),
            &format!("epub-sha256: {}", sha256_hex(&epub)),
            &format!("tool: {}", version.trim_end()),
            "",
        ]
    );
    assert!(!report.contains(f.0.to_str().unwrap()));

    // The folder is never changed, and neither is its report.
    fs::write(out.join("My Book.report.txt"), "mine").unwrap();
    let o = convert(&source, &out, &[]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(out.join("My Book.report.txt")).unwrap(),
        "mine"
    );

    // The same input gives the same bytes.
    fs::remove_dir_all(out.join("My Book")).unwrap();
    assert_eq!(convert(&source, &out, &[]).status.code(), Some(0));
    assert_eq!(fs::read(out.join("My Book/My Book.epub")).unwrap(), epub);
    assert_eq!(
        fs::read_to_string(out.join("My Book.report.txt")).unwrap(),
        report
    );
}

#[test]
fn a_refused_pdf_leaves_only_the_report() {
    let f = Folder::new("refused");
    let (source, out) = (f.0.join("scan.pdf"), f.0.join("out"));
    fs::write(&source, "no PDF at all").unwrap();
    let o = convert(&source, &out, &["--stem", "other"]);
    assert_eq!(o.status.code(), Some(3), "{o:?}");
    assert_eq!(f.names(), ["other.report.txt"]);
    let report = fs::read_to_string(out.join("other.report.txt")).unwrap();
    assert!(report.starts_with("pdf-epub-report: 1\nverdict: refused\nstem: other\n"));
    assert!(report.contains("\nepub-sha256: -\n"));
    // A later good run replaces the report.
    fs::write(&source, sample()).unwrap();
    assert_eq!(
        convert(&source, &out, &["--stem", "other"]).status.code(),
        Some(0)
    );
    assert_eq!(f.names(), ["other", "other.report.txt"]);
}

#[test]
fn information_options_answer_on_stdout() {
    for (arg, start) in [
        ("--help", "pdf-epub: "),
        ("-h", "pdf-epub: "),
        ("--version", "pdf-epub "),
        ("--build", ""),
    ] {
        let o = run(&[arg]);
        assert!(o.status.success() && o.stderr.is_empty(), "{arg}");
        assert!(
            !o.stdout.is_empty() && o.stdout.starts_with(start.as_bytes()),
            "{arg}"
        );
    }
}

fn args(a: &[&str]) -> Vec<OsString> {
    a.iter().map(OsString::from).collect()
}

#[test]
fn stems_are_taken_from_the_file_or_refused() {
    let stem = |a: &[&str]| match decide(&args(a)) {
        Ok(Action::Convert(j)) => Ok(j.stem),
        Ok(a) => panic!("{a:?}"),
        Err(e) => Err(e),
    };
    assert_eq!(
        stem(&["convert", "a/b.c.Pdf", "--out", "o"]).unwrap(),
        "b.c"
    );
    assert_eq!(stem(&["convert", "é.pdf", "--out", "o"]).unwrap(), "é");
    for bad in ["a/b", "a\nb", ".a", "-a", " a", "a ", &"x".repeat(201)] {
        assert!(
            stem(&["convert", "x.pdf", "--out", "o", "--stem", bad]).is_err(),
            "{bad:?}"
        );
    }
    assert!(stem(&["convert", ".pdf", "--out", "o"]).is_err());
}

#[test]
fn wrong_usage_is_an_error() {
    let cases: [&[&str]; 10] = [
        &[],
        &["other"],
        &["convert", "x.pdf"],
        &["convert", "--out", "o"],
        &["convert", "x.pdf", "y.pdf", "--out", "o"],
        &["convert", "x.pdf", "--out"],
        &["convert", "x.pdf", "--out", "o", "--out", "p"],
        &["convert", "x.pdf", "--out", "o", "--title", " "],
        &[
            "convert",
            "x.pdf",
            "--out",
            "o",
            "--keep-index",
            "--keep-index",
        ],
        &["convert", "x.pdf", "--out", "o", "--verbose"],
    ];
    for c in cases {
        assert!(decide(&args(c)).is_err(), "{c:?}");
    }
    assert_eq!(run(&["convert"]).status.code(), Some(2));
}
