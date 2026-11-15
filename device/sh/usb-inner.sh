#!/bin/sh
# Detached inner for the USB spike. Runs from /tmp with cwd /; holds nothing on /mnt/us while the probe runs
# (log in /tmp, copied to /mnt/us/datapad/logs once storage is mounted). Freeze the stock UI (STOP awesome and
# volumd as a session does), run `datapad-probe usb`, restore on every exit path.
# Env: DATAPAD_FROM (tmp|mnt, default tmp), DATAPAD_CEILING (watchdog s, default 420),
# DATAPAD_CMD (probe args, default "usb --seconds 120"). DATAPAD_VOLUMD (stop|live, default stop: live leaves volumd running for the whole run). Recovery of last resort: hold power ~40 s.
set -u
cd / || exit 1
LOG=/tmp/datapad-usb-inner.log
exec >>"$LOG" 2>&1
FROM=${DATAPAD_FROM:-tmp}
CEILING=${DATAPAD_CEILING:-420}
CMD=${DATAPAD_CMD:-usb --seconds 120}
VOLUMD=${DATAPAD_VOLUMD:-stop}
case "$FROM" in
  tmp) BIN=/tmp/datapad-probe ;;
  mnt) BIN=/mnt/us/datapad/bin/datapad-probe ;;
  *) echo "bad DATAPAD_FROM=$FROM"; exit 1 ;;
esac
echo "== usb-inner $(date) from=$FROM bin=$BIN ceiling=${CEILING}s volumd=$VOLUMD cmd=$CMD"

UIRESTORE='killall -CONT awesome; killall -CONT volumd; lipc-set-prop com.lab126.pillow disableEnablePillow enable; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home'
WDSH="sleep $CEILING; echo \"watchdog fired after ${CEILING}s\" >>\"$LOG\"; { $UIRESTORE; } >>\"$LOG\" 2>&1; echo \"watchdog restore done\" >>\"$LOG\""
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
  killall -CONT volumd
  echo "CONT volumd rc=$?"
  killall -CONT awesome
  echo "CONT awesome rc=$?"
  lipc-set-prop com.lab126.pillow disableEnablePillow enable
  echo "pillow enable rc=$?"
  # Storage may be unmounted (exported) or remounting: wait for /mnt/us before anything touches it.
  n=0
  while [ "$n" -lt 60 ] && ! grep -q ' /mnt/us ' /proc/mounts; do
    sleep 1
    n=$((n + 1))
  done
  echo "/mnt/us mounted after ${n}s wait: $(grep -c ' /mnt/us ' /proc/mounts)"
  [ -x /mnt/us/libkh/bin/fbink ] && /mnt/us/libkh/bin/fbink -s
  echo "fbink -s rc=$?"
  lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home
  echo "appmgrd start rc=$?"
  kill "$WD"
  echo "kill watchdog rc=$?"
  echo "== restored $(date)"
  if grep -q ' /mnt/us ' /proc/mounts && mkdir -p /mnt/us/datapad/logs; then
    cp "$LOG" "/mnt/us/datapad/logs/usb-inner-$(date +%s).log"
  fi
}

trap restore EXIT
trap 'exit 1' INT TERM HUP
lipc-set-prop com.lab126.pillow disableEnablePillow disable
echo "pillow disable rc=$?"
killall -STOP awesome
echo "STOP awesome rc=$?"
if [ "$VOLUMD" = live ]; then
  echo "volumd left running (DATAPAD_VOLUMD=live)"
else
  killall -STOP volumd
  echo "STOP volumd rc=$?"
fi
# shellcheck disable=SC2086 # CMD is a word list of probe args
"$BIN" $CMD
echo "probe rc=$?"
