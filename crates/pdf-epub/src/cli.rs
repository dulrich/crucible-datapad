//! Command line: pure argument decisions, and the one place that touches files.

use crate::report::Verdict;
use crate::run::{convert, Request};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
pdf-epub: converts a PDF of a prose book to EPUB and reports what needs a look

Usage:
  pdf-epub convert PDF --out DIR [--stem S] [--title T] [--author A] [--keep-index]
  pdf-epub --help | --build | --version

Writes DIR/<stem>/<stem>.epub, DIR/<stem>/<stem>.pdf (the same PDF) and DIR/<stem>.report.txt.
An existing DIR/<stem> is never changed.

  --out DIR      existing directory for the result
  --stem S       name of the book folder and its files (default: name of the PDF)
  --title T      title, instead of the one in the PDF
  --author A     author, instead of the one in the PDF
  --keep-index   keep the printed index

Verdicts: clean (nothing needs a look), check (the report says what to look at), refused
(a scan, a password, an unreadable file or no prose; only the report is written).
Exit codes: 0 book written, 1 error, 2 wrong usage, 3 refused.
";

const WORD_LIST: &str = "/usr/share/dict/words";
const LONGEST_STEM: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub pdf: PathBuf,
    pub out: PathBuf,
    pub stem: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub keep_index: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Help,
    Build,
    Version,
    Convert(Job),
}

/// Refuses names that are no plain, portable file name; never repairs one.
/// Names ending in `.rejected.txt` or `.source-key` are accepted here although
/// `scripts/book-intake.sh` (`stem_problem`) refuses them at intake.
fn check_stem(stem: &str) -> Result<(), String> {
    let bad = if stem.is_empty() {
        "is empty"
    } else if stem.contains('/') {
        "contains a slash"
    } else if stem.chars().any(char::is_control) {
        "contains a control character"
    } else if stem.starts_with(['.', '-']) {
        "starts with a dot or a hyphen"
    } else if stem.trim() != stem {
        "starts or ends with a space"
    } else if stem.len() > LONGEST_STEM {
        "is longer than 200 bytes"
    } else {
        return Ok(());
    };
    Err(format!(
        "the name {stem:?} {bad}; give another one with --stem"
    ))
}

fn stem_of(pdf: &Path) -> Result<String, String> {
    let name = pdf
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the PDF's file name is not UTF-8; give a name with --stem")?;
    let cut = name.len().saturating_sub(4);
    Ok(match name.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case(".pdf") => name[..cut].to_owned(),
        _ => name.to_owned(),
    })
}

/// What the arguments (without the program name) ask for.
pub fn decide(args: &[OsString]) -> Result<Action, String> {
    match args.first().and_then(|a| a.to_str()) {
        Some("--help" | "-h") if args.len() == 1 => return Ok(Action::Help),
        Some("--build") if args.len() == 1 => return Ok(Action::Build),
        Some("--version") if args.len() == 1 => return Ok(Action::Version),
        Some("convert") => {}
        Some(a) => return Err(format!("unexpected argument {a:?}")),
        None => return Err("a command is missing".to_owned()),
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(Action::Help);
    }
    let (mut pdf, mut keep_index) = (None, false);
    let mut values: [(&str, Option<OsString>); 4] = [
        ("--out", None),
        ("--stem", None),
        ("--title", None),
        ("--author", None),
    ];
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        if let Some((name, slot)) = values.iter_mut().find(|(n, _)| a == n) {
            if slot.is_some() {
                return Err(format!("{name} is given twice"));
            }
            let value = rest
                .next()
                .filter(|v| !v.to_string_lossy().starts_with("--"));
            *slot = Some(
                value
                    .ok_or_else(|| format!("{name} needs a value"))?
                    .clone(),
            );
        } else if a == "--keep-index" {
            if keep_index {
                return Err("--keep-index is given twice".to_owned());
            }
            keep_index = true;
        } else if a.to_string_lossy().starts_with('-') {
            return Err(format!("unknown option {a:?}"));
        } else if pdf.replace(PathBuf::from(a)).is_some() {
            return Err("more than one PDF is given".to_owned());
        }
    }
    let [out, stem, title, author] = values;
    let text = |(name, v): (&str, Option<OsString>)| match v.map(OsString::into_string) {
        None => Ok(None),
        Some(Ok(t)) if !t.trim().is_empty() => Ok(Some(t)),
        Some(Ok(_)) => Err(format!("{name} is blank")),
        Some(Err(_)) => Err(format!("{name} is not UTF-8")),
    };
    let pdf = pdf.ok_or("the PDF is missing")?;
    let out = PathBuf::from(out.1.ok_or("--out is missing")?);
    let stem = match text(stem)? {
        Some(s) => s,
        None => stem_of(&pdf)?,
    };
    check_stem(&stem)?;
    Ok(Action::Convert(Job {
        pdf,
        out,
        stem,
        title: text(title)?,
        author: text(author)?,
        keep_index,
    }))
}

