#!/bin/sh
# Measure input devices: capabilities, ABS ranges, 30 s of raw events (UI stays up).
# Copies the probe to /tmp first (never exec from vfat). Runs from /mnt/us/documents.
set -u
LOGDIR=/mnt/us/datapad/logs
mkdir -p "$LOGDIR"
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
{
  echo "== env $(date)"
  for c in realpath setsid usleep lipc-get-prop lipc-set-prop; do echo "$c: $(command -v "$c" 2>/dev/null || echo MISSING)"; done
  echo "busybox applets: $(busybox --list 2>&1 | tr "\n" " ")"
  echo "realpath: $(realpath /mnt/us/documents/datapad-input.sh 2>&1)"
} >> "$LOGDIR/input-env.log" 2>&1
/tmp/datapad-probe input --seconds 30 --log-dir "$LOGDIR"
echo "exit=$?"
