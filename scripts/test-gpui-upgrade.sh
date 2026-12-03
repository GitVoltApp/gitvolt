#!/usr/bin/env bash
# Usage: scripts/test-gpui-upgrade.sh [--from <dir>] [--out <dir>] [deb|rpm|arch]...   (`just test-gpui-upgrade`)
#
# GitVolt 2.0 (the GPUI build's packages, target/release/bundle-gpui from `just package-gpui`) installed over the CEF app's
# 1.8.1 release, the way a user's package manager does it, each in a throwaway container (Docker and the network):
#   deb   ubuntu:26.04 (GITVOLT_UPGRADE_DEB_IMAGE), apt;  rpm  fedora:latest, dnf;  arch  archlinux:latest, pacman.
# In each: 1.8.1 installed, a user's 1.8.1 settings and profile written (a light theme, the update check off, a fictional
# repository among the recent ones), then the GPUI package installed over it. Checked: the package manager upgrades
# `gitvolt` in place; every file 1.8.1 installed that 2.0 doesn't is gone (Chromium, CEF, the sandbox: nothing of CEF is
# left); the settings and profile are untouched; and the new app starts on Xvfb (scripts/gpui-launch-check.sh: its
# window, WM_CLASS gitvolt, GitVolt's own folders), with a screenshot in the out dir (default target/gpui-upgrade/out),
# where the light theme and the recent repository show it read them.
# --from: the 1.8.1 packages (default target/gpui-upgrade/v1.8.1, downloaded from the GitHub release on first use and
# checked against its SHA256SUMS). A locally built 2.0 links this machine's glibc: the default images are new enough for
# Ubuntu 26.04's; a release build (Ubuntu 24.04's) installs on older ones too.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
fail() { echo "test-gpui-upgrade: FAIL: $*" >&2; exit 1; }
from=$root/target/gpui-upgrade/v1.8.1
out=$root/target/gpui-upgrade/out
kinds=()
while [ $# -gt 0 ]; do
  case $1 in
    --from) from=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    deb | rpm | arch) kinds+=("$1"); shift ;;
    *) fail "usage: test-gpui-upgrade.sh [--from <dir>] [--out <dir>] [deb|rpm|arch]..." ;;
  esac
done
[ ${#kinds[@]} -gt 0 ] || kinds=(deb rpm arch)
old_assets=(GitVolt_1.8.1_amd64.deb GitVolt-1.8.1-1.x86_64.rpm GitVolt-1.8.1-1-x86_64.pkg.tar.zst)
if [ ! -f "$from/SHA256SUMS" ]; then
  mkdir -p "$from"
  base=https://github.com/GitVoltApp/gitvolt/releases/download/v1.8.1
  for a in SHA256SUMS "${old_assets[@]}"; do
    echo "downloading $a"
    curl -fsSL --retry 3 -o "$from/$a.part" "$base/$a" && mv "$from/$a.part" "$from/$a"
  done
fi
(cd "$from" && sha256sum -c --ignore-missing SHA256SUMS) || fail "the 1.8.1 packages don't match their SHA256SUMS"
bundle=$root/target/release/bundle-gpui
mkdir -p "$out"
out=$(realpath "$out")

status=0
for kind in "${kinds[@]}"; do
  case $kind in
    deb) image=${GITVOLT_UPGRADE_DEB_IMAGE:-ubuntu:26.04} old=$from/GitVolt_1.8.1_amd64.deb new=("$bundle"/deb/GitVolt_*_amd64.deb) ;;
    rpm) image=fedora:latest old=$from/GitVolt-1.8.1-1.x86_64.rpm new=("$bundle"/rpm/GitVolt-*.x86_64.rpm) ;;
    arch) image=archlinux:latest old=$from/GitVolt-1.8.1-1-x86_64.pkg.tar.zst new=("$bundle"/arch/GitVolt-*-x86_64.pkg.tar.zst) ;;
  esac
  [ -f "$old" ] || fail "no $old"
  [ ${#new[@]} = 1 ] && [ -f "${new[0]}" ] || fail "expected one $kind package in $bundle/$kind: just package-gpui"
  echo; echo "=== $kind: $(basename "$old") -> $(basename "${new[0]}") on $image"
  name=gitvolt-upgrade-$kind-$$
  if ! docker run --rm --name "$name" -e KIND="$kind" -e OLD="/pkg/$(basename "$old")" -e NEW="/pkg/new/$(basename "${new[0]}")" \
    -v "$old:/pkg/$(basename "$old"):ro" -v "${new[0]}:/pkg/new/$(basename "${new[0]}"):ro" \
    -v "$here/gpui-launch-check.sh:/check/gpui-launch-check.sh:ro" -v "$out:/out" "$image" bash -c '
set -euo pipefail
fail() { echo "test-gpui-upgrade ($KIND): FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
case $KIND in
  deb)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q >/dev/null
    install_old() { apt-get install -y -q --no-install-recommends "$OLD" >/tmp/old.log 2>&1 || { tail -20 /tmp/old.log; fail "apt install 1.8.1"; }; }
    upgrade() { apt-get install -y -q --no-install-recommends "$NEW" 2>&1 | tail -5; }
    tools() { apt-get install -y -q --no-install-recommends xvfb x11-utils x11-apps netpbm >/dev/null 2>&1; }
    files() { dpkg -L gitvolt; }
    version() { dpkg-query -W -f "\${Version}" gitvolt; } ;;
  rpm)
    install_old() { dnf install -y -q --setopt=install_weak_deps=False "$OLD" >/tmp/old.log 2>&1 || { tail -20 /tmp/old.log; fail "dnf install 1.8.1"; }; }
    upgrade() { dnf install -y -q --setopt=install_weak_deps=False "$NEW" 2>&1 | tail -5; }
    tools() { dnf install -y -q mesa-vulkan-drivers dejavu-sans-fonts /usr/bin/Xvfb /usr/bin/xwininfo /usr/bin/xprop /usr/bin/xwd netpbm-progs >/dev/null 2>&1; }
    files() { rpm -ql gitvolt; }
    version() { rpm -q --qf "%{VERSION}-%{RELEASE}" gitvolt; } ;;
  arch)
    pacman -Syu --noconfirm --noprogressbar >/tmp/syu.log 2>&1 || { tail /tmp/syu.log; fail "pacman -Syu"; }
    sed -i "/^NoExtract/d" /etc/pacman.conf
    install_old() { pacman -U --noconfirm --noprogressbar "$OLD" >/tmp/old.log 2>&1 || { tail -20 /tmp/old.log; fail "pacman -U 1.8.1"; }; }
    # Mesa'"'"'s software Vulkan and DejaVu first, so the new vulkan-driver and ttf-font dependencies are ones Xvfb and GPUI
    # can use.
    upgrade() { pacman -S --noconfirm --noprogressbar --needed vulkan-swrast ttf-dejavu >/dev/null 2>&1; pacman -U --noconfirm --noprogressbar "$NEW" 2>&1 | tail -5; }
    tools() { pacman -S --noconfirm --noprogressbar --needed xorg-server-xvfb xorg-xwininfo xorg-xprop xorg-xwd netpbm >/dev/null 2>&1; }
    files() { pacman -Qlq gitvolt; }
    version() { pacman -Q gitvolt | cut -d" " -f2; } ;;
