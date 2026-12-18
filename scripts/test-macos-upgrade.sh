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
#     token (a provider needs one). A .dmg installed by hand asks once (SECURITY.md), so a prompt (SecurityAgent) here
#     is expected, and reported, with the item's access control in the out dir. The token never leaves the machine, nor
#     shows in the output.
#  3. The in-app update: a fictional 9.9.9 (this bundle as 9.9.9, re-signed with the release certificate,
#     GITVOLT_MACOS_SIGNING_IDENTITY, so it has GitVolt's designated requirement; ad hoc without one) on a fake GitHub
#     on 127.0.0.1 (scripts/fake-releases.py, GITVOLT_TEST_FORGE). Two fictional accounts, gitlab.example.com's and
#     github.com's, their tokens in per-account items this build may read, as after a user's Always Allow (in a keychain
#     of the test's own, first in the search list: it has no partition lists, so its access list lets the app in),
#     which the app copies into its own one item, in the login keychain, at launch. A script (GITVOLT_SCRIPT, with GITVOLT_TEST_KEYCHAIN so it uses the keychain) clicks the status bar's
#     pill and Install and restart; checked: the bundle in /Applications is 9.9.9's, a new process started from it,
#     the old build handed it both tokens (its log), 9.9.9 saved them as its own item (the partition list names its
#     cdhash) and read them at launch (a TLS connection to gitlab.example.com).
#     Any Keychain prompt during this step fails the job: an in-app update must ask nothing.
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
# The second account (step 3).
account2=default/github.com
shot() { screencapture -x "$out/$1.png" && echo "screenshot: $1.png"; }
login_keychain=$HOME/Library/Keychains/login.keychain-db
keychain_file=$login_keychain
# The keychain items' attributes and access control (their trusted apps and partition list), never their secrets.
acl() {
  security dump-keychain -a "$keychain_file" 2>/dev/null |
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
watcher=
test_keychain=
cleanup() {
  stop_all
  [ -n "$listener" ] && sudo kill "$listener" 2>/dev/null
  [ -n "$fake" ] && kill "$fake" 2>/dev/null
  [ -n "$watcher" ] && kill "$watcher" 2>/dev/null
  # Every item of the service: the per-account ones and GitVolt's one item (`:tokens.<n>`).
  for _ in $(seq 1 20); do security delete-generic-password -s gitvolt >/dev/null 2>&1 || break; done
  [ -n "$test_keychain" ] && security delete-keychain "$test_keychain" 2>/dev/null
  return 0
}
# Whether service gitvolt has an item `$1` (its attributes only: never a prompt).
has_item() { security find-generic-password -s gitvolt -a "$1" >/dev/null 2>&1; }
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
  # Expected: 1.8.1's item names 1.8.1 by its cdhash, and a .dmg installed by hand has no build to hand it over.
  prompted) echo "the keychain asked for the login password before giving 2.0 1.8.1's item, as it does once after a .dmg installed by hand (2-gpui-2.0.png)" ;;
  *) tail -30 "$out/2.0.log"; fail "2.0 neither connected to $host nor was asked for the keychain: it never read the token" ;;
esac
echo "$keychain" >"$out/keychain-result.txt"
grep -q '"theme": *"light"' "$support/settings.json" || fail "the settings lost their theme"
for d in "$HOME/Library/Application Support/gitvolt-gpui" "$HOME/Library/Caches/gitvolt-gpui"; do
  [ ! -e "$d" ] || fail "2.0 made $d: not GitVolt's own folders"
done
stop_all
# A dialog nobody answered goes with it: none over the next screenshots, nor taken for the next step's.
for _ in $(seq 1 20); do
  pgrep -x SecurityAgent >/dev/null || break
  sudo pkill -9 -x SecurityAgent 2>/dev/null || true
  sleep 0.5
done

step "the in-app update: a fictional 9.9.9 from a fake GitHub"
next=$work/release
mkdir -p "$next" "$work/stage"
ditto "$app" "$work/stage/GitVolt.app"
plutil -replace CFBundleShortVersionString -string 9.9.9 "$work/stage/GitVolt.app/Contents/Info.plist"
plutil -replace CFBundleVersion -string 9.9.9 "$work/stage/GitVolt.app/Contents/Info.plist"
# The release certificate, as a real update has: 2.0 hands its tokens only to a build with GitVolt's designated requirement.
sign=${GITVOLT_MACOS_SIGNING_IDENTITY:--}
codesign --force --options runtime --entitlements "$root/packaging/macos/GitVolt.entitlements" --sign "$sign" \
  --timestamp=none "$work/stage/GitVolt.app"
