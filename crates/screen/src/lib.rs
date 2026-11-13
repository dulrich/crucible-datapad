//! 8-bpp framebuffer surface and EPDC region updates (Kindle PW3, Lab126 `mxcfb`).

mod abi;
#[cfg(target_os = "linux")]
mod fb;
mod orient;
mod soft;
mod surface;

pub use abi::{UpdateMode, Waveform};
#[cfg(target_os = "linux")]
pub use fb::Framebuffer;
pub use orient::{
    to_logical_point, to_logical_rect, to_physical_point, to_physical_rect, Orientation, Oriented,
    LANDSCAPE_CLOCKWISE,
};
pub use soft::{Software, UpdateRecord};
pub use surface::{Rect, Surface};

use std::fmt;
use std::time::Duration;

/// Polarity: 0 is black, 255 is white.
pub const BLACK: u8 = 0;
pub const WHITE: u8 = 255;

/// Pixel geometry of a screen, as read from the driver (never hard-coded).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

/// Result of a completed wait: the raw positive ioctl return (meaning unverified) and elapsed time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitOutcome {
    pub raw: i32,
    pub elapsed: Duration,
}

#[derive(Debug)]
pub enum Error {
    Io(String, std::io::Error),
    Ioctl(&'static str, std::io::Error),
    Unsupported(String),
    OutOfBounds(String),
    BadSource(String),
    Timeout(Duration),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(what, e) => write!(f, "{what}: {e}"),
            Error::Ioctl(name, e) => write!(f, "ioctl {name} failed: {e}"),
            Error::Unsupported(s) => write!(f, "unsupported framebuffer: {s}"),
            Error::OutOfBounds(s) => write!(f, "out of bounds: {s}"),
            Error::BadSource(s) => write!(f, "bad source: {s}"),
            Error::Timeout(d) => write!(f, "timed out after {d:?}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// A display backend: the real framebuffer or the in-memory software backend.
pub trait Screen {
    fn geometry(&self) -> Geometry;
    /// Copy `rect` (clipped to both the surface and the screen) from `surface` into the screen buffer.
    fn present(&mut self, surface: &Surface, rect: Rect) -> Result<()>;
    /// Queue an EPDC update; returns the raw ioctl return value. `rect` must lie inside the screen.
    fn send_update(
        &mut self,
        rect: Rect,
        waveform: Waveform,
        mode: UpdateMode,
        marker: u32,
    ) -> Result<i32>;
    /// Wait for `marker` to complete, giving up with `Error::Timeout` after `timeout`.
    fn wait(&mut self, marker: u32, timeout: Duration) -> Result<WaitOutcome>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_is_descriptive() {
        let e = Error::Unsupported("16 bpp".into());
        assert!(e.to_string().contains("16 bpp"));
    }
}
