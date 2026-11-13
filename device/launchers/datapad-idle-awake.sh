#!/bin/sh
# Freeze the stock UI and sample clock/uptime/battery for DATAPAD_IDLE_MINUTES (default 15), then restore; holds powerd preventScreenSaver (does that keep it awake?)
# Detached so freezing the UI cannot kill this script. Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
echo "launching datapad-idle-awake; about 15 min, the UI restores on its own"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /mnt/us/datapad/sh/idle-frozen-inner.sh 1 </dev/null >/dev/null 2>&1 &
else
  nohup sh /mnt/us/datapad/sh/idle-frozen-inner.sh 1 </dev/null >/dev/null 2>&1 &
fi
