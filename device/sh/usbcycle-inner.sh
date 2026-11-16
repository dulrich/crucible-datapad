#!/bin/sh
# Detached inner for the USB-cycle spike (P1..P8, see the launcher). Runs from /tmp with cwd /; the log lives
# in /tmp and nothing here touches /mnt/us between an export and the remount. Measurement only.
# Steps: 0 inventory + loggers (cable out), 1 freeze + plug + RTC suspend (P6), 2 CONT volumd + edge
# attempts (P1, P2), 3 eject timeline (P3, P4) + re-export edge (P5) + optional disableMounting (P8),
# 4 restore + launch datapad.sh (P7) + copy the log.
# Never lipc volumd while it is SIGSTOPped (every call times out). Writes: /tmp, soft_connect, wakealarm,
# /sys/power/state, /mnt/us/datapad/logs (only while /mnt/us is mounted).
# Env: DATAPAD_CEILING (watchdog s, default 2400). Recovery of last resort: hold power ~40 s.
set -u
cd / || exit 1
LOG=/tmp/datapad-usbcycle.log
: >"$LOG"
exec >>"$LOG" 2>&1
CEILING=${DATAPAD_CEILING:-2400}
T0=$(date +%s)
VOL=com.lab126.volumd
HAL=com.lab126.hal
POWERD=com.lab126.powerd
CHG=/sys/class/power_supply/max77696-charger/present
EV=/tmp/usbcycle-ev
mkdir -p "$EV"

ts() { echo "+$(($(date +%s) - T0))s up=$(cut -d' ' -f1 /proc/uptime)"; }
log() { echo "$(ts) $*"; }

# On-screen prompt: fbink copied to /tmp by the launcher, stock eips as fallback (both off /mnt/us).
say() {
  log "SCREEN: $*"
  if [ -x /tmp/datapad-fbink ]; then
    /tmp/datapad-fbink -q -c -f -m -y 10 "$*" || true
  elif command -v eips >/dev/null 2>&1; then
    eips -c || true
    eips 2 20 "$*" || true
  fi
}

volumd_pid() { pidof volumd 2>/dev/null | cut -d' ' -f1; }
# Running (not T/stopped) per /proc/<pid>/stat; lipc volumd only when this is true.
volumd_live() {
  p=$(volumd_pid)
  [ -n "$p" ] || return 1
  st=$(sed 's/^.*) //' "/proc/$p/stat" 2>/dev/null | cut -d' ' -f1)
  [ "$st" != T ] && [ "$st" != t ]
}
vget() { volumd_live && lipc-get-prop "$VOL" "$1" 2>&1 || echo "<volumd stopped>"; }
mounted() { grep -q ' /mnt/us ' /proc/mounts; }
chg() { cat "$CHG" 2>/dev/null || echo '?'; }
lunfiles() {
  for f in $LUNS; do printf '%s=[%s] ' "$f" "$(cat "$f" 2>/dev/null)"; done
}
exported_lun() {
  for f in $LUNS; do [ -n "$(cat "$f" 2>/dev/null)" ] && return 0; done
  return 1
}
dms() { vget driveModeState; }

# wait_for <timeout s> <label> <shell condition>: polls 1 s; logs the outcome; rc 0 if met.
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

log "== usbcycle-inner $(date) ceiling=${CEILING}s pid=$$ cwd=$(pwd)"

UIRESTORE='killall -CONT awesome; killall -CONT volumd; lipc-set-prop com.lab126.pillow disableEnablePillow enable; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home'
WDSH="sleep $CEILING; echo \"watchdog fired after ${CEILING}s\" >>\"$LOG\"; { $UIRESTORE; } >>\"$LOG\" 2>&1; echo \"watchdog restore done\" >>\"$LOG\""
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

