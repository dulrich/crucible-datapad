#!/bin/sh
# USB spike launcher. Env: DATAPAD_FROM=tmp|mnt (default tmp: probe AND inner script copied to /tmp and run
# from there with cwd /; mnt: probe runs from /mnt/us/datapad/bin, for the comparison), DATAPAD_CMD (probe
# args, default "usb --seconds 120"; add "--export 1" to let volumd export /mnt/us on plug), DATAPAD_CEILING.
# Detached. Recovery: hold power ~40 s.
set -u
FROM=${DATAPAD_FROM:-tmp}
case "$FROM" in
  tmp|mnt) ;;
  *) echo "datapad: DATAPAD_FROM must be tmp or mnt, got $FROM"; exit 1 ;;
esac
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  echo "datapad: copy of datapad-probe to /tmp failed"
  exit 1
fi
if ! cp /mnt/us/datapad/sh/usb-inner.sh /tmp/datapad-usb-inner.sh; then
  echo "datapad: copy of usb-inner.sh to /tmp failed"
  exit 1
fi
echo "launching datapad-usb from=$FROM; plug and unplug the cable during the run"
cd / || exit 1
export DATAPAD_FROM="$FROM"
if command -v setsid >/dev/null 2>&1; then
  setsid sh /tmp/datapad-usb-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /tmp/datapad-usb-inner.sh </dev/null >/dev/null 2>&1 &
fi
