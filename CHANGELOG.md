# Changelog

All notable changes to crucible-datapad. One version covers the whole workspace. Release rule: the `publish` skill's `## Releases` section; local specifics in `AGENTS.md`.

## Unreleased

## 0.1.1 — 2026-11-13

- datapad: internal restructure from the initial code review (session split into handlers, one redraw policy, typed config, shared evdev crate, shared reading wire contract); redraw waveforms and modes are unchanged.
- datapad: reader page turns render faster: the open item is laid out once per orientation instead of on every turn (median render 58 ms -> 10 ms on the device).
- datapad: the session refuses to start unless the panel reports 1072x1448, instead of running with touch mapped for the wrong panel size.
- datapad: config, state, outbox and light-snapshot writes now fsync the parent directory after the atomic rename, as the feed cache already did.
- datapad, datapad-feed: item ids longer than 51 characters are now rejected up front by both the exporter and the device, instead of failing later at cache I/O; real ids are 32 characters.

## 0.1.0 — 2026-11-13

- datapad: a desk-side live dashboard for a jailbroken Kindle Paperwhite 3, with a screen layer (8-bpp surface, EPDC updates) and a probe kit used to measure the device.
- datapad: a device session that freezes the stock UI and restores it on every exit path, with a watchdog that restores it if the session hangs or dies.
- datapad: a cards dashboard and a reader (callouts, nested lists, images, bold, index dates), with software rotation and landscape layouts, a power key that opens an away screen, and three backlight levels.
- datapad: refresh button, reader mark-read through an on-device outbox, and a network worker that owns Wi-Fi for refresh, flush and prefetch.
- datapad: swipe and side-margin page turns, Back returning to the index page a note was opened from, dropped taps during a redraw, and partial REAGL redraws with a periodic full refresh; glyphs the font cannot draw are stripped.
- datapad-feed: a host exporter serving the Reading List views as bearer-authenticated LAN JSON, rebuilding in the background on vault change notifications and accepting mark-read with per-item revisions.
