//! Command-line decisions as pure functions (tested without touching the process environment).

use crate::annotate::{
    check_loopback, AnnotateOpts, DEFAULT_BIND as ANNOTATE_BIND, DEFAULT_LLM_MODEL, DEFAULT_LLM_URL,
};
use crate::bundle::{default_sources, parse_source, Source};
use std::path::PathBuf;

pub const USAGE: &str = "usage: datapad-feed serve [--bind ADDR:PORT] [--vault DIR] [--token-file PATH] [--socket PATH] [--fleet-url URL] [--gallery DIR] [--books DIR] [--quote-window N] [--fortunes DIR] [--source SPEC]...\n\
\x20      datapad-feed probe-books [--books DIR]\n\
\x20      datapad-feed image-trial SRC... --out DIR\n\
\x20      datapad-feed annotate [--gallery DIR] [--bind ADDR:PORT] [--llm-url URL] [--llm-model NAME]\n\
\x20      datapad-feed [--help | --build | --version]\n\
\n\
Serves the unread reading lists from the crucible-vault daemon as bearer-authenticated JSON for\n\
the Kindle datapad: GET /reading/index.json and GET /reading/<id>.json, and\n\
POST /reading/<id>/read {\"read\":true|false} (writes the note's `read` frontmatter through the daemon),\n\
GET /fleet.json (a short Command Center fleet summary, cached 30 s), and the away-screen assets\n\
GET /away/index.json (gallery entries + 3-2-1 quotes from daily notes and <vault>/quotes/<collection>/<yyyy-mm-dd>.md) and GET /away/<id>/<portrait|landscape>.pgm,\n\
and the EPUB library: GET /books/collections.json (names and book counts),\n\
GET /books/list.json?collection=NAME&sort=author|title&offset=N&limit=N&q=WORDS (a page of at most 64 books, all\n\
parameters optional), GET /books/lookup.json?ids=ID,ID... (at most 64 ids), and /books/<id>/<rev>/book.json,\n\
/books/<id>/<rev>/<n>.json and /books/<id>/<rev>/img/<n>.pgm (rev-pinned: a stale rev is 404).\n\
Every books route is 503 until the first library scan has finished.\n\
\n\
  --source SPEC    a reading source, repeatable: '<view file>#<view name>[|day][|created-desc][|queue=NAME]'\n\
                   (day: run on today's day note only; created-desc: newest first;\n\
                   queue=today|works|backlog tags the entries, a path in several sources keeps the\n\
                   highest of today > works > backlog; no queue= leaves them untagged).\n\
                   Default: 'monthly-reading#Unread|created-desc|queue=backlog',\n\
                   'daily-reading-list#Reading List|day|queue=today', 'works#Unread|queue=works'\n\
                   (merged in that order, deduplicated by note path)\n\
\n\
  serve            run the exporter (foreground)\n\
  --bind           listen address (default 0.0.0.0:4791)\n\
  --vault DIR      vault root (default: the root the cv daemon reports)\n\
  --token-file     bearer token file, mode 0600 (default $XDG_CONFIG_HOME/datapad-feed/token)\n\
  --socket PATH    cv daemon socket (default $CV_SOCKET, else $XDG_RUNTIME_DIR/crucible-vault/daemon.sock)\n\
  --fleet-url URL  Command Center fleet endpoint; polled every 30 s only when given (without it /fleet.json is 503)\n\
  --gallery DIR    away gallery images, png/jpg/webp/gif or panel-sized P5 pgm, first 48 by name\n\
                   (default $HOME/Pictures/datapad-gallery; missing = empty gallery)\n\
  --quote-window N  quotes served per day per quote set, rotating daily (default 0 = all)\n\
  --fortunes DIR   fortune files, one quote set each ('%'-separated entries, '-- Name' attribution)\n\
                   (default $XDG_CONFIG_HOME/datapad-feed/fortunes, else $HOME/.config/datapad-feed/fortunes;\n\
                   missing = no fortune sets)\n\
  --books DIR      EPUB library dir (default $DATAPAD_FEED_BOOKS, else\n\
                   $XDG_DATA_HOME/datapad-feed/books, else $HOME/.local/share/datapad-feed/books;\n\
                   missing or unreadable = 404 on every books route)\n\
  probe-books      parse every EPUB under --books (recursive, without originals/) and print per book:\n\
                   sections, chars, images, TOC entries, note refs, notes, unresolved TOC/note refs and\n\
                   parse errors, then the duplicate and the failed files and totals\n\
  probe-views      print per-view row counts from the cv daemon (aggregate counts only)\n\
  image-trial      write DIR/<name>-trial.pgm per SRC: a 1072x1448 sheet tiling 6 e-ink encoder variants\n\
                   (r1c1 = the 0.1.x encode, r3c2 = the default) and print a legend of tile position -> options\n\
  --out DIR        image-trial output directory (required)\n\
  annotate         serve the away-gallery annotation page (regions, quotiness, landscape crop; saves\n\
                   gallery.json atomically) on loopback only and pre-label with a local vision model\n\
                   (--bind default 127.0.0.1:4792, loopback IPs only; --gallery as for serve;\n\
                   --llm-url default http://127.0.0.1:4811, http only;\n\
                   --llm-model default qwen4-35b-a3b-iq2xxs-kvq8)\n\
  --help           print this usage and exit\n\
  --build          print the tool-scoped build id and exit\n\
  --version        print the name, semver and build id and exit\n";

