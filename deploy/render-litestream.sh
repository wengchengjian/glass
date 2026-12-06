#!/usr/bin/env bash
# Render /etc/glass/litestream.yml from deploy/litestream.yml.template.
#
# Usage (as root, with /etc/glass/litestream.env in place):
#   deploy/render-litestream.sh
#
# Overrides for staging or testing:
#   ENV_FILE=/path/litestream.env OUT=/tmp/litestream.yml deploy/render-litestream.sh
#
# The rendered file contains storage credentials: it is written 0600 and must
# never be committed. Values are substituted with envsubst; when envsubst is
# missing (e.g. minimal images without gettext), python3 renders instead.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
TEMPLATE=${TEMPLATE:-$HERE/litestream.yml.template}
ENV_FILE=${ENV_FILE:-/etc/glass/litestream.env}
OUT=${OUT:-/etc/glass/litestream.yml}
REQUIRED=(
  LITESTREAM_BUCKET
  LITESTREAM_PATH
  LITESTREAM_ENDPOINT
  LITESTREAM_REGION
  LITESTREAM_ACCESS_KEY_ID
  LITESTREAM_SECRET_ACCESS_KEY
)

die() { echo "错误：$*" >&2; exit 1; }

[ -f "$TEMPLATE" ] || die "缺少模板：$TEMPLATE"
[ -f "$ENV_FILE" ] || die "缺少凭据文件：$ENV_FILE（示例见 deploy/litestream.env.example）"

# shellcheck disable=SC1090
set -a
. "$ENV_FILE"
set +a

for var in "${REQUIRED[@]}"; do
  value=${!var:-}
  [ -n "$value" ] || die "$ENV_FILE 缺少 $var"
  case "$value" in
    *'<'*|*'>'*) die "$var 仍是占位值：$value" ;;
  esac
done

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

if command -v envsubst >/dev/null 2>&1; then
  envsubst < "$TEMPLATE" > "$tmp"
elif command -v python3 >/dev/null 2>&1; then
  python3 - "$TEMPLATE" <<'PY' > "$tmp"
import os
import sys
from string import Template

with open(sys.argv[1], encoding="utf-8") as fh:
    sys.stdout.write(Template(fh.read()).substitute(os.environ))
PY
else
  die "需要 envsubst 或 python3 之一"
fi

out_dir=$(dirname "$OUT")
[ -d "$out_dir" ] || install -d -m 700 "$out_dir"
install -m 600 "$tmp" "$OUT"
echo "已渲染 $OUT（0600）"

if command -v litestream >/dev/null 2>&1; then
  litestream databases -config "$OUT" >/dev/null || die "litestream 无法解析 $OUT"
  echo "litestream 配置校验通过"
else
  echo "未找到 litestream，跳过配置校验"
fi
