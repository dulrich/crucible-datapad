#!/bin/sh
# Detached inner for USB-cycle spike run 4: does a LATE resume of a volumd frozen through the plug export, and does a
# Kindle-side USB reconnect (with volumd and the UI live) re-trigger the export? Phase P probes lipc/sysfs read-only.
# Trial C: freeze, plug, wait 30 s past the plug, resume in datapad order. Trial D (only if C does not export and a
# soft-connect knob exists): disconnect/reconnect the gadget from the Kindle side. Measurement only; runs from /tmp.
# Writes: /tmp, /mnt/us/datapad/logs (only once storage is back). Env: DATAPAD_CEILING (default 1800). Last resort: hold power ~40 s.
set -u
cd / || exit 1
LOG=/tmp/datapad-usbcycle4.log
: >"$LOG"
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-1800}
T0=$(date +%s)
VOL=com.lab126.volumd
HAL=com.lab126.hal
POWERD=com.lab126.powerd
CHG=/sys/class/power_supply/max77696-charger/present
LUN=/sys/devices/platform/fsl-usb2-udc/gadget/gadget-lun0/file
EV=/tmp/usbcycle4-ev
mkdir -p "$EV"

ts() { echo "+$(($(date +%s) - T0))s epoch=$(date +%s)"; }
log() { echo "$(ts) $*"; }
say() {
  log "SCREEN: $*"
  if [ -x /tmp/datapad-fbink ]; then
    /tmp/datapad-fbink -q -c -f -m -y 10 "$*" || true
  elif command -v eips >/dev/null 2>&1; then
    eips -c || true
    eips 2 20 "$*" || true
  fi
}
volumd_live() {
  p=$(pidof volumd 2>/dev/null | cut -d' ' -f1)
  [ -n "$p" ] || return 1
  st=$(sed 's/^.*) //' "/proc/$p/stat" 2>/dev/null | cut -d' ' -f1)
  [ "$st" != T ] && [ "$st" != t ]
}
vget() { volumd_live && lipc-get-prop "$VOL" "$1" 2>&1 || echo "<volumd stopped>"; }
dms() { vget driveModeState; }
avail() { vget userstoreIsAvailable; }
chg() { cat "$CHG" 2>/dev/null || echo '?'; }
lun() { cat "$LUN" 2>/dev/null; }
exported() { [ "$(dms)" = 1 ] || [ -n "$(lun)" ]; }
back() { [ "$(dms)" = 0 ] && [ "$(avail)" = 1 ] && [ -z "$(lun)" ]; }
state() { echo "chg=$(chg) dms=$(dms) avail=$(avail) lun=[$(lun)] dM=$(vget disableMounting)"; }

wait_for() {
  wt=$1; wl=$2; shift 2
  wn=0
  while [ "$wn" -lt "$wt" ]; do
    if eval "$*"; then log "WAIT $wl: met after ${wn}s"; return 0; fi
    sleep 1
    wn=$((wn + 1))
  done
  log "WAIT $wl: TIMEOUT after ${wt}s (continuing)"
  return 1
}

log "== usbcycle4-inner $(date) ceiling=${CEILING}s pid=$$"

UIRESTORE="lipc-set-prop $VOL disableMounting 0; killall -CONT volumd; killall -CONT awesome; lipc-set-prop com.lab126.pillow disableEnablePillow enable; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home"
WDSH="sleep $CEILING; echo \"watchdog fired after ${CEILING}s\" >>\"$LOG\"; { $UIRESTORE; } >>\"$LOG\" 2>&1"
if command -v setsid >/dev/null 2>&1; then
  setsid sh -c "$WDSH" </dev/null >/dev/null 2>&1 &
else
  nohup sh -c "$WDSH" </dev/null >/dev/null 2>&1 &
fi
WD=$!
log "watchdog pid=$WD"