pub const DEFAULT_BIND: &str = "0.0.0.0:4791";

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Help,
    Build,
    Version,
    Serve(ServeOpts),
    Probe {
        socket: PathBuf,
        sources: Vec<Source>,
    },
    ImageTrial {
        sources: Vec<PathBuf>,
        out: PathBuf,
    },
    Annotate(AnnotateOpts),
    ProbeBooks {
        books: PathBuf,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ServeOpts {
    pub sources: Vec<Source>,
    pub bind: String,
    pub vault: Option<PathBuf>,
    pub token_file: PathBuf,
    pub socket: PathBuf,
    pub fleet_url: Option<String>,
    pub gallery: PathBuf,
    pub books: PathBuf,
    pub quote_window: usize,
    pub fortunes: PathBuf,
}

/// Process environment the defaults derive from.
#[derive(Debug, Default, Clone)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub cv_socket: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub books_dir: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Env {
        let get = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Env {
            home: get("HOME"),
            xdg_config_home: get("XDG_CONFIG_HOME"),
            xdg_runtime_dir: get("XDG_RUNTIME_DIR"),
            cv_socket: get("CV_SOCKET"),
            xdg_data_home: get("XDG_DATA_HOME"),
            books_dir: get("DATAPAD_FEED_BOOKS"),
        }
    }

    fn socket(&self) -> Result<PathBuf, String> {
        if let Some(s) = &self.cv_socket {
            return Ok(s.clone());
        }
        self.xdg_runtime_dir
            .as_ref()
            .map(|r| r.join("crucible-vault/daemon.sock"))
            .ok_or_else(|| "no cv socket: set CV_SOCKET, XDG_RUNTIME_DIR or --socket".into())
    }

    fn token_file(&self) -> Result<PathBuf, String> {
        if let Some(x) = &self.xdg_config_home {
            return Ok(x.join("datapad-feed/token"));
        }
        self.home
            .as_ref()
            .map(|h| h.join(".config/datapad-feed/token"))
            .ok_or_else(|| "no token file: set XDG_CONFIG_HOME, HOME or --token-file".into())
    }

    fn books(&self) -> Result<PathBuf, String> {
        if let Some(b) = &self.books_dir {
            return Ok(b.clone());
        }
        if let Some(x) = &self.xdg_data_home {
            return Ok(x.join("datapad-feed/books"));
        }
        self.home
            .as_ref()
            .map(|h| h.join(".local/share/datapad-feed/books"))
            .ok_or_else(|| {
                "no books dir: set DATAPAD_FEED_BOOKS, XDG_DATA_HOME, HOME or --books".into()
            })
    }

    fn fortunes(&self) -> Result<PathBuf, String> {
        if let Some(x) = &self.xdg_config_home {
            return Ok(x.join("datapad-feed/fortunes"));
        }
        self.home
            .as_ref()
            .map(|h| h.join(".config/datapad-feed/fortunes"))
            .ok_or_else(|| "no fortunes dir: set XDG_CONFIG_HOME, HOME or --fortunes".into())
    }

    fn gallery(&self) -> Result<PathBuf, String> {
        self.home
            .as_ref()
            .map(|h| h.join("Pictures/datapad-gallery"))
            .ok_or_else(|| "no gallery dir: set HOME or --gallery".into())
    }
}

