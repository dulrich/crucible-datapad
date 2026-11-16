#!/bin/sh
# Detached inner for USB-cycle spike run 2: re-export after a host eject without a replug (P5) and volumd
# disableMounting (P8). Measurement only. Runs from /tmp with cwd /; the log lives in /tmp and nothing touches
# /mnt/us unless driveModeState=0 and userstoreIsAvailable=1 (run 1 measured /mnt/us staying in /proc/mounts
# while exported, so mounts are not an export signal).
# Steps: 0 loggers (stock UI stays live), 1 plug (stock export) + eject #1, 2 device-side edges
# without a replug: A STOP/CONT volumd, B lipc-send-event hal usbPlugIn / usbConfigured, 3 P8 disableMounting=1
# then edge or replug, then clear it, 4 restore. Writes: /tmp, volumd disableMounting (always reset to 0),
# /mnt/us/datapad/logs (only while storage is back). Env: DATAPAD_CEILING (watchdog s, default 1800).
# Recovery of last resort: hold power ~40 s.
set -u
cd / || exit 1
LOG=/tmp/datapad-usbcycle2.log
: >"$LOG"
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-1800}
T0=$(date +%s)
VOL=com.lab126.volumd
HAL=com.lab126.hal
POWERD=com.lab126.powerd
CHG=/sys/class/power_supply/max77696-charger/present
LUN=/sys/devices/platform/fsl-usb2-udc/gadget/gadget-lun0/file
EV=/tmp/usbcycle2-ev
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

log "== usbcycle2-inner $(date) ceiling=${CEILING}s pid=$$"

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
    cp "$LOG" "/mnt/us/datapad/logs/usbcycle2-$(date +%s).log" || true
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
# Try one device-side edge; success = an export (driveModeState 1 or a lun) within $2 s.
edge_try() {
  if wait_for "$2" "export-after-$1" 'exported'; then log "EDGE [$1]: exported $(state)"; return 0; fi
  log "EDGE [$1]: no export $(state)"
  return 1
}
edge_stopcont() {
  r=0; killall -STOP volumd || r=$?
  log "edge A: STOP volumd rc=$r"
  sleep 3
  r=0; killall -CONT volumd || r=$?
  log "edge A: CONT volumd rc=$r"
}
edge_send() {
  r=0; lipc-send-event "$HAL" "$1" || r=$?
  log "edge: lipc-send-event $HAL $1 rc=$r"
}
run_edge() {
  case "$1" in
    stopcont) edge_stopcont ;;
    *) edge_send "$1" ;;
  esac
}

# ---------------- STEP 0: loggers (cable out) ----------------
log "STEP 0 (cable must be OUT) $(state)"
say "USBCYCLE2: CABLE OUT PLEASE"
if [ "$(chg)" = 1 ]; then wait_for 120 cable-out '[ "$(chg)" = 0 ]' || true; fi
for p in "$VOL" "$HAL" "$POWERD"; do
  n=${p##*.}
  lipc-wait-event -m -s 0 -t "$p" '*' >"$EV/lipc-$n.log" 2>&1 </dev/null &
  BG="$BG $!"
done
if command -v udevadm >/dev/null 2>&1; then
  udevadm monitor --kernel >"$EV/uevent.log" 2>&1 </dev/null &
  BG="$BG $!"
fi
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
# The stock UI stays live (run 1 measured the export only with awesome running).

# ---------------- STEP 1: stock plug export + eject #1 ----------------
log "STEP 1 plug"
say "PLUG IN NOW (cable to the PC)"
wait_for 180 plug '[ "$(chg)" = 1 ]' || true
if wait_for 30 plug-export 'exported'; then log "STEP1: stock export $(state)"; else log "STEP1: no export after plug $(state)"; fi
eject_wait eject1

# ---------------- STEP 2: P5 device-side re-export, no replug ----------------
log "STEP 2 P5 re-export without a replug (cable stays in)"
say "LEAVE THE CABLE IN. TRYING RE-EXPORT..."
sleep 5
EDGE=""
for e in stopcont usbPlugIn usbConfigured; do
  if ! back; then log "P5: storage not back before edge $e: $(state)"; break; fi
  run_edge "$e"
  if edge_try "$e" 20; then EDGE=$e; break; fi
done
if [ -n "$EDGE" ]; then
  log "P5: verdict device-side re-export works: edge $EDGE (host side: check journal at epoch above)"
  eject_wait eject2
else
  log "P5: verdict no device-side edge re-exported (stopcont, usbPlugIn, usbConfigured)"
fi

# ---------------- STEP 3: P8 disableMounting ----------------
log "STEP 3 P8 disableMounting"
if back; then
  r=0; lipc-set-prop "$VOL" disableMounting 1 || r=$?
  log "P8: set disableMounting 1 rc=$r now=$(vget disableMounting)"
  if [ -n "$EDGE" ]; then
    run_edge "$EDGE"
    how="edge $EDGE"
  else
    say "REPLUG THE CABLE (out, then in)"
    wait_for 120 p8-out '[ "$(chg)" = 0 ]' || true
    wait_for 120 p8-in '[ "$(chg)" = 1 ]' || true
    how=replug
  fi
  if edge_try "p8-$how" 20; then
    log "P8: verdict disableMounting=1 did NOT block the export ($how)"
    r=0; lipc-set-prop "$VOL" disableMounting 0 || r=$?
    log "P8: reset 0 rc=$r"
    eject_wait eject3
  else
    log "P8: verdict disableMounting=1 blocked the export ($how) $(state)"
    say "CABLE IN, NO DRIVE EXPECTED. CLEARING DISABLEMOUNTING..."
    sleep 5
    r=0; lipc-set-prop "$VOL" disableMounting 0 || r=$?
    log "P8: reset 0 rc=$r now=$(vget disableMounting)"
    if edge_try p8-clear 20; then
      log "P8: verdict clearing disableMounting with the cable in exports"
      eject_wait eject4
    else
      log "P8: verdict clearing disableMounting does not export by itself"
    fi
  fi
else
  log "P8: not run (storage not back): $(state)"
fi

log "STEP 4 restore"
say "DONE. RESTORING (unplug when the home screen is back)"
log "== end $(date) $(state)"
