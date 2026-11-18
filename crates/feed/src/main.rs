//! datapad-feed entrypoint (host-only exporter).

use datapad_feed::bundle::NoteCache;
use datapad_feed::cli::{decide, Action, Env, ServeOpts, USAGE};
use datapad_feed::cv::{self, watch_forever, Changes};
use datapad_feed::{auth, away, books, fetch_bundle, http, probe_views};
use feeds::cache::now_secs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn serve(o: ServeOpts) -> Result<(), String> {
    let token = auth::load_token(&o.token_file)?;
    let listener = TcpListener::bind(&o.bind).map_err(|e| format!("bind {}: {e}", o.bind))?;
    eprintln!("datapad-feed: listening on {}", o.bind);
    let (socket, vault, sources) = (o.socket, o.vault, o.sources);
    let fleet_slot: http::FleetSlot = Arc::new(Mutex::new(None));
    let fleet = http::Fleet::new(
        http::Fleet::upstream(o.fleet_url),
        Box::new(now_secs),
        http::FLEET_TTL_SECS,
        fleet_slot.clone(),
    );
    std::thread::Builder::new()
        .name("fleet-producer".into())
        .spawn(move || fleet.run(Duration::from_secs(http::FLEET_TTL_SECS)))
        .map_err(|e| format!("spawn fleet producer: {e}"))?;
    let slot: http::Slot = Arc::new(Mutex::new(None));
    let changes = Arc::new(Changes::default());
    let (watch_socket, watch) = (socket.clone(), changes.clone());
    std::thread::Builder::new()
        .name("cv-watch".into())
        .spawn(move || watch_forever(&watch_socket, &watch))
        .map_err(|e| format!("spawn watcher: {e}"))?;
    let away_slot: away::AwaySlot = Arc::new(Mutex::new(None));
    let (away_socket, away_vault, away_out) = (socket.clone(), vault.clone(), away_slot.clone());
    let (gallery, quote_window) = (o.gallery, o.quote_window);
    eprintln!("datapad-feed: away gallery {}", gallery.display());
    std::thread::Builder::new()
        .name("away-builder".into())
        .spawn(move || {
            // quotes need a vault root: --vault, else the daemon's (none while it is down)
            let resolve = move || {
                away_vault.clone().or_else(|| {
                    cv::Client::connect(&away_socket)
                        .ok()
                        .and_then(|c| c.vault_root.map(PathBuf::from))
                })
            };
            away::run_builder(gallery, resolve, away_out, away::AWAY_POLL, quote_window)
        })
        .map_err(|e| format!("spawn away builder: {e}"))?;
    eprintln!("datapad-feed: books dir {}", o.books.display());
    let library = Arc::new(books::Library::new(o.books));
    let poll = library.clone();
    std::thread::Builder::new()
        .name("books-scan".into())
        .spawn(move || poll.run(http::POLL))
        .map_err(|e| format!("spawn books scanner: {e}"))?;
    let images = http::Images::default()
        .spawn_warmer()
        .map_err(|e| format!("spawn image warmer: {e}"))?;
    let mut cache = NoteCache::default();
    let builder = http::Builder::new(
        Box::new(move |now| {
            let b = fetch_bundle(&socket, vault.as_deref(), &sources, now, &mut cache);
            eprintln!(
                "datapad-feed: notes reused {}, rendered {}",
                cache.reused, cache.rendered
            );
            b
        }),
        Box::new(move || changes.probe()),
        Box::new(now_secs),
        http::TTL_SECS,
        slot.clone(),
    )
    .with_images(images.clone());
    std::thread::Builder::new()
        .name("bundle-builder".into())
        .spawn(move || builder.run(http::POLL))
        .map_err(|e| format!("spawn builder: {e}"))?;
    http::Server::new(token, slot)
        .with_fleet(fleet_slot)
        .with_away(away_slot)
        .with_images(images)
        .with_books(library)
        .serve(&listener);
    Ok(())
}

/// `datapad-feed <semver> (<build id>)`.
fn version_line() -> String {
    format!(
        "datapad-feed {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("FLEET_BUILD_ID")
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match decide(&args, &Env::from_process()) {
        Ok(Action::Help) => {
            print!("{USAGE}");
            Ok(())
        }
        Ok(Action::Build) => {
            println!("{}", env!("FLEET_BUILD_ID"));
            Ok(())
        }
        Ok(Action::Version) => {
            println!("{}", version_line());
            Ok(())
        }
        Ok(Action::Serve(o)) => serve(o),
        Ok(Action::Probe { socket, sources }) => {
            probe_views(&socket, &sources, now_secs()).map(|s| print!("{s}"))
        }
        Ok(Action::ImageTrial { sources, out }) => {
            datapad_feed::bundle::run_trial(&sources, &out).map(|s| print!("{s}"))
        }
        Ok(Action::Annotate(o)) => datapad_feed::annotate::run(o),
        Ok(Action::ProbeBooks { books }) => books::probe_books(&books).map(|s| print!("{s}")),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("datapad-feed: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_has_name_and_semver() {
        assert!(version_line().starts_with(concat!(
            "datapad-feed ",
            env!("CARGO_PKG_VERSION"),
            " ("
        )));
    }
}
