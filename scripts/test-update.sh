#!/usr/bin/env bash
# Usage: scripts/test-update.sh [--out <dir>] [<GitVolt_*_amd64.deb>]   (`just test-update`)
#
# The app's own update, end to end, in a throwaway ubuntu:26.04 container (GITVOLT_UPGRADE_DEB_IMAGE; Docker and
# the network): its .deb (default: target/release/bundle/deb, from `GITVOLT_TEST_HOOKS=1 just package`: a packaged
# build reads GITVOLT_TEST_FORGE only when compiled to, and a release never is) installed, and a fictional
# release v9.9.9 (the same package as version 9.9.9, and its SHA256SUMS) served by a fake GitHub on 127.0.0.1
# (scripts/fake-releases.py), which the app asks with GITVOLT_TEST_FORGE set. The app, on Xvfb: the automatic check
# finds 9.9.9, the status bar's pill opens the update dialog, Install and restart downloads it, checks it against
# SHA256SUMS, installs it with `pkexec apt install`, and starts again. Checked: apt upgraded `gitvolt` to 9.9.9, the
# app ran the install the .deb's way (its log), and a new process came back with its window. Containers have no polkit,
# so `pkexec` is a stand-in that runs the command as the (root) user, and the app runs as root. The clicks are xdotool's,
# in the container's own Xvfb, at the places the screenshots in the out dir (default target/update-test/out) show.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
fail() { echo "test-update: FAIL: $*" >&2; exit 1; }
out=$root/target/update-test/out
deb=
while [ $# -gt 0 ]; do
  case $1 in
    --out) out=$2; shift 2 ;;
    *.deb) deb=$1; shift ;;
    *) fail "usage: test-update.sh [--out <dir>] [<GitVolt_*_amd64.deb>]" ;;
  esac
