#!/bin/sh
# Display-nowait spike: late marker waits, un-waited overlapping bursts, stale/unsent waits (UI stays up).
# Copies the probe to /tmp first (never exec from vfat). Runs from /mnt/us/documents.
set -u
LOGDIR=/mnt/us/datapad/logs
mkdir -p "$LOGDIR"
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
# stdout goes to the log file only: the Library runner draws it on the panel over the test patches (run 1)
/tmp/datapad-probe overlap --log-dir "$LOGDIR" >/dev/null 2>&1
echo "exit=$?"
