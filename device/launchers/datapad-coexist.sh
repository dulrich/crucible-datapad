#!/bin/sh
# Freeze the stock UI (pillow disable, STOP awesome/volumd), draw, restore everything.
# Detached so stopping or freezing the UI cannot kill this script. Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
echo "launching datapad-coexist; the screen will go blank briefly"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /mnt/us/datapad/sh/coexist-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /mnt/us/datapad/sh/coexist-inner.sh </dev/null >/dev/null 2>&1 &
fi