esac

step "1.8.1 (CEF) installed"
install_old
echo "gitvolt $(version)"
[ -e /usr/share/GitVolt/libcef.so ] || fail "1.8.1 has no libcef.so: not the CEF package"
files | sort -u > /tmp/old-files

step "a user'"'"'s 1.8.1 settings and profile"
useradd -m tester
cfg=/home/tester/.config/gitvolt
mkdir -p "$cfg/profiles/default" /home/tester/repos/fictional-orbit
git -C /home/tester/repos/fictional-orbit init -q
printf "%s\n" "{\"version\":2,\"activeProfile\":\"default\",\"theme\":\"light\",\"updateCheck\":false,\"gravatar\":false,\"fetchIntervalSecs\":0}" > "$cfg/settings.json"
printf "%s\n" "{\"version\":1,\"id\":\"default\",\"name\":\"Default\",\"recent\":[{\"path\":\"/home/tester/repos/fictional-orbit\",\"name\":\"fictional-orbit\",\"pinned\":true,\"openedAt\":1764000000}]}" > "$cfg/profiles/default/profile.json"
chown -R tester:tester /home/tester
sha256sum "$cfg/settings.json" "$cfg/profiles/default/profile.json" > /tmp/config.sums

step "2.0 (GPUI) installed over it"
upgrade
v=$(version); echo "gitvolt $v"
grep -qx "/usr/share/GitVolt/libcef.so" <(files) && fail "the upgraded package still lists libcef.so"
files | sort -u > /tmp/new-files

step "nothing of 1.8.1 left that 2.0 does not install"
left=0
while read -r f; do
  [ -d "$f" ] && [ ! -L "$f" ] && continue  # directories may be shared (hicolor, doc); their files are what count
  if [ -e "$f" ] || [ -L "$f" ]; then echo "left: $f"; left=$((left + 1)); fi
done < <(comm -23 /tmp/old-files /tmp/new-files)
echo "$(comm -23 /tmp/old-files /tmp/new-files | wc -l) paths of 1.8.1 not in 2.0; $left left behind"
[ "$left" = 0 ] || fail "1.8.1 files left behind"
ls -la /usr/share/GitVolt
[ ! -e /usr/share/GitVolt/chrome-sandbox ] && [ ! -e /usr/share/GitVolt/locales ] || fail "CEF files in /usr/share/GitVolt"
[ "$(readlink -f /usr/bin/gitvolt)" = /usr/share/GitVolt/gitvolt ] || fail "/usr/bin/gitvolt is $(readlink -f /usr/bin/gitvolt)"
want=$KIND
[ "$(cat /usr/share/GitVolt/install-kind)" = "$want" ] || fail "install-kind is $(cat /usr/share/GitVolt/install-kind), not $want"

step "the settings and profile kept"
sha256sum -c /tmp/config.sums

step "2.0 starts, in GitVolt'"'"'s folders"
tools || fail "installing Xvfb and its tools"
bash /check/gpui-launch-check.sh tester "/out/$KIND.png"
grep -q "\"theme\": *\"light\"" "$cfg/settings.json" || fail "the settings lost their theme: $(cat "$cfg/settings.json")"
ls /home/tester/.config /home/tester/.cache
echo; echo "test-gpui-upgrade ($KIND): OK ($v over 1.8.1)"
'; then
    status=1
    echo "=== $kind: FAILED"
  fi
done
[ "$status" = 0 ] && echo "test-gpui-upgrade: OK (${kinds[*]}); screenshots in $out"
exit "$status"
