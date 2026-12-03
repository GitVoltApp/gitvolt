#!/usr/bin/env bash
# Usage: scripts/check-arch-pkg.sh <GitVolt-*.pkg.tar.zst>
#
# Installs the Arch package in a throwaway archlinux:latest container (Docker and the network
# needed, so it's not part of `just package`) and checks that:
#   - pacman accepts it and every dependency resolves from Arch's repos;
#   - `pacman -Qkk gitvolt` finds the .MTREE and no altered files;
#   - nothing of 1.x's Chromium (chrome-sandbox, libcef, .pak files) is installed;
#   - the license notices are in /usr/share/licenses/gitvolt/ and not empty;
#   - the AppStream metainfo validates and names the gitvolt package, the desktop entry validates,
#     and the app-id icons are there;
#   - ldd finds every library of the binary;
#   - the app starts headless (as a normal user) and opens its window without a missing library.
# The launch is scripts/launch-check.sh: the window opens on Xvfb (Mesa's software Vulkan) with WM_CLASS gitvolt, in
# GitVolt's own folders.
# The container is removed afterwards (--rm, and on interrupt); no other image or container is touched.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
pkg=$(realpath "${1:?usage: check-arch-pkg.sh <GitVolt-*.pkg.tar.zst>}")
[ -f "$pkg" ] || { echo "check-arch-pkg: no such file: $pkg" >&2; exit 1; }
name="gitvolt-arch-check-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT INT TERM
docker run --rm --name "$name" -v "$pkg:/pkg/$(basename "$pkg"):ro" -e PKG="/pkg/$(basename "$pkg")" \
  -v "$here/launch-check.sh:/check/launch-check.sh:ro" \
  archlinux:latest bash -c '
set -euo pipefail
fail() { echo "check-arch-pkg: FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
step "pacman -Syu (refresh, and no partial upgrade against the image)"
pacman -Syu --noconfirm --noprogressbar >/tmp/syu.log 2>&1 || { cat /tmp/syu.log; fail "pacman -Syu"; }
# The image keeps itself small with NoExtract rules (usr/share/doc, man pages, locales) that a
# stock Arch install does not have: they would skip the license notices in /usr/share/doc/gitvolt
# and make pacman -Qkk report them missing. Install the way a real system does.
sed -i "/^NoExtract/d" /etc/pacman.conf
# A Vulkan driver and a font first, so the package'"'"'s vulkan-driver is Mesa'"'"'s software one (lavapipe), which Xvfb can
# use, and its ttf-font is one the app falls back to.
step "pacman -S vulkan-swrast ttf-dejavu"
pacman -S --noconfirm --noprogressbar --needed vulkan-swrast ttf-dejavu >/dev/null 2>&1 || fail "installing vulkan-swrast"
step "pacman -U $PKG"
pacman -U --noconfirm --noprogressbar "$PKG" 2>&1 | tee /tmp/u.log
grep -Ei "^(warning|error):|missing|corrupt|invalid" /tmp/u.log && fail "pacman -U warned"
step "pacman -Qi gitvolt"
pacman -Qi gitvolt | grep -E "^(Name|Version|Description|Architecture|URL|Licenses|Depends On|Installed Size|Packager|Build Date) "
step "pacman -Qkk gitvolt"
pacman -Qkk gitvolt 2>&1 | tee /tmp/qkk.log || fail "pacman -Qkk reported problems"
grep -qE "^gitvolt: [0-9]+ total files, 0 altered files$" /tmp/qkk.log || fail "pacman -Qkk found altered files"
grep -Ei "^(warning|error):|mtree" /tmp/qkk.log && fail "pacman -Qkk warned"
step "nothing of 1.x'"'"'s Chromium"
ls /usr/share/GitVolt
[ -z "$(find /usr/share/GitVolt -name chrome-sandbox -o -name "libcef*" -o -name "*.pak")" ] || fail "Chromium files in /usr/share/GitVolt"
step "license notices in /usr/share/licenses/gitvolt"
notices="LICENSE THIRD-PARTY-NOTICES-rust.txt THIRD-PARTY-NOTICES-assets.txt DICTIONARY-en-US-LICENSE.txt"
for f in $notices; do
  [ -s "/usr/share/licenses/gitvolt/$f" ] || fail "no /usr/share/licenses/gitvolt/$f (or it is empty)"
done
ls -lL /usr/share/licenses/gitvolt/
[ "$(cat /usr/share/GitVolt/install-kind)" = arch ] || fail "install-kind is not arch"
step "AppStream metainfo, desktop entry and icons"
pacman -S --noconfirm --noprogressbar --needed appstream desktop-file-utils >/dev/null 2>&1 || fail "installing appstream"
m=/usr/share/metainfo/com.gitvolt.desktop.metainfo.xml
appstreamcli validate --pedantic --no-net "$m" || fail "appstreamcli rejects $m"
grep -qx "  <pkgname>gitvolt</pkgname>" "$m" || fail "$m does not name the gitvolt package"
desktop-file-validate /usr/share/applications/GitVolt.desktop || fail "desktop-file-validate rejects GitVolt.desktop"
for s in 32x32 64x64 128x128 256x256 512x512; do
  [ -s "/usr/share/icons/hicolor/$s/apps/com.gitvolt.desktop.png" ] || fail "no $s icon"
done
[ -s /usr/share/icons/hicolor/scalable/apps/com.gitvolt.desktop.svg ] || fail "no scalable icon"
appstreamcli get com.gitvolt.desktop --details 2>&1 | grep -E "^(Identifier|Name|Summary|Package|License|Icon|Homepage)" || true
step "ldd"
missing=0
for f in /usr/share/GitVolt/gitvolt; do
  out=$(ldd "$f"); n=$(grep -c "not found" <<<"$out" || true)
  echo "$f: $(grep -c "=>" <<<"$out") libraries, $n not found"
  [ "$n" = 0 ] || { grep "not found" <<<"$out"; missing=1; }
done
[ "$missing" = 0 ] || fail "ldd: missing libraries"
step "headless launch (Xvfb, as a normal user: scripts/launch-check.sh)"
pacman -S --noconfirm --noprogressbar --needed xorg-server-xvfb xorg-xwininfo xorg-xprop xorg-xwd >/dev/null 2>&1 || fail "installing xvfb"
bash /check/launch-check.sh tester
echo; echo "check-arch-pkg: OK"
'
