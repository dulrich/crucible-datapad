//! datapad-feed entrypoint (host-only exporter).

use datapad_feed::cli::{decide, Action, Env, ServeOpts, USAGE};
use datapad_feed::{auth, fetch_bundle, http, now_secs, probe_views};
use std::net::TcpListener;
use std::process::ExitCode;

fn serve(o: ServeOpts) -> Result<(), String> {
    let token = auth::load_token(&o.token_file)?;
    let listener = TcpListener::bind(&o.bind).map_err(|e| format!("bind {}: {e}", o.bind))?;
    eprintln!("datapad-feed: listening on {}", o.bind);
    let (socket, vault, sources) = (o.socket, o.vault, o.sources);
    let mut server = http::Server::new(
        token,
        Box::new(move |now| fetch_bundle(&socket, vault.as_deref(), &sources, now)),
        Box::new(now_secs),
        http::TTL_SECS,
    );
    server.serve(&listener);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match decide(&args, &Env::from_process()) {
        Ok(Action::Help) => {
            print!("{USAGE}");
            Ok(())
        }
        Ok(Action::Build | Action::Version) => {
            println!("{}", env!("FLEET_BUILD_ID"));
            Ok(())
        }
        Ok(Action::Serve(o)) => serve(o),
        Ok(Action::Probe { socket, sources }) => {
            probe_views(&socket, &sources, now_secs()).map(|s| print!("{s}"))
        }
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