/// `image-trial SRC... --out DIR`: positional sources, required `--out`, nothing else.
fn parse_trial(rest: &[String]) -> Result<Action, String> {
    let mut sources = Vec::new();
    let mut out = None;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if a == "--out" {
            let v = it.next().ok_or("--out needs a value")?;
            out = Some(PathBuf::from(v));
        } else if a.starts_with('-') {
            return Err(format!(
                "image-trial accepts only SRC... and --out (got {a:?})"
            ));
        } else {
            sources.push(PathBuf::from(a));
        }
    }
    if sources.is_empty() {
        return Err("image-trial needs at least one source image".into());
    }
    let out = out.ok_or("image-trial needs --out DIR")?;
    Ok(Action::ImageTrial { sources, out })
}

/// One subcommand's parsed `--flag value` pairs (a repeat: last wins); `--source` repeats.
struct Flags {
    vals: Vec<(String, String)>,
    sources: Vec<Source>,
}

impl Flags {
    /// The `--source` specs, else the defaults.
    fn sources_or_default(&self) -> Vec<Source> {
        if self.sources.is_empty() {
            default_sources()
        } else {
            self.sources.clone()
        }
    }

    fn get(&self, name: &str) -> Option<String> {
        self.vals
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
}

/// Parses `rest` against one subcommand's flag `table`: every flag takes a value; anything
/// else (an unknown flag, another subcommand's flag, a stray word) is `unknown(arg)`.
fn parse_flags(
    rest: &[String],
    table: &[&str],
    unknown: &dyn Fn(&str) -> String,
) -> Result<Flags, String> {
    let mut flags = Flags {
        vals: Vec::new(),
        sources: Vec::new(),
    };
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        if !table.contains(&flag.as_str()) {
            return Err(unknown(flag));
        }
        let val = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if flag == "--source" {
            flags.sources.push(parse_source(val)?);
        } else {
            flags.vals.push((flag.clone(), val.clone()));
        }
    }
    Ok(flags)
}

const ANNOTATE_FLAGS: &[&str] = &["--gallery", "--bind", "--llm-url", "--llm-model"];
const SERVE_FLAGS: &[&str] = &[
    "--bind",
    "--vault",
    "--token-file",
    "--socket",
    "--fleet-url",
    "--gallery",
    "--books",
    "--quote-window",
    "--fortunes",
    "--source",
];
const PROBE_VIEWS_FLAGS: &[&str] = &["--socket", "--source"];
const PROBE_BOOKS_FLAGS: &[&str] = &["--books"];

/// `annotate [--gallery DIR] [--bind ADDR:PORT] [--llm-url URL] [--llm-model NAME]`.
fn parse_annotate(rest: &[String], env: &Env) -> Result<Action, String> {
    let f = parse_flags(rest, ANNOTATE_FLAGS, &|a| {
        format!("annotate: unknown argument {a:?}")
    })?;
    let bind = f.get("--bind").unwrap_or_else(|| ANNOTATE_BIND.to_string());
    check_loopback(&bind)?;
    let llm_url = f
        .get("--llm-url")
        .unwrap_or_else(|| DEFAULT_LLM_URL.to_string());
    crate::annotate::check_llm_url(&llm_url)?;
    Ok(Action::Annotate(AnnotateOpts {
        gallery: match f.get("--gallery") {
            Some(g) => PathBuf::from(g),
            None => env.gallery()?,
        },
        bind,
        llm_url,
        llm_model: f
            .get("--llm-model")
            .unwrap_or_else(|| DEFAULT_LLM_MODEL.to_string()),
    }))
}

/// `probe-books [--books DIR]`; nothing else, `--books` at most once.
fn parse_probe_books(rest: &[String], env: &Env) -> Result<Action, String> {
    let bad = || "probe-books accepts only --books DIR".to_string();
    let f = parse_flags(rest, PROBE_BOOKS_FLAGS, &|_| bad()).map_err(|_| bad())?;
    if f.vals.len() > 1 {
        return Err(bad());
    }
    Ok(Action::ProbeBooks {
        books: match f.get("--books") {
            Some(b) => PathBuf::from(b),
            None => env.books()?,
        },
    })
}

