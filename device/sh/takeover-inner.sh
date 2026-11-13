#!/bin/sh
# Detached inner: stop the stock UI, run the probe command, always restore lab126_gui.
# Env: DATAPAD_CMD (probe args, default takeover-screen), DATAPAD_CEILING (watchdog seconds, default 180),
#      DATAPAD_LOGNAME (default takeover-inner). Recovery of last resort: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
LOG=/mnt/us/datapad/logs/${DATAPAD_LOGNAME:-takeover-inner}.log
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-180}
CMD=${DATAPAD_CMD:-takeover-screen}
echo "== takeover-inner $(date) cmd=$CMD ceiling=${CEILING}s"

# Independent watchdog first: restores the UI even if this script dies.
WDSH="sleep $CEILING; echo \"watchdog fired after ${CEILING}s\" >>\"$LOG\"; start lab126_gui >>\"$LOG\" 2>&1; echo \"watchdog start rc=\$? (an error here is harmless if the UI is already up)\" >>\"$LOG\""
if command -v setsid >/dev/null 2>&1; then
  setsid sh -c "$WDSH" </dev/null >/dev/null 2>&1 &
else
  nohup sh -c "$WDSH" </dev/null >/dev/null 2>&1 &
fi
WD=$!
echo "watchdog pid=$WD"

RESTORED=0
restore() {
  [ "$RESTORED" = 1 ] && return
  RESTORED=1
  cd / || true
  start lab126_gui
  echo "start lab126_gui rc=$?"
  i=0
  up=0
  while [ "$i" -lt 60 ]; do
    case $(status lab126_gui 2>&1) in
      *running*) up=1; break ;;
    esac
    sleep 1
    i=$((i + 1))
  done
  if [ "$up" = 1 ]; then
    echo "lab126_gui running after ${i}s; killing watchdog $WD"
    kill "$WD"
    echo "kill watchdog rc=$?"
  else
    echo "lab126_gui NOT running after 60s; leaving watchdog $WD armed"
  fi
  echo "== restored $(date)"
}

trap "" TERM
stop lab126_gui
echo "stop lab126_gui rc=$?"
usleep 1250000
echo "usleep rc=$?"
trap - TERM
trap restore EXIT
trap 'exit 1' INT TERM HUP

# shellcheck disable=SC2086
/tmp/datapad-probe $CMD
echo "probe rc=$?"
