#!/usr/bin/env bash
# Usage: scripts/check-agent-pins.sh [<app binary>] — the release's check of the remote agent the app pins
# (packaging/agent.json, gitvolt-core's updates/agent.rs `PINS_JSON`): the file has real digests, not the placeholders
# `just pin-agent` replaces, and the binary, when named, carries each of them (a packaged build embeds the file). The
# app downloads only an agent whose digest it carries, so an unpinned release would leave the remote form with nothing
# to send. GITVOLT_DRY_RUN=1 (a dry run of the release workflow) turns placeholders into a warning and skips the binary.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-}
if ! sums=$(python3 "$here/agent-pins.py" sums 2>&1); then
  if [ "${GITVOLT_DRY_RUN:-}" = 1 ]; then
    echo "::warning::${sums#agent-pins: } (fine for a dry run, refused for a release)"
    exit 0
  fi
  echo "::error::${sums#agent-pins: }"
  exit 1
fi
[ -n "$bin" ] || { echo "packaging/agent.json pins the remote agent"; exit 0; }
n=0
while read -r hash name; do
  grep -qaF "$hash" "$bin" || { echo "::error::$bin doesn't carry the SHA-256 of $name ($hash)"; exit 1; }
  n=$((n + 1))
done <<<"$sums"
# Four for Linux, and two for Windows from 0.2.0 (agent-pins.py checked which).
[ "$n" = 4 ] || [ "$n" = 6 ] || { echo "::error::packaging/agent.json names $n agents, not 4 or 6"; exit 1; }
echo "$bin carries the $n agents' SHA-256s"