/// `probe-views [--socket PATH] [--source SPEC]...`; a `serve` flag is named as unsupported.
fn parse_probe_views(rest: &[String], env: &Env) -> Result<Action, String> {
    let f = parse_flags(rest, PROBE_VIEWS_FLAGS, &|a| {
        if SERVE_FLAGS.contains(&a) {
            "probe-views accepts only --socket and --source".to_string()
        } else {
            format!("unknown argument {a:?}")
        }
    })?;
    Ok(Action::Probe {
        sources: f.sources_or_default(),
        socket: match f.get("--socket") {
            Some(s) => PathBuf::from(s),
            None => env.socket()?,
        },
    })
}

/// `serve [--bind ADDR:PORT] [--vault DIR] [--token-file PATH] [--socket PATH] [--fleet-url URL]
/// [--gallery DIR] [--books DIR] [--quote-window N] [--fortunes DIR] [--source SPEC]...`.
fn parse_serve(rest: &[String], env: &Env) -> Result<Action, String> {
    let f = parse_flags(rest, SERVE_FLAGS, &|a| format!("unknown argument {a:?}"))?;
    let quote_window = match f.get("--quote-window") {
        None => crate::away::DEFAULT_QUOTE_WINDOW,
        Some(n) => n
            .parse::<usize>()
            .map_err(|_| "--quote-window needs a non-negative integer".to_string())?,
    };
    Ok(Action::Serve(ServeOpts {
        sources: f.sources_or_default(),
        bind: f.get("--bind").unwrap_or_else(|| DEFAULT_BIND.to_string()),
        vault: f.get("--vault").map(PathBuf::from),
        token_file: match f.get("--token-file") {
            Some(t) => PathBuf::from(t),
            None => env.token_file()?,
        },
        socket: match f.get("--socket") {
            Some(s) => PathBuf::from(s),
            None => env.socket()?,
        },
        fleet_url: f.get("--fleet-url"),
        gallery: match f.get("--gallery") {
            Some(g) => PathBuf::from(g),
            None => env.gallery()?,
        },
        books: match f.get("--books") {
            Some(b) => PathBuf::from(b),
            None => env.books()?,
        },
        quote_window,
        fortunes: match f.get("--fortunes") {
            Some(d) => PathBuf::from(d),
            None => env.fortunes()?,
        },
    }))
}

