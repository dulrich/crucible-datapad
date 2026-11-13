#!/bin/sh
# Stop the stock UI (lab126_gui), draw the takeover screen, restore the UI on every exit path.
# Detached so stopping or freezing the UI cannot kill this script. Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
echo "launching datapad-takeover; the screen will go blank briefly"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /mnt/us/datapad/sh/takeover-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /mnt/us/datapad/sh/takeover-inner.sh </dev/null >/dev/null 2>&1 &
fi
