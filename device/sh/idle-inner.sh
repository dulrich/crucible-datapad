#!/bin/sh
# Detached inner: same takeover + watchdog discipline as takeover-inner.sh, running the idle sampler.
set -u
M=${DATAPAD_IDLE_MINUTES:-20}
DATAPAD_CMD="sample --minutes $M"
DATAPAD_CEILING=$(((M + 5) * 60))
DATAPAD_LOGNAME=idle-inner
export DATAPAD_CMD DATAPAD_CEILING DATAPAD_LOGNAME
exec sh /mnt/us/datapad/sh/takeover-inner.sh
