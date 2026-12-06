#!/usr/bin/env bash
# Install glass-master and glass-host onto a remote Linux host.
#
# Usage:
#   HOST=my-server deploy/deploy-rust.sh
#   HOST=my-server SKIP_CONFIG=1 deploy/deploy-rust.sh
#
# Build the binaries first (example):
#   cargo build --release -p glass-master -p glass-host
#
# Binaries are read from DIST_DIR (default: target/release).
set -euo pipefail

HOST="${HOST:?set HOST to the ssh target}"
DEST="${DEST:-/opt/glass}"
BIN_DIR="$DEST/bin"
DATA_DIR="${DATA_DIR:-$DEST/data}"
CONF_DIR="${CONF_DIR:-/etc/glass}"
DIST_DIR="${DIST_DIR:-target/release}"

die() { echo "error: $*" >&2; exit 1; }

[ -f "$DIST_DIR/glass-master" ] || die "missing $DIST_DIR/glass-master"
[ -f "$DIST_DIR/glass-host" ] || die "missing $DIST_DIR/glass-host"

echo "==> checking binary architecture (linux x86_64)"
for bin in glass-master glass-host; do
  if command -v file >/dev/null 2>&1; then
    desc="$(file -b "$DIST_DIR/$bin")"
    case "$desc" in
      *ELF*64-bit*x86-64*) echo "    ok  $bin" ;;
      *) die "$bin is not a linux x86_64 ELF: $desc" ;;
    esac
  fi
done

echo "==> installing binaries to $HOST:$BIN_DIR"
ssh "$HOST" "mkdir -p '$BIN_DIR' '$DATA_DIR' '$CONF_DIR'"
scp "$DIST_DIR/glass-master" "$DIST_DIR/glass-host" "$HOST:$BIN_DIR/"
ssh "$HOST" "chmod 755 '$BIN_DIR/glass-master' '$BIN_DIR/glass-host'"

if [ ! "${SKIP_CONFIG:-}" = "1" ]; then
  echo "==> installing config templates (existing files are kept)"
  ssh "$HOST" "test -f '$CONF_DIR/master.yaml' || cp /dev/null '$CONF_DIR/master.yaml'"
  if ! ssh "$HOST" "test -s '$CONF_DIR/master.yaml'"; then
    scp deploy/master.example.yaml "$HOST:$CONF_DIR/master.yaml"
    ssh "$HOST" "chmod 600 '$CONF_DIR/master.yaml'"
    echo "    !! edit $CONF_DIR/master.yaml (cluster_token / credential_key) before starting"
  fi
fi

echo "==> installing systemd units"
scp deploy/glass-master-rust.service "$HOST:/etc/systemd/system/glass-master-rust.service"
scp deploy/glass-host.service "$HOST:/etc/systemd/system/glass-host.service"
ssh "$HOST" "systemctl daemon-reload && systemctl enable glass-master-rust glass-host"

echo "==> starting services"
ssh "$HOST" "systemctl restart glass-master-rust glass-host"
ssh "$HOST" "sleep 2 && systemctl --no-pager --lines=10 status glass-master-rust glass-host || true"

echo "==> health check"
ssh "$HOST" "curl -fsS -m 5 http://127.0.0.1:8081/healthz && echo" \
  || die "health check failed: journalctl -u glass-master-rust -n 50"

echo
echo "done. dashboard: http://127.0.0.1:8081 (put a tunnel or reverse proxy in front)."
