#!/bin/sh
# USB-cycle spike run 2 launcher (P5 re-export, P8 disableMounting) (measurement only; decides nothing for the product). Copies the inner script and
# fbink to /tmp, cd /, and starts the session detached so nothing runs from /mnt/us while it is exported.
# Env: DATAPAD_CEILING (watchdog s, default 1800). Log: /tmp/datapad-usbcycle2.log, copied to
# /mnt/us/datapad/logs/usbcycle2-<epoch>.log at the end. Start with the cable OUT.
# Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/sh/usbcycle2-inner.sh /tmp/datapad-usbcycle2-inner.sh; then
  echo "datapad: copy of usbcycle2-inner.sh to /tmp failed"
  exit 1
fi
if [ -x /mnt/us/libkh/bin/fbink ]; then
  cp /mnt/us/libkh/bin/fbink /tmp/datapad-fbink && chmod +x /tmp/datapad-fbink
fi
echo "launching datapad-usbcycle2; follow the on-screen prompts (cable out to start)"
cd / || exit 1
if command -v setsid >/dev/null 2>&1; then
  setsid sh /tmp/datapad-usbcycle2-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /tmp/datapad-usbcycle2-inner.sh </dev/null >/dev/null 2>&1 &
fi
