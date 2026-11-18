# crucible-datapad

A desk-side live dashboard and book reader for a jailbroken Kindle Paperwhite 3, written in Rust from the framebuffer up. It shows a tabbed queue dashboard (reading lists, weather, sun and moon, token burn), reads EPUB books and notes, and hands back to the stock UI on every exit path.

## Hardware and ABI

Kindle Paperwhite 3 (PW3), jailbroken. The CPU is soft-float ARMEL, so the device target is `armv7-unknown-linux-musleabi` (not `musleabihf`): static binaries, linked with the bundled `rust-lld` (no ARM gcc needed). Host builds are used for tests, previews and the exporter.

## Layout

- `crates/datapad/` device session binary: takeover and restore, watchdog, gesture recogniser, scheduler, screens, Settings, Bookshelf.
- `crates/evdev/` shared evdev decode and ioctl.
- `crates/feeds/` feed models, HTTP client, file cache, Wi-Fi control.
- `crates/ui/` text, dashboard, reader control bar, Settings, hit-testing (host-previewable).
- `crates/feed/` `datapad-feed`, the host exporter.
- `crates/probe/` `datapad-probe` device measurement kit.
- `crates/screen/` 8-bpp surface and e-ink update backends (framebuffer and software).
- `deploy/` the exporter's systemd user unit; `device/` launchers and config example; `scripts/` gates and deploy.

## Build

```
cargo build --release --target armv7-unknown-linux-musleabi
```

The pinned toolchain is in `rust-toolchain.toml`; the armv7 target and linker are set up in `.cargo/config.toml`.

## Deploy

Mount the Kindle, then `sh scripts/deploy.sh`. It copies the release binaries and launchers to the device and syncs; it never unmounts. Eject the Kindle safely before unplugging it.

## Config

The device reads `/mnt/us/datapad/config.json`; `device/config.example.json` shows the shape. The four feed URLs (`weather_url`, `rate_limits_url`, `daily_url`, `astro_url`) must be set to real endpoints: the `192.0.2.x` addresses in the example are documentation placeholders, and an empty URL is not fetched. `reading.url` and `reading.token` point at the exporter below.

## The exporter: datapad-feed

`datapad-feed` runs on a workstation and serves a reading list, away content and an EPUB library as LAN JSON on port 4791 under a bearer token. Its data source is a [crucible-vault](https://github.com/dulrich/crucible-vault). The books directory is `--books DIR`, else `DATAPAD_FEED_BOOKS`, else `$XDG_DATA_HOME/datapad-feed/books` (`~/.local/share/datapad-feed/books`).

```
cargo build --release -p datapad-feed
install -m 0755 target/release/datapad-feed ~/.local/bin/datapad-feed
```

Put a random token in `~/.config/datapad-feed/token` (mode 0600). `deploy/datapad-feed.service` is a hardened systemd user unit; it reads an optional `~/.config/datapad-feed/env` (for example `DATAPAD_FEED_BOOKS=/path/to/books`).

## Gates

`sh scripts/gates.sh` runs, failing fast: `cargo fmt --check`, clippy (host and armv7), `cargo test`, the armv7 release build, `cargo audit` if installed, and `trivy fs`. Prerequisites: `cargo-audit` and `trivy` with a vulnerability database.

## Licence

MIT (see `LICENSE`). The vendored Inter fonts are under the SIL OFL-1.1 (`crates/ui/fonts/OFL.txt`).
