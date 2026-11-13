# crucible-datapad

A Rust desk-side live dashboard for a jailbroken Kindle Paperwhite 3: framebuffer and e-ink update layer first, dashboards later. See `AGENTS.md` for the stack, layout and gate commands, `plans/` for the roadmap, and `references/` for device measurements and the jailbreak runbook.

Quick start: `sh scripts/gates.sh` runs every gate; `cargo build --release --target armv7-unknown-linux-musleabi` builds the device binary; `sh scripts/deploy.sh` copies it to a mounted Kindle (you run the eject).
