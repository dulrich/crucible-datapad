//! feeds: typed feed models, a std-only HTTP/1.1 GET client, an atomic file cache and Wi-Fi control.

pub mod cache;
pub mod http;
pub mod models;
pub mod ota;
pub mod pgm;
pub mod time;
pub mod wifi;

pub use ota::ota_check;
