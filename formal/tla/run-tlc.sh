#!/usr/bin/env bash
# Local TLC runner for the formal-methods pilot. No CI; run from a checkout.
#
# TLA2TOOLS_JAR overrides the jar path (default: formal/tla/tla2tools.jar).
# The jar is downloaded once from the official TLA+ release if missing.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
jar="${TLA2TOOLS_JAR:-$here/tla2tools.jar}"

if [[ ! -f "$jar" ]]; then
  echo "downloading tla2tools.jar (v1.7.4)..." >&2
  curl -fL --retry 3 --max-time 180 \
    -o "$jar" \
    https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar
fi

run_spec() {
  local name="$1"
  echo "== TLC: $name ==" >&2
  (cd "$here" && java -XX:+UseParallelGC -cp "$jar" tlc2.TLC \
    -config "$name.cfg" "$name.tla")
}

run_spec SessionAuth
run_spec TenantBudget
run_spec TaskLeaseAffinity
run_spec WsReconnectLifecycle
run_spec OtaRollout