done
if [ -z "$deb" ]; then
  debs=("$root"/target/release/bundle/deb/GitVolt_*_amd64.deb)
  [ ${#debs[@]} = 1 ] && [ -f "${debs[0]}" ] || fail "expected one .deb in target/release/bundle/deb: just package"
  deb=${debs[0]}
fi
deb=$(realpath "$deb")
mkdir -p "$out"
out=$(realpath "$out")
name=gitvolt-update-$$
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT INT TERM
docker run --rm --name "$name" -v "$deb:/pkg/$(basename "$deb"):ro" -e DEB="/pkg/$(basename "$deb")" \
  -e PILL_AT="${GITVOLT_PILL_AT:-}" -e INSTALL_AT="${GITVOLT_INSTALL_AT:-}" \
  -v "$here/fake-releases.py:/check/fake-releases.py:ro" -v "$out:/out" "${GITVOLT_UPGRADE_DEB_IMAGE:-ubuntu:26.04}" bash -c '
set -euo pipefail
fail() { echo "test-update: FAIL: $*" >&2; tail -n 30 /tmp/app.log /tmp/fake.log 2>/dev/null >&2; exit 1; }
step() { echo; echo "== $*"; }
shot() { xwd -display :77 -root -silent | xwdtopnm 2>/dev/null | pnmtopng > "/out/$1.png"; echo "screenshot: $1.png"; }
export DEBIAN_FRONTEND=noninteractive
step "the .deb installed"
apt-get update -q >/dev/null
apt-get install -y -q --no-install-recommends "$DEB" xvfb x11-utils x11-apps xdotool netpbm python3 >/tmp/apt.log 2>&1 ||
  { tail -20 /tmp/apt.log; fail "apt install"; }
echo "gitvolt $(dpkg-query -W -f "\${Version}" gitvolt)"

step "release v9.9.9: the same package as 9.9.9, and SHA256SUMS"
mkdir -p /tmp/next /srv/release
dpkg-deb -R "$DEB" /tmp/next
sed -i "s/^Version: .*/Version: 9.9.9/" /tmp/next/DEBIAN/control
dpkg-deb --root-owner-group -Zgzip --build /tmp/next /srv/release/GitVolt_9.9.9_amd64.deb >/dev/null
(cd /srv/release && sha256sum GitVolt_9.9.9_amd64.deb > SHA256SUMS && cat SHA256SUMS)
python3 /check/fake-releases.py 8765 /srv/release v9.9.9 >/tmp/fake.log 2>&1 &

# No polkit in a container: the stand-in runs the command itself (the app runs as root here).
printf "#!/bin/sh\necho \"pkexec stand-in: \$*\" >&2\nexec \"\$@\"\n" > /usr/local/bin/pkexec
chmod 755 /usr/local/bin/pkexec

step "GitVolt on Xvfb, asking the fake GitHub"
mkdir -p /root/.config/gitvolt /tmp/runtime && chmod 700 /tmp/runtime
printf "%s\n" "{\"version\":2,\"activeProfile\":\"default\",\"updateCheck\":true,\"gravatar\":false,\"fetchIntervalSecs\":0}" > /root/.config/gitvolt/settings.json
Xvfb :77 -screen 0 1600x900x24 -nolisten tcp >/tmp/xvfb.log 2>&1 &
sleep 1
env DISPLAY=:77 XDG_RUNTIME_DIR=/tmp/runtime GITVOLT_TEST_FORGE=http://127.0.0.1:8765 PATH=/usr/local/bin:/usr/bin:/bin \
  gitvolt >/tmp/app.log 2>&1 &
first=$!
win=
for _ in $(seq 1 120); do
  win=$(xwininfo -display :77 -root -tree 2>/dev/null | awk "/\\(\"gitvolt\" \"gitvolt\"\\)/ { print \$1; exit }")
  [ -n "$win" ] && break
  sleep 0.5
done
[ -n "$win" ] || fail "no window"
geo=$(xwininfo -display :77 -id "$win" | awk "/Absolute upper-left X/ { x = \$NF } /Absolute upper-left Y/ { y = \$NF } /Width:/ { w = \$NF } /Height:/ { h = \$NF } END { print x, y, w, h }")
read -r wx wy ww wh <<<"$geo"
echo "window $win at $wx,$wy, ${ww}x$wh"

step "the automatic check finds 9.9.9 (10 s after the start)"
for _ in $(seq 1 60); do grep -q "releases/download/v9.9.9/SHA256SUMS\|GET /github/repos" /tmp/fake.log && break; sleep 1; done
grep -q "GET /github/repos/GitVoltApp/gitvolt/releases" /tmp/fake.log ||
  fail "the app never asked for the releases (was the .deb built with GITVOLT_TEST_HOOKS=1 just package?)"
sleep 3
shot 1-pill
cat /tmp/fake.log

step "the pill, then Install and restart"
# The pill, near the status bar'"'"'s right end (GITVOLT_PILL_AT="x y", in the window, overrides).
read -r px py <<<"${PILL_AT:-$((ww - 260)) $((wh - 12))}"
DISPLAY=:77 xdotool mousemove $((wx + px)) $((wy + py)) click 1 || true
sleep 2
shot 2-dialog
# Install and restart: the right button of the centred dialog, 166 px right of and 84 px below the centre of the window at this size
# (GITVOLT_INSTALL_AT="x y", in the window, overrides).
read -r ix iy <<<"${INSTALL_AT:-$((ww / 2 + 166)) $((wh / 2 + 84))}"
DISPLAY=:77 xdotool mousemove $((wx + ix)) $((wy + iy)) click 1

step "download, check, install, restart"
for _ in $(seq 1 120); do
  [ "$(dpkg-query -W -f "\${Version}" gitvolt)" = 9.9.9 ] && ! kill -0 "$first" 2>/dev/null && break
  sleep 1
done
shot 3-after
[ "$(dpkg-query -W -f "\${Version}" gitvolt)" = 9.9.9 ] || fail "gitvolt is $(dpkg-query -W -f "\${Version}" gitvolt), not 9.9.9"
! kill -0 "$first" 2>/dev/null || fail "the first GitVolt is still running"
grep -h "installing the update" /root/.cache/gitvolt/logs/* | tail -1 | grep -q "pkexec apt install -y /root/.cache/gitvolt/updates/GitVolt_9.9.9_amd64.deb" ||
  fail "the log has no apt install of the verified download: $(grep -h "update" /root/.cache/gitvolt/logs/* | tail -5)"
again=
for _ in $(seq 1 60); do
  again=$(pgrep -x gitvolt | grep -vx "$first" | head -1 || true)
  [ -n "$again" ] && xwininfo -display :77 -root -tree | grep -qF "(\"gitvolt\" \"gitvolt\")" && break
  sleep 0.5
done
[ -n "$again" ] || fail "GitVolt didn'"'"'t start again"
sleep 5
shot 4-restarted
echo "restarted: pid $again (was $first)"
grep -h "update" /root/.cache/gitvolt/logs/* | tail -6
echo; echo "test-update: OK (9.9.9 installed by apt, GitVolt restarted)"
'
