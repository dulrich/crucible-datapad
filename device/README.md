# device kit

Measurement kit for the Kindle PW3 (datapad-foundation WP-4 device session), now **frozen**: `scripts/deploy.sh` deploys only the product launcher `datapad.sh`. To re-run a probe, copy its launcher to `/mnt/us/documents/` and any inner script to `/mnt/us/datapad/sh/` by hand, then delete them afterwards. Logs land in `/mnt/us/datapad/logs/`; every probe copies the binary to `/tmp` first and nothing writes outside `/mnt/us` and `/tmp`.

## Tap order

Tap each Library item once, in this order, and report what you saw at the prompts.

1. **datapad-input** (UI stays up). Logs which tools exist (`realpath`, `setsid`, `usleep`, `lipc-*`, busybox applets), then lists `/dev/input/event*` with names, capability bits and ABS ranges. The screen shows "TAP TOP-LEFT, THEN BOTTOM-RIGHT, THEN PRESS POWER"; do exactly that within 30 s. Report: whether the prompt drew at all, and whether it drew rotated or mirrored.
2. **datapad-waveforms** (UI stays up). Draws a patch grid and steps through every waveform in PARTIAL and FULL (about 20 steps, each labelled on screen), then a 20-update DU/A2 ghosting run and a final GC16 full refresh. Report: any label you could not read, steps that flashed, steps that left ghosts, steps that did nothing, and whether the final clean-up cleared the ghosting.
3. **datapad-takeover** (stops the stock UI). The screen goes blank, then shows "DATAPAD TAKEOVER OK / TAP TO RESTORE". Tap anywhere (or wait 60 s) and the home screen must return. Report: whether the clock or any dialog stayed on screen, whether the tap ended it, and how long the restore took.
4. **datapad-coexist** (freezes the UI instead of stopping it). Same screen as takeover. Report: the same, plus whether the home screen redraws cleanly afterwards and whether the Library is intact.
5. **datapad-wifi** (UI stays up). Refuses to run unless the OTA binaries are blocked (`/usr/bin/otaupd~` and `otav3~` exist, `otaupd` and `otav3` do not); on refusal it logs "OTA block not verified - Wi-Fi probe aborted" and does nothing. Otherwise it enables Wi-Fi, logs connection-state changes for 90 s, logs the addresses, and restores the original Wi-Fi setting. Only the optional fetch step needs `/mnt/us/datapad/wifi-url.txt` (one URL on the first line); without it the fetch is skipped. Report: whether Wi-Fi joined and how long it took.
6. **datapad-idle** (stops the stock UI, about 25 min). Samples clock, uptime and battery every minute for `DATAPAD_IDLE_MINUTES` (default 20), then restores the UI. Report: the battery percentage before and after, and whether the device was awake when it ended.
7. **datapad-idle-frozen** (freezes the stock UI, about 15 min). The same sampler under the coexist freeze, leaving powerd alone: does the device suspend while `awesome` is stopped? Report: whether the screen changed during the run and whether Home came back on its own.
8. **datapad-idle-awake** (freezes the stock UI, about 15 min). The same, holding `com.lab126.powerd preventScreenSaver 1` for the run (always reset to 0 on restore). Report: the same.

## Recovery

Takeover, coexist and the idle probes each start an independent watchdog that restores the UI after a ceiling (180 s; minutes plus 5 min for idle). If the screen is stuck anyway, hold the power button for 40 s to hard-reset; the stock UI comes back on boot. Nothing here touches system partitions.

## datapad (the dashboard)

The **datapad** Library item (`device/launchers/datapad.sh`) copies `/mnt/us/datapad/bin/datapad` to `/tmp/datapad` and starts `/tmp/datapad run` detached. The session freezes the stock UI (pillow disable, STOP `awesome`/`volumd`, `preventScreenSaver 1`, fb saved to `/tmp/datapad-fb.dump`, touch grabbed), shows the dashboard, and restores everything on exit (preventScreenSaver 0, fb written back, `fbink -s`, CONT `awesome`/`volumd`, pillow enable, Home).

