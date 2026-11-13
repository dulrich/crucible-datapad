#!/bin/sh
# Detached inner: freeze the stock UI (coexist) and sample clock/uptime/battery for DATAPAD_IDLE_MINUTES (default 15).
# Arg 1: 1 = hold powerd preventScreenSaver for the run, 0 (default) = leave powerd alone.
set -u
M=${DATAPAD_IDLE_MINUTES:-15}
DATAPAD_CMD="sample --minutes $M"
DATAPAD_CEILING=$(((M + 5) * 60))
DATAPAD_PREVENT_SS=${1:-0}
export DATAPAD_CMD DATAPAD_CEILING DATAPAD_PREVENT_SS
exec sh /mnt/us/datapad/sh/coexist-inner.sh
