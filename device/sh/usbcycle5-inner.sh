#!/bin/sh
# Detached inner for USB-cycle spike run 5: can volumd's own disableMounting hold off the export with volumd LIVE
# through the plug, and does clearing it later export? Freeze = pillow disable + STOP awesome + disableMounting 1
# (volumd not stopped). Trial E1: disableMounting 0 with the UI still frozen. E2 (if E1 does not export): resume the
# UI. Measurement only; runs from /tmp.
# Writes: /tmp, /mnt/us/datapad/logs (only once storage is back). Env: DATAPAD_CEILING (default 1800). Last resort: hold power ~40 s.
set -u
cd / || exit 1
LOG=/tmp/datapad-usbcycle5.log
: >"$LOG"
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-1800}
T0=$(date +%s)
VOL=com.lab126.volumd
HAL=com.lab126.hal
POWERD=com.lab126.powerd
CHG=/sys/class/power_supply/max77696-charger/present
LUN=/sys/devices/platform/fsl-usb2-udc/gadget/gadget-lun0/file
EV=/tmp/usbcycle5-ev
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

log "== usbcycle5-inner $(date) ceiling=${CEILING}s pid=$$"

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
    cp "$LOG" "/mnt/us/datapad/logs/usbcycle5-$(date +%s).log" || true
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
freeze_dm() {
  r=0; lipc-set-prop com.lab126.pillow disableEnablePillow disable || r=$?
  log "freeze: pillow disable rc=$r"
  r=0; killall -STOP awesome || r=$?
  log "freeze: STOP awesome rc=$r"
  r=0; lipc-set-prop "$VOL" disableMounting 1 || r=$?
  log "freeze: disableMounting 1 rc=$r $(state)"
}
for p in "$VOL" "$HAL" "$POWERD"; do
  n=${p##*.}
  lipc-wait-event -m -s 0 -t "$p" '*' >"$EV/lipc-$n.log" 2>&1 </dev/null &
  BG="$BG $!"
done
poller() {
  last=""
  while :; do
    cur=$(state)
    if [ "$cur" != "$last" ]; then echo "$(ts) POLL $cur"; last=$cur; fi
    sleep 1
  done
}
poller >"$EV/poll.log" 2>&1 &
BG="$BG $!"

log "STEP 0 (cable must be OUT) $(state)"
if [ "$(chg)" = 1 ]; then say "UNPLUG THE CABLE"; wait_for 120 cable-out '[ "$(chg)" = 0 ]' || true; fi
freeze_dm
say "TRIAL E: PLUG IN NOW, THEN WAIT"
wait_for 180 plug-e '[ "$(chg)" = 1 ]' || true
P0=$(date +%s)
if wait_for 30 export-held 'exported'; then
  log "TRIAL E: verdict EXPORTED DESPITE disableMounting 1 $(state)"
  eject_wait eject-E0
else
  log "TRIAL E: held (no export 30 s after plug with disableMounting 1) $(state)"
  r=0; lipc-set-prop "$VOL" disableMounting 0 || r=$?
  log "E1: disableMounting 0 rc=$r ($(( $(date +%s) - P0 ))s after plug, UI frozen)"
  if wait_for 15 export-E1 'exported'; then
    log "TRIAL E1: verdict EXPORTED (disableMounting 0, UI frozen) $(state)"
    eject_wait eject-E1
  else
    log "TRIAL E1: verdict NO EXPORT $(state)"
    r=0; killall -CONT awesome || r=$?; log "E2: CONT awesome rc=$r"
    r=0; lipc-set-prop com.lab126.pillow disableEnablePillow enable || r=$?; log "E2: pillow enable rc=$r"
    if wait_for 20 export-E2 'exported'; then
      log "TRIAL E2: verdict EXPORTED (UI resumed after disableMounting 0) $(state)"
      eject_wait eject-E2
    else
      log "TRIAL E2: verdict NO EXPORT $(state)"
    fi
  fi
fi

log "== end $(date) $(state)"