- **Exit:** hold the top-right corner for 1.5 s (fires while held).
- **Navigation:** tap the Reading card for the queue, a row for the article, Back to return; page arrows at the bottom. Tapping a stale or missing card refreshes all feeds now.
- **Power button:** dims/away toggle; nothing is redrawn while powerd reports `screenSaver`, one full redraw on return.
- **Config:** copy `/mnt/us/datapad/config.example.json` to `/mnt/us/datapad/config.json` and set `reading.url` / `reading.token` (no defaults; without them the Reading card says "not configured"). All fields are optional; a malformed file is logged and ignored. `tz` is a POSIX TZ string (e.g. `CST6` for Mexico City, no DST); without it the session shows UTC, because the Library-launched process has no local zone.
- **Logs:** `/mnt/us/datapad/logs/datapad.log` and `watchdog.log` (rotated to `.1` past ~1 MB). Cache: `/mnt/us/datapad/cache/`.
- **Watchdog:** `datapad watchdog` runs in its own session; if the heartbeat (`/tmp/datapad.heartbeat`) stops for more than 120 s, or the session dies without its clean marker, it SIGKILLs the session and runs the same restore. Last resort: hold power ~40 s.
- Wi-Fi is enabled only for a refresh, only after the OTA block re-verifies; on refusal the cards show stale/unavailable and nothing retries in a loop.

## datapad-usbcycle (USB-cycle spike, measurement only)

Copy `device/launchers/datapad-usbcycle.sh` to `<vol>/documents/` and `device/sh/usbcycle-inner.sh` to `<vol>/datapad/sh/` by hand (no `datapad-probe` needed). Start with the cable **out** and tap **datapad-usbcycle**; follow the on-screen prompts (plug in, eject on the PC with `util eject-kindle`, `lsblk` check, second eject). It freezes the UI, logs lipc events, sysfs and mounts to `/tmp/datapad-usbcycle.log` (never touching `/mnt/us` while exported), tries a 30 s RTC suspend, replays plug events / soft-connect to re-export, then restores and launches `datapad.sh`. The log is copied to `/mnt/us/datapad/logs/usbcycle-<epoch>.log`; grep `STEP` and `P[1-8]:`. Watchdog 2400 s; last resort hold power ~40 s. Delete both files afterwards.

## datapad-usbcycle2 (USB-cycle spike run 2, measurement only)

Copy `device/launchers/datapad-usbcycle2.sh` to `<vol>/documents/` and `device/sh/usbcycle2-inner.sh` to `<vol>/datapad/sh/` by hand. Start with the cable **out**, tap **datapad-usbcycle2**, then: plug in (stock export), `util eject-kindle`, leave the cable in while it tries device-side re-exports (STOP/CONT volumd, `hal usbPlugIn`, `hal usbConfigured`; P5), eject again if the drive reappears, then P8: `disableMounting=1` plus the working edge or a replug, then clearing it with the cable in. The stock UI stays live. Export detection uses `driveModeState`/`userstoreIsAvailable`/the lun file, never `/proc/mounts`. `disableMounting` is always reset to 0 on exit. The log is `/mnt/us/datapad/logs/usbcycle2-<epoch>.log` (epoch timestamps, for correlating with the host journal); grep `STEP`, `EDGE`, `P5:`, `P8:`. Watchdog 1800 s. Delete both files afterwards.

## datapad-usbcycle3 (USB-cycle spike run 3, measurement only)

Copy `device/launchers/datapad-usbcycle3.sh` to `<vol>/documents/` and `device/sh/usbcycle3-inner.sh` to `<vol>/datapad/sh/`. Measures which restore order exports the drive when volumd was SIGSTOPped through the plug. Trial A uses today's `restore()` order (CONT awesome, CONT volumd, pillow enable). Trial B runs after an eject: it re-freezes with the cable in, has you replug, then uses the run-1 order (CONT awesome, pillow enable, CONT volumd). Start with the cable out. Grep `TRIAL` and `WAIT` in `/mnt/us/datapad/logs/usbcycle3-<epoch>.log`.