/// Removes the unfinished folder on every early return.
struct Unfinished(Option<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_dir_all(p);
        }
    }
}

fn at(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(at(path)(e)),
    }
}

fn write_report(job: &Job, text: &str) -> Result<(), String> {
    let temporary = job
        .out
        .join(format!(".{}.report.{}", job.stem, std::process::id()));
    let path = job.out.join(format!("{}.report.txt", job.stem));
    fs::write(&temporary, text)
        .and_then(|()| fs::rename(&temporary, &path))
        .map_err(|e| {
            let _ = fs::remove_file(&temporary);
            at(&path)(e)
        })
}

/// Runs one conversion; returns the line for standard output and the verdict.
pub fn run(job: &Job, tool: &str) -> Result<(String, Verdict), String> {
    if !job.out.is_dir() {
        return Err(format!("{}: not a directory", job.out.display()));
    }
    let folder = job.out.join(&job.stem);
    if exists(&folder)? {
        return Err(format!(
            "{}: already exists and is not changed",
            folder.display()
        ));
    }
    let pdf = fs::read(&job.pdf).map_err(at(&job.pdf))?;
    let words = fs::read(WORD_LIST)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    let outcome = convert(
        &pdf,
        &Request {
            stem: &job.stem,
            title: job.title.as_deref(),
            author: job.author.as_deref(),
            keep_index: job.keep_index,
            word_list: words.as_deref(),
            tool,
        },
    )?;
    if let Some(epub) = &outcome.epub {
        let temporary = job
            .out
            .join(format!(".{}.{}", job.stem, std::process::id()));
        fs::create_dir(&temporary).map_err(at(&temporary))?;
        let mut unfinished = Unfinished(Some(temporary.clone()));
        for (ending, bytes) in [("epub", epub), ("pdf", &pdf)] {
            let path = temporary.join(format!("{}.{ending}", job.stem));
            fs::write(&path, bytes).map_err(at(&path))?;
        }
        write_report(job, &outcome.report)?;
        // A rename would replace an empty folder that appeared in the meantime.
        if exists(&folder)? {
            return Err(format!(
                "{}: already exists and is not changed",
                folder.display()
            ));
        }
        fs::rename(&temporary, &folder).map_err(at(&folder))?;
        unfinished.0 = None;
    } else {
        write_report(job, &outcome.report)?;
    }
    let n = outcome.reasons.len();
    let line = format!(
        "{} {} ({n} {})",
        outcome.verdict,
        job.stem,
        if n == 1 { "reason" } else { "reasons" }
    );
    Ok((line, outcome.verdict))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The converter takes these; `scripts/book-intake.sh` (`stem_problem`) refuses them.
    #[test]
    fn intake_only_endings_are_accepted_here() {
        assert_eq!(check_stem("book.rejected.txt"), Ok(()));
        assert_eq!(check_stem("book.source-key"), Ok(()));
    }
}
