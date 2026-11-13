#!/bin/sh
# Stop the stock UI and sample clock/uptime/battery for DATAPAD_IDLE_MINUTES (default 20), then restore.
# Detached so stopping or freezing the UI cannot kill this script. Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
echo "launching datapad-idle; the screen will go blank briefly"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /mnt/us/datapad/sh/idle-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /mnt/us/datapad/sh/idle-inner.sh </dev/null >/dev/null 2>&1 &
fi
