#!/usr/bin/env bash
# Usage: scripts/test-macos-upgrade.sh <GitVolt_*_aarch64.dmg> <out dir>   (release.yml's macos-upgrade job)
# The .dmg must be built with GITVOLT_TEST_HOOKS=1 (a dry run's is): a packaged build otherwise ignores the
# GITVOLT_SCRIPT, GITVOLT_DEBUG_PIPE and GITVOLT_TEST_FORGE this drives it with.
#
# GitVolt 2.0's .dmg installed over 1.8.1 (the Chromium-based app), on a throwaway macOS runner: it installs apps
# in /Applications, edits /etc/hosts and listens on port 443, so never on a Mac of your own.
#  1. 1.8.1's .dmg from its GitHub release (checked against SHA256SUMS) into /Applications. A user's 1.8.1 settings and
#     profile: the light theme, a fictional repository with a fictional GitLab account, its fictional token in the
#     fallback file. 1.8.1 started on that repository moves the token into the login keychain (service `gitvolt`), as it
#     does once a keychain is there, and is quit.
#  2. The new .dmg's GitVolt.app in its place, as dragging it to Applications does. Checked: no CEF left, the signature
#     and the hardened runtime, on the bundle and on the running process; it starts on the repository in GitVolt's own
#     folders with 1.8.1's settings (the light theme in the screenshot); and whether it reads 1.8.1's keychain item
#     without a prompt: gitlab.example.com is 127.0.0.1 here, and a TLS connection to it comes only once the app has the
#     token (a provider needs one); a prompt (SecurityAgent) is a warning, with the item's access control in the out
#     dir. The token never leaves the machine, nor shows in the output.
#  3. The in-app update: a fictional 9.9.9 (this bundle as 9.9.9, re-signed ad hoc) on a fake GitHub on 127.0.0.1
#     (scripts/fake-releases.py, GITVOLT_TEST_FORGE). A script (GITVOLT_SCRIPT) clicks the status bar's pill and Install
#     and restart; checked: the bundle in /Applications is 9.9.9's, and a new process started from it.
# Screenshots, logs and the dump go to the out dir.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
fail() { echo "test-macos-upgrade: FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
[ "$(uname -s)" = Darwin ] || fail "macOS only"
[ $# = 2 ] || fail "usage: test-macos-upgrade.sh <GitVolt_*.dmg> <out dir>"
new_dmg=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
[ -f "$new_dmg" ] || fail "no $1"
mkdir -p "$2"
out=$(cd "$2" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-macos-upgrade.XXXXXX")
app=/Applications/GitVolt.app
exe=$app/Contents/MacOS/GitVolt
support="$HOME/Library/Application Support/GitVolt"
host=gitlab.example.com
account=default/$host
shot() { screencapture -x "$out/$1.png" && echo "screenshot: $1.png"; }
# The keychain item's attributes and access control (its trusted apps and partition list), never its secret.
acl() {
  security dump-keychain -a "$HOME/Library/Keychains/login.keychain-db" 2>/dev/null |
    awk '/^keychain: /{ if (keep) print block; block=""; keep=0 } { block = block $0 "\n" } /"svce"<blob>="gitvolt"/{ keep=1 } END { if (keep) print block }' >"$out/$1"
  grep -E 'partition|applications|description|cdhash|teamid' "$out/$1" | sort | uniq -c | head -20
}
running() { pgrep -f "^$exe" || true; }
# Stops every GitVolt process: TERM, then KILL what's left.
stop_all() {
  local pids
  pids=$(running)
  [ -z "$pids" ] && return 0
  kill $pids 2>/dev/null || true
  for _ in $(seq 1 20); do [ -z "$(running)" ] && return 0; sleep 0.5; done
  running | xargs kill -9 2>/dev/null || true
}
listener=
fake=
cleanup() {
  stop_all
  [ -n "$listener" ] && sudo kill "$listener" 2>/dev/null
  [ -n "$fake" ] && kill "$fake" 2>/dev/null
  security delete-generic-password -s gitvolt -a "$account" >/dev/null 2>&1 || true
  return 0
}
trap cleanup EXIT

install_dmg() {
  local mnt=$work/mnt
  mkdir -p "$mnt"
  hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$1" >/dev/null
  # As Finder's Replace: the old bundle goes whole.
  rm -rf "$app"
  ditto "$mnt/GitVolt.app" "$app"
  hdiutil detach -quiet "$mnt" || hdiutil detach -quiet -force "$mnt"
}

step "1.8.1 (CEF) from its release"
old=$work/v1.8.1
mkdir -p "$old"
base=https://github.com/GitVoltApp/gitvolt/releases/download/v1.8.1
for a in SHA256SUMS GitVolt_1.8.1_aarch64.dmg; do
  curl -fsSL --retry 3 -o "$old/$a" "$base/$a"
done
(cd "$old" && grep ' GitVolt_1.8.1_aarch64.dmg$' SHA256SUMS | shasum -a 256 -c -) || fail "1.8.1's .dmg doesn't match SHA256SUMS"
install_dmg "$old/GitVolt_1.8.1_aarch64.dmg"
[ -d "$app/Contents/Frameworks/Chromium Embedded Framework.framework" ] || fail "1.8.1 has no CEF framework: not the CEF app"
plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist"
codesign -dvv "$app" 2>&1 | grep -E '^(Identifier|Authority|Signature)[= ]' || true
echo "designated => $(codesign -d -r- "$app" 2>/dev/null | sed -n 's/^designated => //p')" | tee "$out/designated-1.8.1.txt"

step "a user's 1.8.1 settings, profile and fictional account"
repo=$HOME/repos/fictional-orbit
mkdir -p "$repo"
git -C "$repo" init -q -b main
printf '# Orbit\n\nA fictional repository.\n' >"$repo/README.md"
git -C "$repo" add README.md
GIT_AUTHOR_NAME='Ada Harbour' GIT_AUTHOR_EMAIL=ada@example.com GIT_COMMITTER_NAME='Ada Harbour' \
  GIT_COMMITTER_EMAIL=ada@example.com git -C "$repo" commit -q -m 'Start the orbit'
git -C "$repo" remote add origin "https://$host/fictional/orbit.git"
mkdir -p "$support/profiles/default"
chmod 700 "$support"
printf '%s\n' '{"version":2,"activeProfile":"default","theme":"light","updateCheck":false,"gravatar":false,"fetchIntervalSecs":0,"forgeAvatars":false}' >"$support/settings.json"
cat >"$support/profiles/default/profile.json" <<JSON
{"version":1,"id":"default","name":"Default",
 "recent":[{"path":"$repo","name":"fictional-orbit","pinned":true,"openedAt":1764000000}],
 "forgeAccounts":[{"id":"$host","host":"$host","kind":"gitlab",
   "user":{"id":7,"username":"ada","name":"Ada Harbour","webUrl":"https://$host/ada"},
   "storage":"file","version":"17.0.0","versionCheckedAt":0,"addedAt":1764000000}]}
JSON
# A fictional token, never printed: only its presence is checked.
token=fictional-token-$(uuidgen | tr -d -)
(umask 077 && printf '{"version":1,"tokens":{"%s":"%s"}}\n' "$account" "$token" >"$support/forge-tokens")
security delete-generic-password -s gitvolt -a "$account" >/dev/null 2>&1 || true

step "gitlab.example.com is this machine, where a listener notes each TLS connection"
echo "127.0.0.1 $host" | sudo tee -a /etc/hosts >/dev/null
sudo dscacheutil -flushcache || true
cat >"$work/listener.py" <<'PY'
import socket, sys, time
log = open(sys.argv[1], "a", buffering=1)
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", 443))
s.listen(16)
while True:
    c, _ = s.accept()
    c.settimeout(2)
    try:
        hello = c.recv(4096)
    except OSError:
        hello = b""
    # A TLS ClientHello starts 0x16 0x03; the server name is in it, the token isn't (it would come after the handshake).
    tls = hello[:1] == b"\x16"
    sni = sys.argv[2].encode() in hello
    log.write("%d tls=%s sni=%s\n" % (time.time(), tls, sni))
    c.close()
PY
: >"$work/connections.log"
sudo python3 -I "$work/listener.py" "$work/connections.log" "$host" &
listener=$!
sleep 1

step "1.8.1 started on the repository: it moves the token to the keychain"
"$exe" "$repo" >"$out/1.8.1.log" 2>&1 &
moved=
for _ in $(seq 1 90); do
  if security find-generic-password -s gitvolt -a "$account" >/dev/null 2>&1; then moved=1; break; fi
  sleep 1
done
sleep 5
shot 1-cef-1.8.1
[ -n "$moved" ] || { tail -30 "$out/1.8.1.log"; fail "1.8.1 didn't put the token in the keychain (service gitvolt, account $account)"; }
echo "keychain: service gitvolt, account $account, written by 1.8.1"
acl keychain-acl-1.8.1.txt
grep -q "$token" "$support/forge-tokens" 2>/dev/null && fail "the token is still in the fallback file"
echo "1.8.1's connections to $host: $(wc -l <"$work/connections.log")"
# TERM: what's checked was written when the token moved. (An Apple event's quit could put the Automation consent's
# dialog over the screenshots.)
stop_all
pkill -f 'GitVolt Helper' 2>/dev/null || true
grep -q '"storage": *"keyring"' "$support/profiles/default/profile.json" ||
  fail "1.8.1 didn't record the account's token as in the keychain: $(grep -o '"storage": *"[a-z]*"' "$support/profiles/default/profile.json")"
cp "$support/settings.json" "$out/settings-1.8.1.json"
grep -q '"theme": *"light"' "$support/settings.json" || fail "1.8.1's settings lost the theme"
ls "$support" | tee "$out/support-1.8.1.txt"

step "2.0 (GPUI) over it"
install_dmg "$new_dmg"
[ ! -e "$app/Contents/Frameworks" ] || fail "CEF's frameworks are still in the bundle: $(ls "$app/Contents/Frameworks")"
v=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
echo "GitVolt.app $v: $(find "$app" -type f | wc -l | tr -d ' ') files, $(du -sh "$app" | cut -f1)"
codesign --verify --deep --strict "$app" || fail "the signature doesn't verify"
info=$(codesign -dvv "$app" 2>&1)
grep -E '^(Identifier|Authority|Signature)[= ]' <<<"$info" || true
grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$info" || fail "the bundle isn't signed with the hardened runtime"
echo "designated => $(codesign -d -r- "$app" 2>/dev/null | sed -n 's/^designated => //p')" | tee "$out/designated-2.0.txt"
if [ "$(cat "$out/designated-1.8.1.txt")" != "$(cat "$out/designated-2.0.txt")" ]; then
  echo "test-macos-upgrade: warning: the designated requirement differs from 1.8.1's: the keychain may ask"
fi

step "2.0 started as a user would (no script) on the repository: 1.8.1's settings and keychain item"
: >"$work/connections.log"
mkfifo "$work/pipe"
GITVOLT_DEBUG_PIPE=$work/pipe "$exe" "$repo" >"$out/2.0.log" 2>&1 &
first=$!
up=
for _ in $(seq 1 60); do
  echo dump >"$work/pipe" &
  sleep 1
  if [ -s "$work/pipe.out" ]; then up=1; break; fi
  kill -0 "$first" 2>/dev/null || { cat "$out/2.0.log"; fail "2.0 exited at the start"; }
done
[ -n "$up" ] || { tail -30 "$out/2.0.log"; fail "2.0's window never answered"; }
# The running process: signed, and under the hardened runtime (codesign takes a pid).
proc=$(codesign -dvv "$first" 2>&1 || true)
echo "$proc" | grep -E '^(Identifier|CodeDirectory)' | tee "$out/running-2.0.txt"
grep -Eq 'flags=0x[0-9a-f]+\([^)]*runtime' <<<"$proc" || fail "the running 2.0 isn't under the hardened runtime"
# The keychain gives the item, or asks for the login password (SecurityAgent's dialog, which nothing here answers).
keychain=
for _ in $(seq 1 60); do
  if grep -q 'sni=True' "$work/connections.log"; then keychain='read'; break; fi
  if pgrep -x SecurityAgent >/dev/null; then keychain='prompted'; break; fi
  sleep 1
done
sleep 3
shot 2-gpui-2.0
echo dump >"$work/pipe"
sleep 2
cp "$work/pipe.out" "$out/2.0-dump.json" 2>/dev/null || true
cp "$work/connections.log" "$out/2.0-connections.log"
case $keychain in
  read) echo "2.0 read 1.8.1's keychain item with no prompt, and connected to $host with it" ;;
  # A finding to report, not a broken package: the rest still runs.
  prompted) echo "::warning::the keychain asked for the login password before giving 2.0 1.8.1's item (2-gpui-2.0.png)" ;;
  *) tail -30 "$out/2.0.log"; fail "2.0 neither connected to $host nor was asked for the keychain: it never read the token" ;;
