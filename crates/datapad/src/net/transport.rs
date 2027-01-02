//! How a feed call leaves the device: plain TCP, or the embedded WireGuard tunnel when
//! `config.json` has a `tunnel` key. With that key there is no way back to plain TCP: a call goes
//! through the tunnel or fails (plan `datapad-embedded-tunnel`, decision 7).
//!
//! A [`Transport`] is made inside one Wi-Fi window and dropped, with its tunnel, before the radio
//! is restored. Inside a window a call that timed out makes the next one handshake again, and a
//! failed handshake fails every later call at once, so a network that blocks UDP costs one
//! timeout. No request is ever repeated here.
//!
//! `clippy.toml` of this crate disallows every other way to open a TCP connection.

use std::io;
use std::net::Ipv4Addr;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use feeds::http::{self, HttpError, Request, Response};
use tunnel::{failure, Failure, Tunnel};

use crate::logf;
use crate::tunnel_config::TunnelMode;

pub struct Transport {
    mode: TunnelMode,
    session: Session,
    /// Upper bound on the timeout of any tunnelled call (tests shorten it).
    limit: Duration,
}

/// What the tunnelled calls of the window share.
#[derive(Default)]
struct Session {
    /// Made by the first call: it needs a route.
    tunnel: Option<Box<Tunnel>>,
    handshake_failed: bool,
    connect_logged: bool,
}

impl Transport {
    pub fn new(mode: TunnelMode) -> Transport {
        Transport {
            mode,
            session: Session::default(),
            limit: Duration::MAX,
        }
    }

    #[cfg(test)]
    pub fn with_limit(mut self, limit: Duration) -> Transport {
        self.limit = limit;
        self
    }

    /// GET with an optional bearer token. `stop` ends a tunnelled call within a second; a plain
    /// one runs to its timeout.
    pub fn get(
        &mut self,
        url: &str,
        timeout: Duration,
        bearer: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        self.send(&Request::get(url, bearer)?, timeout, stop)
    }

    /// POST a JSON `body`; see [`Transport::get`].
    pub fn post_json(
        &mut self,
        url: &str,
        timeout: Duration,
        bearer: Option<&str>,
        body: &str,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        self.send(&Request::post_json(url, bearer, body)?, timeout, stop)
    }

    /// The only way off the device.
    fn send(
        &mut self,
        req: &Request,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        let refused = |why: &str| Err(HttpError::Refused(why.into()));
        let s = match &self.mode {
            #[expect(
                clippy::disallowed_methods,
                reason = "no `tunnel` key: the one plain call"
            )]
            TunnelMode::Off => return http::over_tcp(req, timeout),
            TunnelMode::Bad => return refused("the tunnel block in config.json is not usable"),
            TunnelMode::On(s) => s,
        };
        // Before any name resolution, which would already leave the device in the clear.
        let ip = match req.host().parse::<Ipv4Addr>() {
            Ok(ip) if s.contains(ip) => ip,
            _ => {
                return refused(&format!(
                    "{:?} is not a numeric address in the tunnel subnet of {}/{}",
                    req.host(),
                    s.address,
                    s.prefix
                ))
            }
        };
        let w = &mut self.session;
        if w.handshake_failed {
            return refused("the tunnel handshake failed in this Wi-Fi window");
        }
        let timeout = timeout.min(self.limit);
        let raw = w.exchange(s, req, ip, timeout, stop).map_err(|e| {
            if failure(&e) != Some(Failure::HandshakeTimeout) {
                return HttpError::Io(e);
            }
            w.handshake_failed = true;
            HttpError::Io(io::Error::new(
                e.kind(),
                format!(
                    "{e} after {} ms: UDP blocked, server down, wrong key, or this device's \
                     clock is behind (the server refuses a timestamp older than the last one)",
                    timeout.as_millis()
                ),
            ))
        })?;
        http::parse_response(&raw)
    }
}

impl Session {
    fn exchange(
        &mut self,
        config: &tunnel::Config,
        req: &Request,
        ip: Ipv4Addr,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        let t = match &mut self.tunnel {
            Some(t) => t,
            none => none.insert(Box::new(Tunnel::new(config)?)),
        };
        let t0 = Instant::now();
        let mut stream = t.connect(ip, req.port(), timeout, stop)?;
        if !self.connect_logged {
            self.connect_logged = true;
            logf!(
                "tunnel: connected in {} ms, handshake included",
                t0.elapsed().as_millis()
            );
        }
        req.exchange(&mut stream)
    }
}

#[cfg(test)]
mod tests;
