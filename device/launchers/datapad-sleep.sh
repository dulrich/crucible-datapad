#!/bin/sh
# Sleep/screensaver spike launcher. Env: DATAPAD_CMD (probe args; default "sleep --seconds 120"; add
# "--suspend 1" to request a suspend; press the power key to wake), DATAPAD_CEILING (watchdog seconds).
# Detached so freezing the UI cannot kill this script. Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
echo "launching datapad-sleep; the screen will go blank briefly"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /mnt/us/datapad/sh/sleep-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /mnt/us/datapad/sh/sleep-inner.sh </dev/null >/dev/null 2>&1 &
fi