esac
echo "$keychain" >"$out/keychain-result.txt"
grep -q '"theme": *"light"' "$support/settings.json" || fail "the settings lost their theme"
for d in "$HOME/Library/Application Support/gitvolt-gpui" "$HOME/Library/Caches/gitvolt-gpui"; do
  [ ! -e "$d" ] || fail "2.0 made $d: not GitVolt's own folders"
done
stop_all
# A dialog nobody answered goes with it: none over the next screenshots.
sudo pkill -x SecurityAgent 2>/dev/null || true

step "the in-app update: a fictional 9.9.9 from a fake GitHub"
next=$work/release
mkdir -p "$next" "$work/stage"
ditto "$app" "$work/stage/GitVolt.app"
plutil -replace CFBundleShortVersionString -string 9.9.9 "$work/stage/GitVolt.app/Contents/Info.plist"
plutil -replace CFBundleVersion -string 9.9.9 "$work/stage/GitVolt.app/Contents/Info.plist"
codesign --force --options runtime --entitlements "$root/packaging/macos/GitVolt.entitlements" --sign - \
  --timestamp=none "$work/stage/GitVolt.app"
hdiutil create -volname GitVolt -srcfolder "$work/stage" -fs HFS+ -format UDZO -ov "$next/GitVolt_9.9.9_aarch64.dmg" >/dev/null
(cd "$next" && shasum -a 256 GitVolt_9.9.9_aarch64.dmg >SHA256SUMS && cat SHA256SUMS)
python3 -I "$here/fake-releases.py" 8765 "$next" v9.9.9 >"$out/fake-releases.log" 2>&1 &
fake=$!
python3 -I -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["updateCheck"]=True; json.dump(s,open(p,"w"),indent=2)' \
  "$support/settings.json"