handoff=
if [ "$sign" != - ]; then
  d=$(codesign -d -r- "$work/stage/GitVolt.app" 2>/dev/null | sed -n 's/^designated => //p')
  [ "designated => $d" = "$(cat "$out/designated-2.0.txt")" ] || fail "9.9.9's designated requirement isn't 2.0's: $d"
  handoff=1
else
  echo "::warning::no GITVOLT_MACOS_SIGNING_IDENTITY: 9.9.9 is signed ad hoc, so 2.0 hands it no tokens and the Keychain checks after the update are skipped"
fi
hdiutil create -volname GitVolt -srcfolder "$work/stage" -fs HFS+ -format UDZO -ov "$next/GitVolt_9.9.9_aarch64.dmg" >/dev/null
(cd "$next" && shasum -a 256 GitVolt_9.9.9_aarch64.dmg >SHA256SUMS && cat SHA256SUMS)
python3 -I "$here/fake-releases.py" 8765 "$next" v9.9.9 >"$out/fake-releases.log" 2>&1 &
fake=$!
python3 -I -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["updateCheck"]=True; json.dump(s,open(p,"w"),indent=2)' \
  "$support/settings.json"
# Two accounts, both tokens in per-account items as 1.x and 2.0.x left them, which this build may read as after a user's
# Always Allow. In the login keychain that takes its partition list, which only its password changes; so they're in a
# keychain of the test's own, which has none, with the app in their access list. GitVolt's own item goes to the login
# keychain, the default one, partitions and all. Fictional tokens, never printed.
token2=fictional-token-$(uuidgen | tr -d -)
test_keychain=$work/tokens.keychain-db
kc_pass=$(openssl rand -hex 16)
security create-keychain -p "$kc_pass" "$test_keychain"
security set-keychain-settings "$test_keychain"
security unlock-keychain -p "$kc_pass" "$test_keychain"
# First in the search list, the others kept (the signing keychain among them).
list=("$test_keychain")
while IFS= read -r k; do
  k=${k#*\"}
  list+=("${k%\"}")
done < <(security list-keychains -d user)
security list-keychains -d user -s "${list[@]}"
python3 -I - "$support/profiles/default/profile.json" <<'PY'
import json, sys
p = sys.argv[1]
profile = json.load(open(p))
accounts = [a for a in profile["forgeAccounts"] if a["host"] != "github.com"]
accounts.append({"id": "github.com", "host": "github.com", "kind": "github",
                 "user": {"id": 8, "username": "ada-h", "name": "Ada Harbour", "webUrl": "https://github.com/ada-h"},
                 "storage": "keyring", "addedAt": 1764000001})
for a in accounts:
    a["storage"] = "keyring"
profile["forgeAccounts"] = accounts
json.dump(profile, open(p, "w"), indent=2)
PY
for _ in $(seq 1 20); do security delete-generic-password -s gitvolt >/dev/null 2>&1 || break; done
! security find-generic-password -s gitvolt "$login_keychain" >/dev/null 2>&1 ||
  fail "an item of service gitvolt is still in the login keychain"
for pair in "$account:$token" "$account2:$token2"; do
  security add-generic-password -s gitvolt -a "${pair%%:*}" -w "${pair#*:}" -T "$app" "$test_keychain"
done
keychain_file=$test_keychain
acl keychain-acl-per-account.txt
keychain_file=$login_keychain
# A Keychain prompt at any moment of this step fails it: a SecurityAgent that wasn't running before it. The one the step
# before left can outlive kill -9 (launchd starts it again), so the proof is also in what the app does: a prompt nobody
# answers blocks the read, and 2.0 would never write its own item, nor 9.9.9 connect to gitlab.example.com.
before=$(pgrep -x SecurityAgent | tr '\n' ' ' || true)
[ -z "$before" ] && echo "no SecurityAgent running" || echo "SecurityAgent still running (pid $before), from the step before"
: >"$work/prompts"
(while :; do
  for p in $(pgrep -x SecurityAgent); do
    case " $before " in *" $p "*) ;; *) echo "$(date +%s) $p" >>"$work/prompts" ;; esac
  done
  sleep 0.5
