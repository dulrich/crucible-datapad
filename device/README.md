# device kit

Measurement kit for the Kindle PW3 (WP-4 device session). `scripts/deploy.sh` copies the binary to `/mnt/us/datapad/bin/`, the launchers to `/mnt/us/documents/` (they show up as Library items) and the inner scripts to `/mnt/us/datapad/sh/`. Logs land in `/mnt/us/datapad/logs/`; every probe copies the binary to `/tmp` first and nothing writes outside `/mnt/us` and `/tmp`.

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
