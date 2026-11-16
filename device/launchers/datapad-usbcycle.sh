#!/bin/sh
# USB-cycle spike launcher (measurement only; decides nothing for the product). Copies the inner script and
# fbink to /tmp, cd /, and starts the session detached so nothing runs from /mnt/us while it is exported.
# Env: DATAPAD_CEILING (watchdog s, default 2400). Log: /tmp/datapad-usbcycle.log, copied to
# /mnt/us/datapad/logs/usbcycle-<epoch>.log at the end. Start with the cable OUT.
# Recovery: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
if ! cp /mnt/us/datapad/sh/usbcycle-inner.sh /tmp/datapad-usbcycle-inner.sh; then
  echo "datapad: copy of usbcycle-inner.sh to /tmp failed"
  exit 1
fi
if [ -x /mnt/us/libkh/bin/fbink ]; then
  cp /mnt/us/libkh/bin/fbink /tmp/datapad-fbink && chmod +x /tmp/datapad-fbink
fi
echo "launching datapad-usbcycle; follow the on-screen prompts (cable out to start)"
cd / || exit 1
if command -v setsid >/dev/null 2>&1; then
  setsid sh /tmp/datapad-usbcycle-inner.sh </dev/null >/dev/null 2>&1 &
else
  nohup sh /tmp/datapad-usbcycle-inner.sh </dev/null >/dev/null 2>&1 &
fi