done) &
watcher=$!
: >"$work/connections.log"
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
  GITVOLT_TEST_FORGE=http://127.0.0.1:8765 GITVOLT_TEST_KEYCHAIN=1 "$exe" "$repo" >"$out/update.log" 2>&1 &
first=$!
# At launch the app copies both tokens into its own item (`:tokens.0`), with no prompt.
for _ in $(seq 1 15); do has_item ':tokens.0' && break; sleep 1; done
has_item ':tokens.0' || { tail -30 "$out/update.log"; fail "2.0 didn't copy the tokens into its own Keychain item (:tokens.0), or a Keychain prompt held the read"; }
acl keychain-acl-2.0.txt
for _ in $(seq 1 90); do grep -q 'GitVolt_9.9.9_aarch64.dmg' "$out/fake-releases.log" && break; sleep 1; done
grep -q 'GitVolt_9.9.9_aarch64.dmg' "$out/fake-releases.log" ||
  { cat "$out/fake-releases.log"; tail -30 "$out/update.log"; fail "the app never downloaded 9.9.9"; }
# The restarted app has the same environment: it gets a script that only shows it.
printf 'wait 8000\nshot %s/5-restarted.png\nwait 600000\n' "$out" >"$work/update.script"
for _ in $(seq 1 120); do
  ! kill -0 "$first" 2>/dev/null && [ "$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")" = 9.9.9 ] && break
  sleep 1
done
# From here, a connection is the restarted build's.
: >"$work/connections.log"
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
connected=
for _ in $(seq 1 30); do grep -q 'sni=True' "$work/connections.log" && { connected=1; break; }; sleep 1; done
sleep 4
echo "restarted: pid $again (was $first), from the 9.9.9 bundle"
ls "$HOME/Library/Caches/GitVolt" 2>/dev/null | tee "$out/caches.txt" || true
cp -R "$HOME/Library/Caches/GitVolt/logs" "$out/logs" 2>/dev/null || true
kill "$watcher" 2>/dev/null || true
watcher=
cp "$work/connections.log" "$out/9.9.9-connections.log"
step "the Keychain after the in-app update"
acl keychain-acl-9.9.9.txt
handed=$(cat "$HOME/Library/Caches/GitVolt/logs/"* 2>/dev/null | grep -Eo '(handed [0-9]+ forge token|forge tokens weren.t handed[^"]*|no forge tokens to hand)' | tail -1 || true)
echo "the old build: ${handed:-nothing logged}"
if [ -s "$work/prompts" ]; then
  fail "the Keychain asked for the login password during the in-app update ($(wc -l <"$work/prompts" | tr -d ' ') checks saw SecurityAgent; 5-restarted.png): it must ask nothing"
fi
if [ -n "$handoff" ]; then
  [ "$handed" = "handed 2 forge token" ] || fail "2.0 didn't hand both tokens to 9.9.9: ${handed:-nothing logged}"
  has_item ':tokens.1' || fail "9.9.9 didn't save the tokens as its own item (:tokens.1)"
  ! has_item ':tokens.0' || fail "2.0's item (:tokens.0) is still there after the hand-off"
  cdhash=$(codesign -dvvv "$app" 2>&1 | sed -n 's/^CDHash=//p' | head -1)
  grep -qi "cdhash:$cdhash" "$out/keychain-acl-9.9.9.txt" || fail "the item's partition list doesn't name 9.9.9 (cdhash $cdhash): keychain-acl-9.9.9.txt"
  [ -n "$connected" ] || { tail -30 "$out/update.log"; fail "9.9.9 never connected to $host: it didn't read the tokens (or a Keychain prompt held the read)"; }
  echo "9.9.9 got both tokens from 2.0, as its own item, and read them at launch with no prompt"
  keychain="$keychain; handed over in the update, no prompt"
fi
echo; echo "test-macos-upgrade: OK ($v over 1.8.1: settings, update; 1.8.1's keychain item $keychain)"
