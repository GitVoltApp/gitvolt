#!/usr/bin/env bash
# Usage: scripts/check-agent-pins.sh <app binary> <SHA256SUMS> — the release's check that the app carries the remote
# agents' SHA-256s it was built with (GITVOLT_AGENT_SHA256SUMS, gitvolt-core's updates/agent.rs `PINNED`): it downloads
# only an agent whose digest it carries, so one missing would leave the remote form with nothing to send.
set -euo pipefail
bin=${1:?usage: check-agent-pins.sh <app binary> <SHA256SUMS>}
sums=${2:?usage: check-agent-pins.sh <app binary> <SHA256SUMS>}
n=0
while read -r hash name; do
  [ -n "$hash" ] || continue
  grep -qaF "$hash" "$bin" || { echo "::error::$bin doesn't carry the SHA-256 of $name ($hash)"; exit 1; }
  n=$((n + 1))
done < "$sums"
[ "$n" -gt 0 ] || { echo "::error::$sums names no agent"; exit 1; }
echo "$bin carries the $n agents' SHA-256s"
