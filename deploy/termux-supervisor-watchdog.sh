#!/data/data/com.termux/files/usr/bin/sh
# Keep glass-host running inside Termux and restart it after any exit,
# including exit code 42 emitted after a verified self-update.
BASE=${GLASS_BASE:-/data/data/com.termux/files/home/glass-app}
PIDFILE="$BASE/glass-host-watchdog.pid"
HOST_BIN=${GLASS_HOST_BIN:-"$BASE/bin/glass-host"}
HOST_CONFIG=${GLASS_HOST_CONFIG:-"$BASE/host.yaml"}
HOST_LOG="$BASE/glass-host.log"

if [ -s "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; then
    exit 0
fi
echo $$ > "$PIDFILE"

cleanup() {
    rm -f "$PIDFILE"
}
trap cleanup EXIT

[ -x "$HOST_BIN" ] || exit 0

(
    host_pid=""
    trap '[ -n "$host_pid" ] && kill "$host_pid" 2>/dev/null' TERM INT EXIT
    while true; do
        if [ -f "$HOST_LOG" ] && [ "$(wc -c < "$HOST_LOG" 2>/dev/null || echo 0)" -gt 10485760 ]; then
            mv -f "$HOST_LOG" "$HOST_LOG.1"
        fi
        "$HOST_BIN" run --config "$HOST_CONFIG" >> "$HOST_LOG" 2>&1 &
        host_pid=$!
        wait "$host_pid"
        code=$?
        host_pid=""
        if [ "$code" -eq 42 ]; then
            echo "$(date '+%Y-%m-%dT%H:%M:%SZ') glass-host applied update (code=42); restarting now" >> "$HOST_LOG"
            sleep 1
        else
            echo "$(date '+%Y-%m-%dT%H:%M:%SZ') glass-host exited code=$code; restarting in 5s" >> "$HOST_LOG"
            sleep 5
        fi
    done
) &
