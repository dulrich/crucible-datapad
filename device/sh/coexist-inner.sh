#!/bin/sh
# Detached inner: freeze (not stop) the stock UI, draw, restore everything on every exit path.
# Env: DATAPAD_CEILING (watchdog seconds, default 180), DATAPAD_CMD (probe args, default takeover-screen),
# DATAPAD_PREVENT_SS=1 (hold powerd preventScreenSaver for the run; always reset to 0 on restore). Recovery of last resort: hold power ~40 s.
set -u
mkdir -p /mnt/us/datapad/logs
LOG=/mnt/us/datapad/logs/coexist-inner.log
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-180}
CMD=${DATAPAD_CMD:-takeover-screen}
PREVENT=${DATAPAD_PREVENT_SS:-0}
echo "== coexist-inner $(date) ceiling=${CEILING}s cmd=$CMD prevent_ss=$PREVENT"
echo "powerd state=$(lipc-get-prop com.lab126.powerd state 2>&1) batt=$(lipc-get-prop com.lab126.powerd battLevel 2>&1)"

# UI-side restore, shared by the watchdog (as text) and the main restore.
UIRESTORE='lipc-set-prop com.lab126.powerd preventScreenSaver 0; killall -CONT awesome; killall -CONT volumd; lipc-set-prop com.lab126.pillow disableEnablePillow enable; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home'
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
  echo "powerd state=$(lipc-get-prop com.lab126.powerd state 2>&1) batt=$(lipc-get-prop com.lab126.powerd battLevel 2>&1) uptime=$(cat /proc/uptime)"
  if [ "$PREVENT" = 1 ]; then
    lipc-set-prop com.lab126.powerd preventScreenSaver 0
    echo "preventScreenSaver 0 rc=$?"
  fi
  if [ -s /tmp/datapad-fb.dump ]; then
    cat /tmp/datapad-fb.dump >/dev/fb0
    echo "fb restore rc=$?"
  fi
  /mnt/us/libkh/bin/fbink -s
  echo "fbink -s rc=$?"
  killall -CONT awesome
  echo "CONT awesome rc=$?"
  killall -CONT volumd
  echo "CONT volumd rc=$?"
  lipc-set-prop com.lab126.pillow disableEnablePillow enable
  echo "pillow enable rc=$?"
  lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home
  echo "appmgrd start rc=$?"
  kill "$WD"
  echo "kill watchdog rc=$?"
  echo "== restored $(date)"
}

trap restore EXIT
trap 'exit 1' INT TERM HUP
lipc-set-prop com.lab126.pillow disableEnablePillow disable
echo "pillow disable rc=$?"
killall -STOP awesome
echo "STOP awesome rc=$?"
killall -STOP volumd
echo "STOP volumd rc=$?"
if [ "$PREVENT" = 1 ]; then
  lipc-set-prop com.lab126.powerd preventScreenSaver 1
  echo "preventScreenSaver 1 rc=$?"
fi
cat /dev/fb0 >/tmp/datapad-fb.dump
echo "fb dump rc=$?"
# shellcheck disable=SC2086 # CMD is a word list of probe args
/tmp/datapad-probe $CMD
echo "probe rc=$?"
