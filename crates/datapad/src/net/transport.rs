//! How a feed call leaves the device: plain TCP, or the embedded WireGuard tunnel when
//! `config.json` has a `tunnel` key. With that key there is no way back to plain TCP: a call goes
//! through the tunnel or fails (plan `datapad-embedded-tunnel`, decision 7).
//!
//! The tunnel belongs to one Wi-Fi window: [`Transport::open`] when it starts, [`Transport::close`]
//! before the radio is restored. Inside a window a call that timed out makes the next one
//! handshake again, and a failed handshake fails every later call at once, so a network that
//! blocks UDP costs one timeout. No request is ever repeated here.

use std::io;
use std::net::Ipv4Addr;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use feeds::http::{self, HttpError, Request, Response};
use tunnel::{failure, Failure, Tunnel};

use crate::logf;
use crate::tunnel_config::{TunnelMode, TunnelSettings};

pub struct Transport {
    mode: TunnelMode,
    window: Option<Window>,
    /// Upper bound on the timeout of any tunnelled call (tests shorten it).
    limit: Duration,
}

/// The tunnel of one Wi-Fi window.
#[derive(Default)]
struct Window {
    /// Made by the first call: it needs a route.
    tunnel: Option<Box<Tunnel>>,
    handshake_failed: bool,
    connect_logged: bool,
}

impl Transport {
    pub fn new(mode: TunnelMode) -> Transport {
        Transport {
            mode,
            window: None,
            limit: Duration::MAX,
        }
    }

    #[cfg(test)]
    pub fn with_limit(mut self, limit: Duration) -> Transport {
        self.limit = limit;
        self
    }

    /// A Wi-Fi window opened: start without any earlier session.
    pub fn open(&mut self) {
        self.window = Some(Window::default());
    }

    /// The window is about to close: drop the tunnel. Later calls through it are refused.
    pub fn close(&mut self) {
        self.window = None;
    }

    /// [`http::get_with`] over this transport. `stop` ends a tunnelled call within a second; a
    /// plain one runs to its timeout.
    pub fn get(
        &mut self,
        url: &str,
        timeout: Duration,
        bearer: Option<&str>,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        match &self.mode {
            TunnelMode::Off => http::get_with(url, timeout, bearer),
            _ => self.tunnelled(&Request::get(url, bearer)?, timeout, stop),
        }
    }

    /// [`http::post_json_with`] over this transport; see [`Transport::get`].
    pub fn post_json(
        &mut self,
        url: &str,
        timeout: Duration,
        bearer: Option<&str>,
        body: &str,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        match &self.mode {
            TunnelMode::Off => http::post_json_with(url, timeout, bearer, body),
            _ => self.tunnelled(&Request::post_json(url, bearer, body)?, timeout, stop),
        }
    }

    fn tunnelled(
        &mut self,
        req: &Request,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> Result<Response, HttpError> {
        let refused = |why: &str| HttpError::Io(io::Error::other(format!("refused: {why}")));
        let TunnelMode::On(s) = &self.mode else {
            return Err(refused("the tunnel block in config.json is not usable"));
        };
        // Before any name resolution, which would already leave the device in the clear.
        let ip = match req.host().parse::<Ipv4Addr>() {
            Ok(ip) if s.contains(ip) => ip,
            _ => {
                return Err(refused(&format!(
                    "{:?} is not a numeric address in the tunnel subnet of {}/{}",
                    req.host(),
                    s.address,
                    s.prefix
                )))
            }
        };
        let w = self
            .window
            .as_mut()
            .ok_or_else(|| refused("no Wi-Fi window is open"))?;
        if w.handshake_failed {
            return Err(refused("the tunnel handshake failed in this Wi-Fi window"));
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

impl Window {
    fn exchange(
        &mut self,
        s: &TunnelSettings,
        req: &Request,
        ip: Ipv4Addr,
        timeout: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        let t = match &mut self.tunnel {
            Some(t) => t,
            none => none.insert(Box::new(Tunnel::new(&tunnel::Config {
                server_public: s.server_public,
                private: s.private.0,
                preshared: s.preshared.as_ref().map(|k| k.0),
                endpoint: s.endpoint,
                address: s.address,
                mtu: tunnel::DEFAULT_MTU,
            })?)),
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