# The check runs 10 s after the start; then the pill, the dialog and Install and restart.
cat >"$work/update.script" <<EOF
wait 16000
shot $out/3-pill.png
clickon status-update
wait 2000
shot $out/4-dialog.png
clickon update-install
wait 120000
EOF
GITVOLT_SCRIPT=$work/update.script GITVOLT_SHOT_CMD=$root/crates/gitvolt-gpui/tools/smoke-shot.sh \
  GITVOLT_TEST_FORGE=http://127.0.0.1:8765 "$exe" >"$out/update.log" 2>&1 &
first=$!
for _ in $(seq 1 90); do grep -q 'GitVolt_9.9.9_aarch64.dmg' "$out/fake-releases.log" && break; sleep 1; done
grep -q 'GitVolt_9.9.9_aarch64.dmg' "$out/fake-releases.log" ||
  { cat "$out/fake-releases.log"; tail -30 "$out/update.log"; fail "the app never downloaded 9.9.9"; }
# The restarted app has the same environment: it gets a script that only shows it.
printf 'wait 8000\nshot %s/5-restarted.png\nwait 600000\n' "$out" >"$work/update.script"
for _ in $(seq 1 120); do
  ! kill -0 "$first" 2>/dev/null && [ "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = 9.9.9 ] && break
  sleep 1
done
cat "$out/fake-releases.log"
[ "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = 9.9.9 ] ||
  { tail -30 "$out/update.log"; fail "/Applications/GitVolt.app isn't 9.9.9's after the update"; }
! kill -0 "$first" 2>/dev/null || fail "the first GitVolt is still running"
again=
for _ in $(seq 1 60); do
  again=$(running | grep -vx "$first" | head -1 || true)
  [ -n "$again" ] && break
  sleep 0.5
done
[ -n "$again" ] || fail "GitVolt didn't start again after the update"
sleep 12
echo "restarted: pid $again (was $first), from the 9.9.9 bundle"
ls "$HOME/Library/Caches/GitVolt" 2>/dev/null | tee "$out/caches.txt" || true
cp -R "$HOME/Library/Caches/GitVolt/logs" "$out/logs" 2>/dev/null || true
echo; echo "test-macos-upgrade: OK ($v over 1.8.1: settings, update; 1.8.1's keychain item $keychain)"
