#!/usr/bin/env bash
# Usage: scripts/package-gpui-deb.sh <binary> <version> [out-dir]   (`just package-gpui`)
#
# The GPUI build's .deb, GitVolt_<version>_amd64.deb (out-dir defaults to target/release/bundle-gpui/deb), from
# target/release/gitvolt-gpui built with GITVOLT_PACKAGED=1 (GitVolt itself: its folders, keyring service, window class
# and releases) and GITVOLT_BUILD_VERSION=<version>. It is the package `gitvolt`, laid out as the CEF app's 1.x .deb
# (crates/gitvolt-app/tauri.conf.json), so installing it upgrades that one in place and dpkg removes what CEF brought:
#   /usr/share/GitVolt/gitvolt            the binary, stripped, with `install-kind` (deb) beside it for the updater
#   /usr/bin/gitvolt                      -> ../share/GitVolt/gitvolt
#   /usr/share/applications/GitVolt.desktop, the AppStream metainfo and the hicolor icons, named as before
#   /usr/share/doc/gitvolt/               copyright (DEP-5), LICENSE and the GPUI build's notices (scripts/licenses-gpui.sh,
#                                         target/licenses-gpui), which About › Open source licenses reads
#   /usr/share/GitVolt/dictionaries/      a spell-check dictionary, if crates/gitvolt-gpui/dictionaries has one (none yet)
# Depends: what dpkg-shlibdeps finds for the binary, plus what it loads at run time: Vulkan (the loader and a driver,
# Mesa's or any other), Wayland's client library, a font GPUI falls back to (with none it can't start), and git. Recommends: EGL (GPUI's fallback renderer) and libmpv (films
# in the diff; without it they open in the system's player). Compression as scripts/package-compression.sh says.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
fail() { echo "package-gpui-deb: $*" >&2; exit 1; }
bin=${1:?usage: package-gpui-deb.sh <binary> <version> [out-dir]}
version=${2:?usage: package-gpui-deb.sh <binary> <version> [out-dir]}
out=${3:-$root/target/release/bundle-gpui/deb}
[ -x "$bin" ] || fail "no binary at $bin"
notices=$root/target/licenses-gpui
for n in THIRD-PARTY-NOTICES-rust.txt THIRD-PARTY-NOTICES-assets.txt; do
  [ -s "$notices/$n" ] || fail "no $notices/$n: run scripts/licenses-gpui.sh (just licenses-gpui)"
done
conf=$root/crates/gitvolt-app/tauri.conf.json
linux=$root/crates/gitvolt-app/linux
icons=$root/crates/gitvolt-app/icons
debver=$(python3 "$here/version.py" deb "$version")
comp=$("$here/package-compression.sh" deb)

stage=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-gpui-deb.XXXXXX")
trap 'rm -rf "$stage"' EXIT
pkg=$stage/gitvolt
app=$pkg/usr/share/GitVolt
doc=$pkg/usr/share/doc/gitvolt
mkdir -p "$pkg/DEBIAN" "$app" "$pkg/usr/bin" "$pkg/usr/share/applications" "$pkg/usr/share/metainfo" "$doc"
install -m 0755 "$bin" "$app/gitvolt"
strip --strip-unneeded "$app/gitvolt"
printf 'deb\n' > "$app/install-kind"
ln -s ../share/GitVolt/gitvolt "$pkg/usr/bin/gitvolt"

