#!/bin/sh
# Measure every waveform x {PARTIAL,FULL} with timings, a ghosting run and a GC16 clean-up (UI stays up).
# Copies the probe to /tmp first (never exec from vfat). Runs from /mnt/us/documents.
set -u
LOGDIR=/mnt/us/datapad/logs
mkdir -p "$LOGDIR"
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
/tmp/datapad-probe waveforms --log-dir "$LOGDIR"
echo "exit=$?"