/// `--help` wins over `--build`, which wins over `--version`, which win over any subcommand.
pub fn decide(args: &[String], env: &Env) -> Result<Action, String> {
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--help") || has("-h") {
        return Ok(Action::Help);
    }
    if has("--build") {
        return Ok(Action::Build);
    }
    if has("--version") {
        return Ok(Action::Version);
    }
    let (cmd, rest) = args
        .split_first()
        .ok_or_else(|| "missing subcommand (try --help)".to_string())?;
    match cmd.as_str() {
        "image-trial" => parse_trial(rest),
        "annotate" => parse_annotate(rest, env),
        "probe-books" => parse_probe_books(rest, env),
        "probe-views" => parse_probe_views(rest, env),
        "serve" => parse_serve(rest, env),
        other => Err(format!("unknown subcommand {other:?} (try --help)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn env() -> Env {
        Env {
            home: Some("/h".into()),
            xdg_config_home: None,
            xdg_runtime_dir: Some("/run/u".into()),
            cv_socket: None,
            xdg_data_home: None,
            books_dir: None,
        }
    }

    #[test]
    fn flags_precedence() {
        assert_eq!(
            decide(&v(&["serve", "--build", "--help"]), &env()),
            Ok(Action::Help)
        );
        assert_eq!(
            decide(&v(&["--version", "--build"]), &env()),
            Ok(Action::Build)
        );
        assert_eq!(decide(&v(&["--version"]), &env()), Ok(Action::Version));
    }

    #[test]
    fn serve_defaults_and_overrides() {
        let Ok(Action::Serve(o)) = decide(&v(&["serve"]), &env()) else {
            panic!()
        };
        assert_eq!(o.bind, DEFAULT_BIND);
        assert_eq!(o.token_file, PathBuf::from("/h/.config/datapad-feed/token"));
        assert_eq!(o.socket, PathBuf::from("/run/u/crucible-vault/daemon.sock"));
        assert_eq!(o.vault, None);
        assert_eq!(o.fleet_url, None);
        assert_eq!(o.gallery, PathBuf::from("/h/Pictures/datapad-gallery"));
        let Ok(Action::Serve(o)) = decide(&v(&["serve", "--gallery", "/g"]), &env()) else {
            panic!()
        };
        assert_eq!(o.gallery, PathBuf::from("/g"));
        let Ok(Action::Serve(o)) = decide(
            &v(&[
                "serve",
                "--bind",
                "127.0.0.1:1",
                "--vault",
                "/v",
                "--token-file",
                "/t",
                "--socket",
                "/s",
            ]),
            &env(),
        ) else {
            panic!()
        };
        assert_eq!(o.bind, "127.0.0.1:1");
        assert_eq!(o.vault, Some("/v".into()));
        assert_eq!(o.token_file, PathBuf::from("/t"));
        assert_eq!(o.socket, PathBuf::from("/s"));
    }

    #[test]
    fn fortunes_dir_default_and_override() {
        let Ok(Action::Serve(o)) = decide(&v(&["serve"]), &env()) else {
            panic!()
        };
        assert_eq!(
            o.fortunes,
            PathBuf::from("/h/.config/datapad-feed/fortunes")
        );
        let xdg = Env {
            xdg_config_home: Some("/x".into()),
            ..env()
        };
        let Ok(Action::Serve(o)) = decide(&v(&["serve"]), &xdg) else {
            panic!()
        };
        assert_eq!(o.fortunes, PathBuf::from("/x/datapad-feed/fortunes"));
        let Ok(Action::Serve(o)) = decide(&v(&["serve", "--fortunes", "/f"]), &xdg) else {
            panic!()
        };
        assert_eq!(o.fortunes, PathBuf::from("/f"));
    }

    #[test]
    fn quote_window_flag() {
        let get = |a: &[&str]| decide(&v(a), &env());
        let Ok(Action::Serve(o)) = get(&["serve"]) else {
            panic!()
        };
        assert_eq!(o.quote_window, 0);
        let Ok(Action::Serve(o)) = get(&["serve", "--quote-window", "7"]) else {
            panic!()
        };
        assert_eq!(o.quote_window, 7);
        let Ok(Action::Serve(o)) = get(&["serve", "--quote-window", "0"]) else {
            panic!()
        };
        assert_eq!(o.quote_window, 0);
        for bad in ["-1", "abc", "", "1.5"] {
            assert_eq!(
                get(&["serve", "--quote-window", bad]),
                Err("--quote-window needs a non-negative integer".to_string()),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn books_args() {
        let Ok(Action::Serve(o)) = decide(&v(&["serve"]), &env()) else {
            panic!()
        };
        assert_eq!(o.books, PathBuf::from("/h/.local/share/datapad-feed/books"));
        let Ok(Action::Serve(o)) = decide(&v(&["serve", "--books", "/b"]), &env()) else {
            panic!()
        };
        assert_eq!(o.books, PathBuf::from("/b"));
        assert_eq!(
            decide(&v(&["probe-books"]), &env()),
            Ok(Action::ProbeBooks {
                books: "/h/.local/share/datapad-feed/books".into()
            })
        );
        assert_eq!(
            decide(&v(&["probe-books", "--books", "/b"]), &env()),
            Ok(Action::ProbeBooks { books: "/b".into() })
        );
        assert!(decide(&v(&["probe-books", "--books"]), &env()).is_err());
        assert!(decide(&v(&["probe-books", "--bind", "x"]), &env()).is_err());
        assert!(decide(&v(&["probe-views", "--books", "/b"]), &env()).is_err());
        assert!(decide(&v(&["serve", "--books"]), &env()).is_err());
    }

    #[test]
    fn books_dir_resolution() {
        let books = |args: &[&str], e: &Env| match decide(&v(args), e) {
            Ok(Action::Serve(o)) => Ok(o.books),
            Ok(Action::ProbeBooks { books }) => Ok(books),
            other => Err(format!("{other:?}")),
        };
        let full = Env {
            xdg_data_home: Some("/x".into()),
            books_dir: Some("/e".into()),
            ..env()
        };
        // flag beats env, for both subcommands
        assert_eq!(books(&["serve", "--books", "/f"], &full), Ok("/f".into()));
        assert_eq!(
            books(&["probe-books", "--books", "/f"], &full),
            Ok("/f".into())
        );
        // DATAPAD_FEED_BOOKS beats XDG_DATA_HOME
        assert_eq!(books(&["serve"], &full), Ok("/e".into()));
        assert_eq!(books(&["probe-books"], &full), Ok("/e".into()));
        // XDG_DATA_HOME beats HOME
        let xdg = Env {
            books_dir: None,
            ..full.clone()
        };
        assert_eq!(books(&["serve"], &xdg), Ok("/x/datapad-feed/books".into()));
        // HOME fallback
        assert_eq!(
            books(&["serve"], &env()),
            Ok("/h/.local/share/datapad-feed/books".into())
        );
        // nothing set: an error naming the knobs (a flag still works)
        let none = Env {
            home: None,
            ..env()
        };
        let err = books(&["probe-books"], &none).unwrap_err();
        assert!(
            err.contains("DATAPAD_FEED_BOOKS") && err.contains("--books"),
            "{err}"
        );
        assert_eq!(
            books(&["probe-books", "--books", "/f"], &none),
            Ok("/f".into())
        );
    }

    #[test]
    fn errors() {
        assert!(decide(&v(&[]), &env()).is_err());
        assert!(decide(&v(&["frob"]), &env()).is_err());
        assert!(decide(&v(&["serve", "--bind"]), &env()).is_err());
        assert!(decide(&v(&["serve", "--nope", "x"]), &env()).is_err());
        assert!(decide(&v(&["probe-views", "--bind", "x"]), &env()).is_err());
    }

    #[test]
    fn image_trial_args() {
        assert_eq!(
            decide(
                &v(&["image-trial", "a.png", "--out", "/o", "b.jpg"]),
                &env()
            ),
            Ok(Action::ImageTrial {
                sources: vec!["a.png".into(), "b.jpg".into()],
                out: "/o".into()
            })
        );
        assert!(decide(&v(&["image-trial", "a.png"]), &env()).is_err());
        assert!(decide(&v(&["image-trial", "--out", "/o"]), &env()).is_err());
        assert!(decide(&v(&["image-trial", "a.png", "--out"]), &env()).is_err());
        assert!(decide(
            &v(&["image-trial", "a.png", "--out", "/o", "--bind", "x"]),
            &env()
        )
        .is_err());
    }

    #[test]
    fn annotate_args() {
        let Ok(Action::Annotate(o)) = decide(&v(&["annotate"]), &env()) else {
            panic!()
        };
        assert_eq!(o.gallery, PathBuf::from("/h/Pictures/datapad-gallery"));
        assert_eq!(o.bind, "127.0.0.1:4792");
        assert_eq!(o.llm_url, "http://127.0.0.1:4811");
        assert_eq!(o.llm_model, "qwen4-35b-a3b-iq2xxs-kvq8");
        let Ok(Action::Annotate(o)) = decide(
            &v(&[
                "annotate",
                "--gallery",
                "/g",
                "--bind",
                "[::1]:9",
                "--llm-url",
                "http://h:1",
                "--llm-model",
                "m",
            ]),
            &env(),
        ) else {
            panic!()
        };
        assert_eq!((o.gallery, o.bind.as_str()), ("/g".into(), "[::1]:9"));
        assert_eq!(
            (o.llm_url.as_str(), o.llm_model.as_str()),
            ("http://h:1", "m")
        );
        assert!(decide(&v(&["annotate", "--bind", "0.0.0.0:4792"]), &env()).is_err());
        assert!(decide(&v(&["annotate", "--bind", "192.0.2.5:1"]), &env()).is_err());
        assert!(decide(&v(&["annotate", "--llm-url", "https://h"]), &env()).is_err());
        assert!(decide(&v(&["annotate", "--source", "x"]), &env()).is_err());
        assert!(decide(&v(&["annotate", "--bind"]), &env()).is_err());
    }
}
