#!/bin/sh
# Wi-Fi probe, attached, UI stays up. Aborts unless the OTA block is verified.
set -u
LOGDIR=/mnt/us/datapad/logs
mkdir -p "$LOGDIR"
LOG=$LOGDIR/wifi-$(date +%s).log
log() { echo "$(date +%T) $*" | tee -a "$LOG"; }
if ! cp /mnt/us/datapad/bin/datapad-probe /tmp/datapad-probe || ! chmod +x /tmp/datapad-probe; then
  log "copy of datapad-probe to /tmp failed"
  exit 1
fi
if ! /tmp/datapad-probe ota-check >>"$LOG" 2>&1; then
  log "OTA block not verified - Wi-Fi probe aborted"
  exit 0
fi
log "OTA block verified"
cm=com.lab126.wifid
orig=$(lipc-get-prop com.lab126.cmd wirelessEnable 2>&1)
last=$(lipc-get-prop $cm cmState 2>&1)
log "initial cmState=$last wirelessEnable=$orig"
lipc-set-prop com.lab126.cmd wirelessEnable 1 >>"$LOG" 2>&1
log "wirelessEnable set to 1 (rc=$?)"
i=0
while [ "$i" -lt 45 ]; do
  sleep 2
  i=$((i + 1))
  s=$(lipc-get-prop $cm cmState 2>&1)
  if [ "$s" != "$last" ]; then
    log "t=$((i * 2))s cmState $last -> $s"
    last=$s
  fi
done
log "final-poll cmState=$last"
ip -o addr >>"$LOG" 2>&1
URLF=/mnt/us/datapad/wifi-url.txt
if [ -f "$URLF" ]; then
  url=$(head -n 1 "$URLF")
  t0=$(date +%s)
  n=$(busybox wget -q -O - "$url" 2>>"$LOG" | wc -c)
  log "fetch $url -> $n bytes in $(($(date +%s) - t0))s"
else
  log "no $URLF; fetch step skipped"
fi
lipc-set-prop com.lab126.cmd wirelessEnable "$orig" >>"$LOG" 2>&1
log "wirelessEnable restored to $orig (rc=$?); cmState=$(lipc-get-prop $cm cmState 2>&1)"