# Merge the background event files into the log (called at the end and on restore).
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
  # sysops.rs restore order: (preventScreenSaver/light untouched here) CONT awesome, CONT volumd, pillow, home.
  r=0; killall -CONT awesome || r=$?
  log "CONT awesome rc=$r"
  r=0; killall -CONT volumd || r=$?
  log "CONT volumd rc=$r"
  r=0; lipc-set-prop com.lab126.pillow disableEnablePillow enable || r=$?
  log "pillow enable rc=$r"
  # Storage may be exported or remounting: never touch /mnt/us until it is back.
  n=0
  while [ "$n" -lt 60 ] && ! mounted; do sleep 1; n=$((n + 1)); done
  log "/mnt/us mounted after ${n}s wait: $(grep -c ' /mnt/us ' /proc/mounts)"
  if [ -x /tmp/datapad-fbink ]; then /tmp/datapad-fbink -q -s || true; fi
  r=0; lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home || r=$?
  log "appmgrd start rc=$r"
  kill "$WD" 2>/dev/null || true
  log "kill watchdog rc=$?"
  log "== restored $(date)"
}

final_copy() {
  stop_bg
  dump_events
  if mounted && mkdir -p /mnt/us/datapad/logs; then
    cp "$LOG" "/mnt/us/datapad/logs/usbcycle-$(date +%s).log" || true
  fi
}

on_exit() {
  restore
  [ "${COPIED:-0}" = 1 ] || final_copy
}
trap on_exit EXIT
trap 'exit 1' INT TERM HUP

