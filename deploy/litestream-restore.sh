#!/usr/bin/env bash
# Restore data/catalog.db from the Litestream replica (Cloudflare R2) after data loss.
#
# Usage (as root, with /etc/glass/litestream.yml + /etc/glass/litestream.env in place):
#   deploy/litestream-restore.sh
#
# Full procedure and drill checklist: docs/runbooks/litestream-restore.md
#
# The current database (if any) is moved aside as catalog.db.broken.<timestamp>, and the
# restored copy is integrity-checked before it is put in place.
set -euo pipefail

CONFIG=${LITESTREAM_CONFIG:-/etc/glass/litestream.yml}
DB=${GLASS_CATALOG_DB:-/opt/glass/data/catalog.db}
SERVICE=${GLASS_MASTER_SERVICE:-glass-master-litestream}
RESTORE="${DB}.restore"
STAMP=$(date +%Y%m%d%H%M%S)

if ! command -v litestream >/dev/null 2>&1; then
  echo "litestream is not installed (expected /usr/local/bin/litestream)" >&2
  exit 1
fi
if [ ! -f "$CONFIG" ]; then
  echo "missing Litestream config: $CONFIG" >&2
  exit 1
fi

echo "stopping ${SERVICE}"
systemctl stop "$SERVICE" 2>/dev/null || true

if [ -f "$DB" ]; then
  echo "moving current database to ${DB}.broken.${STAMP}"
  mv "$DB" "${DB}.broken.${STAMP}"
  [ -f "${DB}-wal" ] && mv "${DB}-wal" "${DB}.broken.${STAMP}-wal"
  [ -f "${DB}-shm" ] && mv "${DB}-shm" "${DB}.broken.${STAMP}-shm"
fi

echo "restoring $DB from Litestream replica"
litestream restore -config "$CONFIG" -o "$RESTORE" "$DB"

if command -v sqlite3 >/dev/null 2>&1; then
  check=$(sqlite3 "$RESTORE" 'PRAGMA integrity_check;')
  if [ "$check" != "ok" ]; then
    echo "restored database failed integrity_check: $check" >&2
    echo "left at $RESTORE for inspection; service NOT started" >&2
    exit 1
  fi
fi

mv "$RESTORE" "$DB"
chmod 600 "$DB"
echo "starting ${SERVICE}"
systemctl start "$SERVICE"
systemctl --no-pager --lines=0 status "$SERVICE" || true
echo "restore complete; verify /metrics and /healthz before reconnecting hosts"
