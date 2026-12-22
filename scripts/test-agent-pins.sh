#!/usr/bin/env bash
# Self-test for scripts/agent-pins.py and scripts/check-agent-pins.sh, the remote agent the app pins
# (packaging/agent.json): `just pin-agent`'s file from a release's SHA256SUMS, what it refuses, and the release's check,
# which fails on the placeholder digests the file starts with. Fictional digests only.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "test-agent-pins: FAIL: $*" >&2; exit 1; }
eq() { [ "$2" = "$3" ] || fail "$1: expected '$3', got '$2'"; }
h() { printf '%064d' "$1"; }
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
export GITVOLT_AGENT_PINS=$work/agent.json

# The committed file: pinned, or placeholders a release refuses.
if ! python3 "$here/agent-pins.py" check "$here/../packaging/agent.json" 2>"$work/err"; then
  grep -qF 'placeholder digests' "$work/err" || fail "packaging/agent.json: $(cat "$work/err")"
fi

cat > "$work/SHA256SUMS" <<EOS
$(h 1)  gitvolt-agent-0.2.0-linux-x86_64.xz
$(h 2)  gitvolt-agent-0.2.0-linux-x86_64.gz
$(h 3) *gitvolt-agent-0.2.0-linux-aarch64.xz
$(h 4)  gitvolt-agent-0.2.0-linux-aarch64.gz
EOS
python3 "$here/agent-pins.py" write 0.2.0 "$work/SHA256SUMS" > /dev/null
eq version "$(jq -r .version "$work/agent.json")" 0.2.0
eq x86-xz "$(jq -r '.sha256["gitvolt-agent-0.2.0-linux-x86_64.xz"]' "$work/agent.json")" "$(h 1)"
eq count "$(python3 "$here/agent-pins.py" sums | grep -c .)" 4
python3 "$here/agent-pins.py" check > /dev/null || fail "a written file doesn't pass its check"

# Refused, and the file left as it was.
cp "$work/agent.json" "$work/before.json"
fails() { if python3 "$here/agent-pins.py" "$@" 2>/dev/null; then fail "accepted: $*"; fi; }
fails write 0.3.0 "$work/SHA256SUMS"
fails write v0.2.0 "$work/SHA256SUMS"
head -3 "$work/SHA256SUMS" > "$work/three"
fails write 0.2.0 "$work/three"
cmp -s "$work/agent.json" "$work/before.json" || fail "a refused write changed the file"

# From 0.2.0 both Windows agents too, or neither.
cp "$work/SHA256SUMS" "$work/six"
echo "$(h 5)  gitvolt-agent-0.2.0-windows-x86_64.gz" >> "$work/six"
fails write 0.2.0 "$work/six"
echo "$(h 6)  gitvolt-agent-0.2.0-windows-aarch64.gz" >> "$work/six"
python3 "$here/agent-pins.py" write 0.2.0 "$work/six" "$work/six.json" | grep -qF REMOTE_WINDOWS ||
  fail "pinning Windows agents doesn't say the web UI's constant must follow"
eq six "$(python3 "$here/agent-pins.py" sums "$work/six.json" | grep -c .)" 6
printf 'an app %s %s %s %s %s\n' "$(h 1)" "$(h 2)" "$(h 3)" "$(h 4)" "$(h 5)" > "$work/five"
if GITVOLT_AGENT_PINS=$work/six.json "$here/check-agent-pins.sh" "$work/five" > /dev/null; then
  fail "check-agent-pins.sh accepted a binary without a Windows agent's pin"
fi
printf '%s\n' "$(h 6)" >> "$work/five"
GITVOLT_AGENT_PINS=$work/six.json "$here/check-agent-pins.sh" "$work/five" > /dev/null ||
  fail "check-agent-pins.sh refused a binary carrying all six"

# The release's check: the binary carries each digest; placeholders fail, but only warn in a dry run.
printf 'an app %s %s %s %s\n' "$(h 1)" "$(h 2)" "$(h 3)" "$(h 4)" > "$work/app"
"$here/check-agent-pins.sh" "$work/app" > /dev/null || fail "check-agent-pins.sh refused a binary carrying the pins"
printf 'an app %s\n' "$(h 1)" > "$work/short"
if "$here/check-agent-pins.sh" "$work/short" > /dev/null; then fail "check-agent-pins.sh accepted a binary without the pins"; fi
jq '.sha256[] |= "PLACEHOLDER"' "$work/before.json" > "$work/agent.json"
fails check
if "$here/check-agent-pins.sh" "$work/app" > /dev/null; then fail "check-agent-pins.sh accepted placeholders"; fi
GITVOLT_DRY_RUN=1 "$here/check-agent-pins.sh" "$work/app" | grep -qF '::warning::' || fail "a dry run doesn't warn"
echo "test-agent-pins: OK"