BG=""
stop_bg() {
  for p in $BG; do kill "$p" 2>/dev/null || true; done
  BG=""
  killall lipc-wait-event 2>/dev/null || true
}
dump_events() {
  for f in "$EV"/*.log; do
    [ -f "$f" ] || continue
    echo "---- $f"
    sed "s|^|[$(basename "$f" .log)] |" "$f"
  done
}

RESTORED=0
restore() {
  [ "$RESTORED" = 1 ] && return
  RESTORED=1
  log "restore begin"
  r=0; killall -CONT volumd || r=$?
  log "CONT volumd rc=$r"
  r=0; lipc-set-prop "$VOL" disableMounting 0 || r=$?
  log "disableMounting 0 rc=$r now=$(vget disableMounting)"
  r=0; killall -CONT awesome || r=$?
  log "CONT awesome rc=$r"
  r=0; lipc-set-prop com.lab126.pillow disableEnablePillow enable || r=$?
  log "pillow enable rc=$r"
  wait_for 60 restore-back 'back' || true
  if [ -x /tmp/datapad-fbink ]; then /tmp/datapad-fbink -q -s || true; fi
  r=0; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home || r=$?
  log "appmgrd start rc=$r"
  kill "$WD" 2>/dev/null || true
  log "== restored $(date) $(state)"
}
final_copy() {
  stop_bg
  dump_events
  if back && mkdir -p /mnt/us/datapad/logs; then
    cp "$LOG" "/mnt/us/datapad/logs/usbcycle4-$(date +%s).log" || true
  else
    log "log NOT copied (storage not back): $(state)"
  fi
}
on_exit() {
  restore
  final_copy
}
trap on_exit EXIT
trap 'exit 1' INT TERM HUP

# Eject wait: the host eject returns storage (driveModeState 0, userstoreIsAvailable 1, lun empty).
eject_wait() {
  e0=$(date +%s)
  say "KINDLE ON PC? RUN: util eject-kindle ($1)"
  wait_for 300 "$1-back" 'back' || true
  log "$1: back after $(($(date +%s) - e0))s $(state)"
}
freeze() {
  r=0; lipc-set-prop com.lab126.pillow disableEnablePillow disable || r=$?
  log "freeze: pillow disable rc=$r"
  r=0; killall -STOP awesome || r=$?
  log "freeze: STOP awesome rc=$r"
  r=0; killall -STOP volumd || r=$?
  log "freeze: STOP volumd rc=$r $(state)"
}
order_datapad() {
  r=0; killall -CONT awesome || r=$?; log "$1: CONT awesome rc=$r"
  r=0; killall -CONT volumd || r=$?; log "$1: CONT volumd rc=$r"
  r=0; lipc-set-prop com.lab126.pillow disableEnablePillow enable || r=$?; log "$1: pillow enable rc=$r"
  r=0; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home || r=$?; log "$1: appmgrd home rc=$r"
}

# ---- Phase P: read-only probes (volumd live, nothing frozen) ----
probe() {
  log "PROBE begin $(state)"
  for p in "$VOL" "$POWERD" "$HAL"; do
    echo "---- lipc-probe -v $p"
    lipc-probe -v "$p" 2>&1 | head -80
  done
  echo "---- uname"; uname -a
  echo "---- lsmod"; lsmod 2>&1 | head -40
  echo "---- /sys/class/udc"; ls -la /sys/class/udc 2>&1
  echo "---- fsl-usb2-udc tree"
  find /sys/devices/platform/fsl-usb2-udc -maxdepth 3 2>/dev/null | head -80
  echo "---- writable knobs under fsl-usb2-udc"
  find /sys/devices/platform/fsl-usb2-udc -maxdepth 4 -type f -perm -u+w 2>/dev/null | head -40
  for f in /sys/devices/platform/fsl-usb2-udc/gadget/gadget-lun0/* /sys/class/udc/*/soft_connect /sys/class/udc/*/state; do
    [ -f "$f" ] && echo "$f = $(cat "$f" 2>&1 | head -1)"
  done
  log "PROBE end"
}
probe

# The soft-connect knob, if the kernel has one (udc-core); else none and Trial D is skipped.
SOFT=""
for f in /sys/class/udc/*/soft_connect; do [ -f "$f" ] && SOFT=$f && break; done
log "soft_connect knob: ${SOFT:-<none>}"

log "STEP 0 (cable must be OUT) $(state)"
if [ "$(chg)" = 1 ]; then say "UNPLUG THE CABLE"; wait_for 120 cable-out '[ "$(chg)" = 0 ]' || true; fi
freeze
say "TRIAL C: PLUG IN NOW, THEN WAIT"
wait_for 180 plug-c '[ "$(chg)" = 1 ]' || true
P0=$(date +%s)
sleep 30
log "TRIAL C start $(( $(date +%s) - P0 ))s after plug $(state)"
order_datapad C
if wait_for 25 export-C 'exported'; then
  log "TRIAL C: verdict EXPORTED (late resume works) $(state)"
  eject_wait eject-C
else
  log "TRIAL C: verdict NO EXPORT (late resume) $(state)"
  if [ -n "$SOFT" ]; then
    log "TRIAL D: soft disconnect via $SOFT"
    r=0; echo disconnect >"$SOFT" || r=$?; log "D: disconnect rc=$r"
    sleep 3
    r=0; echo connect >"$SOFT" || r=$?; log "D: connect rc=$r"
    if wait_for 30 export-D 'exported'; then
      log "TRIAL D: verdict EXPORTED (soft reconnect) $(state)"
      eject_wait eject-D
    else
      log "TRIAL D: verdict NO EXPORT (soft reconnect) $(state)"
    fi
  else
    log "TRIAL D: skipped (no soft_connect knob)"
  fi
fi

log "== end $(date) $(state)"
