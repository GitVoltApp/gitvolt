#!/usr/bin/env bash
# Usage: scripts/check-rpm-pkg.sh <GitVolt-*.x86_64.rpm>
#
# Installs the RPM in a throwaway fedora:latest container (Docker and the network needed, so it's
# not part of `just package`) and checks that:
#   - rpm accepts its digests (rpm -K) and dnf installs it with every dependency resolved from
#     Fedora's repositories;
#   - `rpm -V gitvolt` finds no altered or missing file;
#   - nothing of 1.x's Chromium (chrome-sandbox, libcef, .pak files) is installed;
#   - the license notices are installed although the image's dnf skips docs (tsflags=nodocs:
#     they're %license files), in /usr/share/doc/gitvolt and through /usr/share/licenses/gitvolt;
#   - install-kind says rpm;
#   - the AppStream metainfo validates and names the gitvolt package, the desktop entry validates,
#     and the app-id icons are there;
#   - ldd finds every library of the binary;
#   - the app starts headless (as a normal user) and opens its window without a missing library;
#   - dnf removes it cleanly, leaving none of its files.
# The launch is scripts/launch-check.sh: the window opens on Xvfb (Mesa's software Vulkan) with WM_CLASS gitvolt, in
# GitVolt's own folders.
# The container is removed afterwards (--rm, and on interrupt); no other image or container is touched.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
pkg=$(realpath "${1:?usage: check-rpm-pkg.sh <GitVolt-*.x86_64.rpm>}")
[ -f "$pkg" ] || { echo "check-rpm-pkg: no such file: $pkg" >&2; exit 1; }
name="gitvolt-rpm-check-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT INT TERM
docker run --rm --name "$name" -v "$pkg:/pkg/$(basename "$pkg"):ro" -e PKG="/pkg/$(basename "$pkg")" \
  -v "$here/launch-check.sh:/check/launch-check.sh:ro" \
  fedora:latest bash -c '
set -euo pipefail
fail() { echo "check-rpm-pkg: FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
step "rpm -K"
# rpm 6 (fedora:latest) exits non-zero when a package has no OpenPGP signature, and no release is
# signed: the digests below are what this checks.
rpm -Kv "$PKG" > /tmp/k.log 2>&1 || true
cat /tmp/k.log
grep -q "Header SHA256 digest: OK" /tmp/k.log && grep -q "Payload SHA256 digest: OK" /tmp/k.log || fail "rpm -K"
grep -Eqi "BAD|NOT OK" /tmp/k.log && fail "rpm -K found a bad digest"
step "rpm -qpR (Requires)"
rpm -qpR "$PKG"
step "dnf install $PKG"
# Without weak dependencies: only what the Requires pull in (and quicker).
dnf install -y -q --setopt=install_weak_deps=False "$PKG" 2>&1 | tee /tmp/install.log
# The package is not signed (no release package is), so dnf says it skipped the OpenPGP check of
# the local file; any other warning fails.
grep -Ei "^(warning|error)|scriptlet failed|conflict" /tmp/install.log |
  grep -vxF "Warning: skipped OpenPGP checks for 1 package from repository: @commandline" && fail "dnf install warned"
rpm -q gitvolt >/dev/null || fail "dnf did not install gitvolt"
step "rpm -qi gitvolt"
rpm -qi gitvolt
step "rpm -V gitvolt"
rpm -V gitvolt || fail "rpm -V reported problems"
step "nothing of 1.x'"'"'s Chromium"
ls /usr/share/GitVolt
[ -z "$(find /usr/share/GitVolt -name chrome-sandbox -o -name "libcef*" -o -name "*.pak")" ] || fail "Chromium files in /usr/share/GitVolt"
step "license notices (installed despite tsflags=nodocs)"
grep -q "^tsflags=nodocs" /etc/dnf/dnf.conf || echo "(this image no longer sets tsflags=nodocs)"
notices="LICENSE copyright THIRD-PARTY-NOTICES-rust.txt THIRD-PARTY-NOTICES-assets.txt DICTIONARY-en-US-LICENSE.txt"
for f in $notices; do
  [ -s "/usr/share/licenses/gitvolt/$f" ] || fail "no /usr/share/licenses/gitvolt/$f (or it is empty)"
done
rpm -qL gitvolt
ls -lL /usr/share/licenses/gitvolt/
step "install kind"
[ "$(cat /usr/share/GitVolt/install-kind)" = rpm ] || fail "install-kind is not rpm"
step "AppStream metainfo, desktop entry and icons"
dnf install -y -q appstream desktop-file-utils >/dev/null 2>&1 || fail "installing appstream"
m=/usr/share/metainfo/com.gitvolt.desktop.metainfo.xml
appstreamcli validate --pedantic --no-net "$m" || fail "appstreamcli rejects $m"
grep -qx "  <pkgname>gitvolt</pkgname>" "$m" || fail "$m does not name the gitvolt package"
desktop-file-validate /usr/share/applications/GitVolt.desktop || fail "desktop-file-validate rejects GitVolt.desktop"
for s in 32x32 64x64 128x128 256x256 512x512; do
  [ -s "/usr/share/icons/hicolor/$s/apps/com.gitvolt.desktop.png" ] || fail "no $s icon"
done
[ -s /usr/share/icons/hicolor/scalable/apps/com.gitvolt.desktop.svg ] || fail "no scalable icon"
step "ldd"
missing=0
for f in /usr/share/GitVolt/gitvolt; do
  out=$(ldd "$f"); n=$(grep -c "not found" <<<"$out" || true)
  echo "$f: $(grep -c "=>" <<<"$out") libraries, $n not found"
  [ "$n" = 0 ] || { grep "not found" <<<"$out"; missing=1; }
done
[ "$missing" = 0 ] || fail "ldd: missing libraries"
step "headless launch (Xvfb, as a normal user: scripts/launch-check.sh)"
# The package recommends Mesa'"'"'s Vulkan drivers and a font (skipped above with the other weak dependencies): a desktop
# has them.
dnf install -y -q mesa-vulkan-drivers dejavu-sans-fonts /usr/bin/Xvfb /usr/bin/xwininfo /usr/bin/xprop /usr/bin/xwd >/dev/null 2>&1 || fail "installing xvfb"
bash /check/launch-check.sh tester
step "dnf remove gitvolt"
dnf remove -y -q gitvolt 2>&1 | tee /tmp/remove.log
grep -Ei "^(warning|error)" /tmp/remove.log && fail "dnf remove warned"
for p in /usr/share/GitVolt /usr/share/doc/gitvolt /usr/share/licenses/gitvolt /usr/bin/gitvolt /usr/share/applications/GitVolt.desktop; do
  [ -e "$p" ] || [ -L "$p" ] && fail "$p is left after dnf remove"
done
echo; echo "check-rpm-pkg: OK"
'