# ---------------- STEP 0: inventory (cable out) ----------------
log "STEP 0 inventory (cable must be OUT)"
say "DATAPAD USBCYCLE: CABLE OUT. INVENTORY..."
log "charger present=$(chg) mounted=$(grep -c ' /mnt/us ' /proc/mounts)"
for d in /sys/devices/platform/fsl-usb2-udc /sys/class/udc /sys/class/udc/*; do
  [ -e "$d" ] || { log "inv: $d absent"; continue; }
  log "inv: ls -la $d"; ls -la "$d"
  for f in "$d"/*; do
    [ -f "$f" ] && [ -r "$f" ] && echo "  $f=[$(head -c 200 "$f" 2>/dev/null | tr '\n' ' ')]"
  done
done
LUNS=$(find /sys/devices/platform/fsl-usb2-udc /sys/class/udc -name file -path '*lun*' 2>/dev/null; find /sys/devices -maxdepth 6 -name file -path '*gadget*lun*' 2>/dev/null)
LUNS=$(echo "$LUNS" | sort -u | tr '\n' ' ')
log "inv: lun files: ${LUNS:-<none>} -> $(lunfiles)"
SOFT=$(find /sys/devices/platform/fsl-usb2-udc /sys/class/udc/ -maxdepth 3 -name soft_connect 2>/dev/null | head -n 1)
log "P2: soft_connect attribute: ${SOFT:-<none found>}"
log "inv: udev rules mentioning usb/udc/volumd/gadget:"
grep -n -i 'usb\|udc\|volumd\|gadget\|charger' /etc/udev/rules.d/* 2>/dev/null || true
log "inv: /etc/upstart/volumd.conf:"
cat /etc/upstart/volumd.conf 2>/dev/null || log "inv: no volumd.conf"
for p in "$VOL" "$HAL" "$POWERD"; do
  log "inv: lipc-probe -v $p"; lipc-probe -v "$p" 2>&1 || true
done
VOLPROPS=$(lipc-probe -v "$VOL" 2>&1)
log "inv: tools: lipc-wait-event=$(command -v lipc-wait-event) lipc-send-event=$(command -v lipc-send-event) udevadm=$(command -v udevadm) eips=$(command -v eips) fbink=$([ -x /tmp/datapad-fbink ] && echo /tmp/datapad-fbink)"
lipc-wait-event -h 2>&1 | head -n 20 || true
log "P2-inv: rtc: $(ls /sys/class/rtc 2>&1)"; cat /sys/power/state 2>&1 || true

# Background loggers. lipc events (form per KOReader frontend/device/kindle/device.lua:218).
for p in "$VOL" "$HAL" "$POWERD"; do
  n=${p##*.}
  lipc-wait-event -m -s 0 -t "$p" '*' >"$EV/lipc-$n.log" 2>&1 </dev/null &
  BG="$BG $!"
  log "bg: lipc-wait-event $p pid=$!"
done
# Kernel uevents: udevadm monitor if the firmware has it (datapad-probe usb lipc-probes volumd and CONTs it
# on exit, so it is not used here); the 1 s poller below covers sysfs either way.
if command -v udevadm >/dev/null 2>&1; then
  udevadm monitor --kernel --property >"$EV/uevent.log" 2>&1 </dev/null &
  BG="$BG $!"
  log "bg: udevadm monitor pid=$!"
else
  log "bg: no udevadm; uevents inferred from the sysfs poller only"
fi
# 1 s poller: logs only on change. driveModeState only while volumd runs.
poller() {
  last=""
  while :; do
    cur="mnt=$(grep -c ' /mnt/us ' /proc/mounts) chg=$(chg) lun=$(lunfiles) vol=$(volumd_live && echo live || echo stopped) dms=$(dms) avail=$(vget userstoreIsAvailable)"
    if [ "$cur" != "$last" ]; then echo "$(ts) POLL $cur"; last=$cur; fi
    sleep 1
  done
}
poller >"$EV/poll.log" 2>&1 &
BG="$BG $!"
# P4 canary: a separate setsid process from /tmp ticking into /tmp across drive mode.
CANARY="cd /; while :; do date +%s >/tmp/usbcycle-canary; sleep 1; done"
if command -v setsid >/dev/null 2>&1; then setsid sh -c "$CANARY" </dev/null >/dev/null 2>&1 & else nohup sh -c "$CANARY" </dev/null >/dev/null 2>&1 & fi
CAN=$!
BG="$BG $CAN"
log "bg: poller + canary pid=$CAN"
canary_age() { echo $(($(date +%s) - $(cat /tmp/usbcycle-canary 2>/dev/null || echo 0))); }

if [ "$(chg)" = 1 ]; then
  say "UNPLUG THE CABLE NOW"
  wait_for 120 cable-out '[ "$(chg)" = 0 ]' || true
fi

# ---------------- STEP 1: freeze, plug, P6 ----------------
log "STEP 1 freeze + plug"
r=0; lipc-set-prop com.lab126.pillow disableEnablePillow disable || r=$?
log "pillow disable rc=$r"
r=0; killall -STOP awesome || r=$?
log "STOP awesome rc=$r"
r=0; killall -STOP volumd || r=$?
log "STOP volumd rc=$r live=$(volumd_live && echo yes || echo no)"
say "PLUG IN NOW (cable to the PC)"
wait_for 180 plug '[ "$(chg)" = 1 ]' || true
sleep 10
log "after plug: mounted=$(grep -c ' /mnt/us ' /proc/mounts) lun=$(lunfiles)"
if mounted && ! exported_lun; then log "STEP1: no export while volumd stopped (as U1-U5)"; else log "STEP1: UNEXPECTED export state"; fi
log "events so far:"; dump_events

say "TESTING SUSPEND 30 S (screen may not change)"
for r in /sys/class/rtc/rtc*; do
  [ -e "$r/wakealarm" ] || continue
  now=$(cat "$r/since_epoch" 2>/dev/null)
  if [ -n "$now" ]; then
    echo 0 >"$r/wakealarm" 2>/dev/null || true
    echo $((now + 30)) >"$r/wakealarm" 2>/dev/null
    log "P6: arm $r +30s rc=$? wakealarm=$(cat "$r/wakealarm" 2>&1)"
  fi
done
w0=$(date +%s); u0=$(cut -d' ' -f1 /proc/uptime)
echo mem >/sys/power/state
src=$?
w1=$(date +%s); u1=$(cut -d' ' -f1 /proc/uptime)
log "P6: write mem rc=$src wall=$((w1 - w0))s uptime $u0 -> $u1 chg=$(chg) mounted=$(grep -c ' /mnt/us ' /proc/mounts) lun=$(lunfiles)"
if [ "$src" = 0 ] && [ $((w1 - w0)) -ge 20 ]; then log "P6: verdict SUSPENDED (write blocked ~$((w1 - w0))s) with host attached + volumd stopped"
else log "P6: verdict NO SUSPEND (rc=$src, blocked $((w1 - w0))s)"; fi

# ---------------- STEP 2: CONT volumd, edge attempts ----------------
log "STEP 2 CONT volumd (UI restored first, as the product's USB button would)"
r=0; killall -CONT awesome || r=$?
log "CONT awesome rc=$r"
r=0; lipc-set-prop com.lab126.pillow disableEnablePillow enable || r=$?
log "pillow enable rc=$r"
r=0; killall -CONT volumd || r=$?
log "CONT volumd rc=$r"
say "VOLUMD RESUMED, OBSERVING 15 S"
EDGE=""
if wait_for 15 dms-cont '[ "$(dms)" = 1 ]'; then EDGE=cont; fi
log "after CONT: dms=$(dms) avail=$(vget userstoreIsAvailable) mounted=$(grep -c ' /mnt/us ' /proc/mounts)"

# Candidate events: names captured from hal/powerd/volumd since the plug, then known names.
cands() {
  for f in "$EV"/lipc-*.log; do
    [ -f "$f" ] || continue
    pub=com.lab126.$(basename "$f" .log | sed 's/^lipc-//')
    tr -s ' \t' '\n\n' <"$f" | grep -E '^[A-Za-z][A-Za-z0-9_]*$' | grep -i 'usb\|plug\|charg\|config\|drive\|userstore' | sort -u | sed "s|^|$pub |"
  done
  echo "$HAL usbPlugIn"; echo "$HAL usbConfigured"; echo "$POWERD charging"
}
try_edge() {
  # $1 = description; caller has run the action; success = driveModeState 1 within 10 s.
  if wait_for 10 "dms-after-$1" '[ "$(dms)" = 1 ]'; then log "P1/P2: edge [$1] -> driveModeState=1 mounted=$(grep -c ' /mnt/us ' /proc/mounts)"; return 0; fi
  return 1
}
softtoggle() {
  echo disconnect >"$SOFT" 2>/dev/null || echo 0 >"$SOFT"; log "P2: soft_connect off rc=$? now=[$(cat "$SOFT" 2>&1)]"
  sleep 2
  echo connect >"$SOFT" 2>/dev/null || echo 1 >"$SOFT"; log "P2: soft_connect on rc=$? now=[$(cat "$SOFT" 2>&1)]"
}
run_edge() {
  case "$1" in
    soft) softtoggle ;;
    replug) ;;
    *) set -- $1; lipc-send-event "$1" "$2"; log "P1: lipc-send-event $1 $2 rc=$?" ;;
  esac
}

if [ -z "$EDGE" ]; then
  CANDS=$(cands | sort -u)
  log "P1: replay candidates: $(echo "$CANDS" | tr '\n' ';')"
  OLDIFS=$IFS; IFS='
'
  for c in $CANDS; do
    IFS=$OLDIFS
    run_edge "$c"
    if try_edge "event $c"; then EDGE=$c; break; fi
    IFS='
'
  done
  IFS=$OLDIFS
fi
[ -n "$EDGE" ] && log "P1: verdict replay works: $EDGE" || log "P1: verdict no replayed event exported"
if [ -z "$EDGE" ]; then
  if [ -n "$SOFT" ]; then
    run_edge soft
    if try_edge soft_connect; then EDGE=soft; log "P2: verdict soft_connect toggle exports"; else log "P2: verdict soft_connect toggle did not export"; fi
  else
    log "P2: verdict no soft_connect attribute"
  fi
fi
if [ -z "$EDGE" ]; then
  say "REPLUG THE CABLE (out, then in)"
  wait_for 120 replug-out '[ "$(chg)" = 0 ]' || true
  wait_for 120 replug-in '[ "$(chg)" = 1 ]' || true
  if wait_for 20 dms-replug '[ "$(dms)" = 1 ]'; then EDGE=replug; log "STEP2: replug exports"; else log "STEP2: replug did not export"; fi
fi
log "STEP2: edge=${EDGE:-<none>} dms=$(dms) mounted=$(grep -c ' /mnt/us ' /proc/mounts) lun=$(lunfiles)"

# ---------------- STEP 3: eject timeline, re-export, P8 ----------------
eject_wait() {
  # $1 label. Waits for the host eject: /mnt/us remounted, then driveModeState 0 + userstoreIsAvailable 1.
  e0=$(date +%s)
  say "ON THE PC RUN: util eject-kindle"
  wait_for 300 "$1-remount" 'mounted' || true
  log "P3[$1]: remount after $(($(date +%s) - e0))s chg=$(chg) lun=$(lunfiles)"
  wait_for 60 "$1-dms0" '[ "$(dms)" = 0 ] && [ "$(vget userstoreIsAvailable)" = 1 ]' || true
  log "P3[$1]: dms=$(dms) avail=$(vget userstoreIsAvailable) after $(($(date +%s) - e0))s"
  ca=$(canary_age)
  log "P4[$1]: inner pid $$ alive; canary pid $CAN $(kill -0 "$CAN" 2>/dev/null && echo alive || echo DEAD) age=${ca}s"
}

log "STEP 3 eject #1"
if [ "$(dms)" = 1 ] || ! mounted; then
  eject_wait eject1
  [ "$(canary_age)" -le 3 ] && log "P4: verdict setsid /tmp process survived drive mode" || log "P4: verdict canary stalled/dead"
  log "P3: verdict see P3[eject1] lines + POLL timeline in [poll] section"
else
  log "P3: not run (never exported)"; log "P4: not run (never exported)"
fi

if [ -n "$EDGE" ] && [ "$EDGE" != cont ]; then
  log "P5: re-run edge $EDGE after host power-off"
  [ "$EDGE" = replug ] && say "REPLUG THE CABLE AGAIN" || run_edge "$EDGE"
  say "ON THE PC: RUN lsblk - DOES THE KINDLE SHOW?"
  if wait_for 90 p5-export '[ "$(dms)" = 1 ] || ! mounted'; then
    log "P5: verdict device-side export after edge $EDGE (user confirms lsblk)"
    eject_wait eject2
  else
    log "P5: verdict edge $EDGE did not re-export after power-off"
  fi
else
  log "P5: not run (edge=${EDGE:-none})"
fi

# P8: only if volumd shows a writable disableMounting.
if echo "$VOLPROPS" | grep -q 'rw.*disableMounting' && [ -n "$EDGE" ] && [ "$EDGE" != replug ] && [ "$EDGE" != cont ] && mounted; then
  log "STEP 3b P8 disableMounting"
  lipc-set-prop "$VOL" disableMounting 1; log "P8: set disableMounting 1 rc=$? now=$(vget disableMounting)"
  run_edge "$EDGE"
  if wait_for 20 p8-export '[ "$(dms)" = 1 ] || ! mounted'; then
    log "P8: verdict disableMounting=1 did NOT stop the export"
    lipc-set-prop "$VOL" disableMounting 0; log "P8: reset 0 rc=$?"
    eject_wait eject3
  else
    log "P8: verdict disableMounting=1 stopped the export (dms=$(dms))"
    lipc-set-prop "$VOL" disableMounting 0; log "P8: reset 0 rc=$? now=$(vget disableMounting)"
  fi
else
  log "P8: not run (needs rw disableMounting, a replayable edge, /mnt/us mounted)"
fi

# ---------------- STEP 4: restore, launch datapad (P7), copy log ----------------
log "STEP 4 launch datapad"
wait_for 120 final-mounted 'mounted && [ "$(dms)" != 1 ]' || true
restore
dump_events
stop_bg
if mounted && [ "$(dms)" = 0 ] && [ -f /mnt/us/documents/datapad.sh ]; then
  sleep 5
  rm -f /tmp/datapad.heartbeat
  sh /mnt/us/documents/datapad.sh
  log "P7: datapad.sh rc=$?"
  wait_for 30 p7-heartbeat '[ -e /tmp/datapad.heartbeat ]' || true
  log "P7: pidof datapad=[$(pidof datapad)] heartbeat=$(ls -l /tmp/datapad.heartbeat 2>&1)"
  log "P7: datapad.log tail:"; tail -n 15 /mnt/us/datapad/logs/datapad.log 2>&1 || true
  [ -e /tmp/datapad.heartbeat ] && log "P7: verdict datapad started from the waiter (heartbeat present)" || log "P7: verdict datapad did NOT start (no heartbeat)"
else
  log "P7: not run (mounted=$(grep -c ' /mnt/us ' /proc/mounts) dms=$(dms))"
fi
log "== end $(date)"
if mounted && mkdir -p /mnt/us/datapad/logs; then
  cp "$LOG" "/mnt/us/datapad/logs/usbcycle-$(date +%s).log" && COPIED=1
fi