# The spell-check dictionary's hook: none yet in this build. When one lands, it ships beside the binary, as the CEF
# app's did, with its license among the notices (check-deb.sh --gpui and the Arch and RPM scripts take it as it comes).
dicts=$root/crates/gitvolt-gpui/dictionaries
if [ -d "$dicts" ]; then
  mkdir -p "$app/dictionaries"
  find "$dicts" -maxdepth 1 -type f ! -name '*LICENSE*' -exec install -m 0644 {} "$app/dictionaries/" \;
  for l in "$dicts"/*LICENSE*; do
    [ -e "$l" ] && install -m 0644 "$l" "$doc/DICTIONARY-$(basename "$l")"
  done
fi

# The desktop entry and the icons as the CEF .deb names them: the entry's Icon is the app id's, and `gitvolt` (the
# window class) has the same pictures.
sed -e 's/{{name}}/GitVolt/' -e "s/{{comment}}/$(jq -er .bundle.shortDescription "$conf")/" -e 's/{{exec}}/gitvolt/g' \
  "$linux/GitVolt.desktop.hbs" > "$pkg/usr/share/applications/GitVolt.desktop"
grep -q '{{' "$pkg/usr/share/applications/GitVolt.desktop" && fail "the desktop entry template has a field this script doesn't fill"
for s in 32x32:32x32.png 64x64:64x64.png 128x128:128x128.png 256x256:128x128@2x.png 512x512:icon.png; do
  dir=$pkg/usr/share/icons/hicolor/${s%%:*}/apps
  mkdir -p "$dir"
  install -m 0644 "$icons/${s#*:}" "$dir/com.gitvolt.desktop.png"
  install -m 0644 "$icons/${s#*:}" "$dir/gitvolt.png"
done
mkdir -p "$pkg/usr/share/icons/hicolor/scalable/apps"
install -m 0644 "$icons/source.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/com.gitvolt.desktop.svg"
install -m 0644 "$icons/source.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/gitvolt.svg"
python3 "$here/package-meta.py" metainfo "$linux/com.gitvolt.desktop.metainfo.xml.in" "$root/CHANGELOG.md" \
  "$pkg/usr/share/metainfo/com.gitvolt.desktop.metainfo.xml"
python3 "$here/package-meta.py" copyright-gpui "$root/LICENSE" "$doc/copyright"
install -m 0644 "$root/LICENSE" "$doc/LICENSE"
install -m 0644 "$notices/THIRD-PARTY-NOTICES-rust.txt" "$notices/THIRD-PARTY-NOTICES-assets.txt" "$doc/"

# What the binary links (dpkg-shlibdeps, against this machine's packages: the release builds on Ubuntu 24.04).
mkdir -p "$stage/debian"
printf 'Source: gitvolt\n\nPackage: gitvolt\nArchitecture: any\n' > "$stage/debian/control"
shlibs=$(cd "$stage" && dpkg-shlibdeps -O "-l$app" "-e$app/gitvolt" 2>"$stage/shlibdeps.log" | sed -n 's/^shlibs:Depends=//p') ||
  { cat "$stage/shlibdeps.log" >&2; fail "dpkg-shlibdeps failed"; }
rm -rf "$stage/debian" "$stage/shlibdeps.log"
[ -n "$shlibs" ] || fail "dpkg-shlibdeps found no dependencies"
# Loaded at run time (dlopen), so dpkg-shlibdeps can't see them: Vulkan, Wayland; git is run as a program. And a font from
# GPUI's fallbacks for the UI font (DejaVu Sans, Noto Sans, Ubuntu, Cantarell): on a system with none it can't start.
depends="$shlibs, libvulkan1, mesa-vulkan-drivers | vulkan-icd, libwayland-client0, fonts-dejavu-core | fonts-noto-core | fonts-ubuntu | fonts-cantarell, git (>= 1:2.40)"
recommends="libegl1, libwayland-egl1, libmpv2"

# The description as the CEF .deb has it: the short one, then the long one with blank lines as " .".
desc=$(jq -er .bundle.shortDescription "$conf")
long=$(jq -er .bundle.longDescription "$conf" | sed 's/^$/./; s/^/ /')
find "$pkg" -type d -exec chmod 0755 {} +
find "$pkg/usr/share" -type f ! -path "$app/gitvolt" -exec chmod 0644 {} +
size=$(du -sk --apparent-size "$pkg" | cut -f1)
cat > "$pkg/DEBIAN/control" <<EOF
Package: gitvolt
Version: $debver
Architecture: amd64
Installed-Size: $size
Maintainer: gitvolt
Section: vcs
Priority: optional
Homepage: https://github.com/GitVoltApp/gitvolt
License: MIT
Depends: $depends
Recommends: $recommends
Description: $desc
$long
EOF
(cd "$pkg" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' | LC_ALL=C sort -z | xargs -0 md5sum) > "$pkg/DEBIAN/md5sums"
chmod 0644 "$pkg/DEBIAN/control" "$pkg/DEBIAN/md5sums"

case "$(jq -r .type <<<"$comp")" in
  gzip) z=(-Zgzip "-z$(jq -r .level <<<"$comp")") ;;
  zstd) z=(-Zzstd "-z$(jq -r .level <<<"$comp")") ;;
  *) fail "unknown compression $comp" ;;
esac
mkdir -p "$out"
rm -f "$out"/GitVolt_*_amd64.deb
deb=$out/GitVolt_${version}_amd64.deb
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(python3 "$here/arch-pkg.py" stamp "$debver" 2>/dev/null || date +%s)} \
  dpkg-deb --root-owner-group "${z[@]}" --build "$pkg" "$deb" >/dev/null
echo "package-gpui-deb: $deb ($(du -h "$deb" | cut -f1)); Version: $debver; Depends: $depends; Recommends: $recommends"
