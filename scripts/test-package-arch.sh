#!/usr/bin/env bash
# Self-test for package-arch.sh: the pure parts of scripts/arch-pkg.py (version mapping, the
# dependency table and its unknown-name failure, mtree escaping), then a synthetic .deb through
# the whole script (archive order, .PKGINFO and its licenses, .MTREE, the metainfo's pkgname,
# optdepends from the Recommends, and a chrome-sandbox refused).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
helper="$here/arch-pkg.py"
fail() { echo "test-package-arch: FAIL: $*" >&2; exit 1; }
eq() { [ "$2" = "$3" ] || fail "$1: expected '$3', got '$2'"; }
# The test versions' stamp, 2026-10-05 13:25 UTC, as Unix time: a literal, as BSD date has no -d.
built=1791206700

eq pkgver "$(python3 "$helper" pkgver '0.1.0+202610051325.ab4dbf9e')" '0.1.0.202610051325.ab4dbf9e'
eq pkgver-plain "$(python3 "$helper" pkgver '0.2.0')" '0.2.0'
# A Debian pre-release ('~') sorts before the release under vercmp only when the
# word follows the number directly: 0.1.0.alpha.1 would be newer than 0.1.0 (test-version-order.sh).
eq pkgver-pre "$(python3 "$helper" pkgver '0.1.0~alpha.1')" '0.1.0alpha.1'
eq pkgver-pre-stamp "$(python3 "$helper" pkgver '0.1.0~rc.2+202610051325.ab4dbf9e')" '0.1.0rc.2.202610051325.ab4dbf9e'
python3 "$helper" pkgver '1:0.1.0' 2>/dev/null && fail "an epoch ':' was accepted"
python3 "$helper" pkgver '0.1.0-1' 2>/dev/null && fail "a '-' was accepted"
eq stamp "$(python3 "$helper" stamp '0.1.0+202610051325.ab4dbf9e')" "$built"

deps=$(python3 "$helper" depends 'libasound2t64 (>= 1.0.17), libc6 (>= 2.39), libgcc-s1 (>= 12), libxkbcommon0, libxkbcommon-x11-0, libxcb1, libxcb-xkb1, libfontconfig1, libfreetype6, libvulkan1, libwayland-client0, mesa-vulkan-drivers | vulkan-icd, fonts-dejavu-core | fonts-noto-core | fonts-ubuntu | fonts-cantarell, git (>= 1:2.40)' | tr '\n' ' ')
eq depends "$deps" 'alsa-lib fontconfig freetype2 gcc-libs git glibc libxcb libxkbcommon libxkbcommon-x11 ttf-font vulkan-driver vulkan-icd-loader wayland '
err=$(python3 "$helper" depends 'libc6, libfoo9 (>= 1), git' 2>&1 >/dev/null) && fail "an unknown dependency was accepted"
grep -q 'unknown Debian dependencies.*libfoo9' <<<"$err" || fail "unclear unknown-dependency message: $err"
python3 "$helper" depends 'libgtk-4-1' 2>/dev/null && fail "GTK 4 mapped (only 1.x's Chromium needed it)"
opt=$(python3 "$helper" optdepends 'libegl1, libwayland-egl1, libmpv2' | cut -d: -f1 | tr '\n' ' ')
eq optdepends "$opt" 'libglvnd mpv wayland '

eq escape "$(python3 "$helper" escape 'usr/a b#c=d\e')" 'usr/a\040b\043c\075d\134e'
eq escape-utf8 "$(python3 "$helper" escape 'é')" '\303\251'
eq escape-plain "$(python3 "$helper" escape 'usr/share/GitVolt/libEGL.so')" 'usr/share/GitVolt/libEGL.so'

# The whole script on a synthetic .deb.
command -v dpkg-deb >/dev/null || { echo "test-package-arch: pure parts OK; package test skipped (no dpkg-deb)"; exit 0; }
umask 022
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
pkg="$work/pkg"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/share/GitVolt" "$pkg/usr/bin" "$pkg/usr/share/applications"
cp /usr/bin/true "$pkg/usr/share/GitVolt/gitvolt"
printf '[Desktop Entry]\n' > "$pkg/usr/share/applications/Git Volt.desktop"
ln -s ../share/GitVolt/gitvolt "$pkg/usr/bin/gitvolt"
notices="LICENSE THIRD-PARTY-NOTICES-rust.txt THIRD-PARTY-NOTICES-assets.txt DICTIONARY-en-US-LICENSE.txt"
mkdir -p "$pkg/usr/share/doc/gitvolt"
for f in $notices; do printf 'notice %s\n' "$f" > "$pkg/usr/share/doc/gitvolt/$f"; done
printf 'Rust notices\n\nSummary\n-------\n  MIT          40\n  Apache-2.0    2\n  Unicode-3.0   1\n\n\nMIT\n' \
  > "$pkg/usr/share/doc/gitvolt/THIRD-PARTY-NOTICES-rust.txt"
printf 'Asset notices\n\nSummary\n-------\n  OFL-1.1  2\n  0BSD     1\n\n\nOFL\n' \
  > "$pkg/usr/share/doc/gitvolt/THIRD-PARTY-NOTICES-assets.txt"
mkdir -p "$pkg/usr/share/metainfo"
printf '<component>\n  <id>com.gitvolt.desktop</id>\n  <pkgname>gitvolt</pkgname>\n</component>\n' \
  > "$pkg/usr/share/metainfo/com.gitvolt.desktop.metainfo.xml"
printf 'deb\n' > "$pkg/usr/share/GitVolt/install-kind"
cat > "$pkg/DEBIAN/control" <<'EOT'
Package: gitvolt
Version: 0.1.0+202610051325.ab4dbf9e
Architecture: amd64
Maintainer: package-arch self-test <test@example.invalid>
Depends: libc6 (>= 2.39), libvulkan1, mesa-vulkan-drivers | vulkan-icd, git (>= 1:2.40)
Recommends: libegl1, libwayland-egl1, libmpv2
Description: A fast desktop Git client
 Long description.
EOT
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/t.deb" >/dev/null
SOURCE_DATE_EPOCH= "$here/package-arch.sh" "$work/t.deb" "$work/out" >/dev/null
out="$work/out/GitVolt-0.1.0.202610051325.ab4dbf9e-1-x86_64.pkg.tar.zst"
[ -f "$out" ] || fail "no package: $(ls "$work/out")"
zstd -dcq "$out" > "$work/p.tar"
eq order "$(tar -tf "$work/p.tar" | head -3 | tr '\n' ' ')" '.PKGINFO .MTREE usr/ '
tar -tvf "$work/p.tar" | grep -Eq '^-rwxr-xr-x root/root .* usr/share/GitVolt/gitvolt$' || fail "the binary lost root:root 755"
tar -tvf "$work/p.tar" | grep -Eq '^lrwxrwxrwx root/root .* usr/bin/gitvolt -> \.\./share/GitVolt/gitvolt$' || fail "lost the /usr/bin/gitvolt symlink"
eq install-kind "$(tar -xOf "$work/p.tar" usr/share/GitVolt/install-kind)" arch
info=$(tar -xOf "$work/p.tar" .PKGINFO)
for kv in 'pkgname = gitvolt' 'pkgver = 0.1.0.202610051325.ab4dbf9e-1' 'pkgdesc = A fast desktop Git client' \
          'arch = x86_64' "builddate = $built" \
          'depend = gcc-libs' 'depend = git' 'depend = glibc' 'depend = vulkan-driver' 'depend = vulkan-icd-loader' \
          'optdepend = libglvnd: EGL, GPUI'"'"'s renderer where Vulkan isn'"'"'t there' 'optdepend = mpv: videos in the diff (else they open in the system'"'"'s player)'; do
  grep -qxF "$kv" <<<"$info" || fail ".PKGINFO lacks '$kv': $info"
done
eq licenses "$(sed -n 's/^license = //p' <<<"$info" | tr '\n' ' ')" \
  'MIT 0BSD Apache-2.0 BSD-3-Clause LicenseRef-SCOWL OFL-1.1 Unicode-3.0 '
# The metainfo names this package, not the .deb's.
eq pkgname "$(tar -xOf "$work/p.tar" usr/share/metainfo/com.gitvolt.desktop.metainfo.xml | sed -n 's|.*<pkgname>\(.*\)</pkgname>.*|\1|p')" gitvolt
mtree=$(tar -xOf "$work/p.tar" .MTREE | gzip -dc)
eq mtree-head "$(head -2 <<<"$mtree" | tr '\n' '|')" '#mtree|/set type=file uid=0 gid=0 mode=644|'
grep -Eq '^\./\.PKGINFO time=[0-9]+\.0 size=[0-9]+ md5digest=[0-9a-f]{32} sha256digest=[0-9a-f]{64}$' <<<"$mtree" || fail ".MTREE lacks .PKGINFO: $mtree"
grep -Eq '^\./usr/share/GitVolt/gitvolt time=[0-9]+\.0 mode=755 size=[0-9]+ ' <<<"$mtree" || fail ".MTREE binary line: $mtree"
grep -qxF "./usr/bin/gitvolt time=$built.0 mode=777 type=link link=../share/GitVolt/gitvolt" <<<"$mtree" || fail ".MTREE symlink line: $mtree"
grep -Eq '^\./usr/share/applications/Git\\040Volt\.desktop ' <<<"$mtree" || fail ".MTREE escaping: $mtree"
grep -Eq '^\./usr time=[0-9]+\.0 mode=755 type=dir$' <<<"$mtree" || fail ".MTREE dir line: $mtree"
# The license notices: the .deb's files, and Arch's /usr/share/licenses/gitvolt pointing at them.
# (The listing is read once: `tar | grep -q` under pipefail fails when grep stops reading early.)
listing=$(tar -tvf "$work/p.tar")
for f in $notices; do
  grep -Eq "^-rw-r--r-- root/root +[1-9][0-9]* .* usr/share/doc/gitvolt/$f\$" <<<"$listing" || fail "no usr/share/doc/gitvolt/$f"
done
grep -Eq '^lrwxrwxrwx root/root .* usr/share/licenses/gitvolt -> \.\./doc/gitvolt$' <<<"$listing" || fail "no usr/share/licenses/gitvolt symlink"
grep -Eq '^\./usr/share/licenses/gitvolt time=[0-9]+\.0 mode=777 type=link link=\.\./doc/gitvolt$' <<<"$mtree" || fail ".MTREE licenses symlink: $mtree"
# A .deb without them (or with an empty one) fails.
: > "$pkg/usr/share/doc/gitvolt/THIRD-PARTY-NOTICES-assets.txt"
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/n.deb" >/dev/null
"$here/package-arch.sh" "$work/n.deb" "$work/out3" 2>/dev/null && fail "package-arch accepted an empty THIRD-PARTY-NOTICES-assets.txt"
rm "$pkg/usr/share/doc/gitvolt/THIRD-PARTY-NOTICES-assets.txt"
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/n.deb" >/dev/null
"$here/package-arch.sh" "$work/n.deb" "$work/out3" 2>/dev/null && fail "package-arch accepted a .deb without THIRD-PARTY-NOTICES-assets.txt"
printf 'Asset notices\n\nSummary\n-------\n  OFL-1.1  2\n  0BSD     1\n\n\nOFL\n' > "$pkg/usr/share/doc/gitvolt/THIRD-PARTY-NOTICES-assets.txt"
# Nothing of 1.x's Chromium: a chrome-sandbox fails.
printf '#!/bin/sh\n' > "$pkg/usr/share/GitVolt/chrome-sandbox"
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/n.deb" >/dev/null
"$here/package-arch.sh" "$work/n.deb" "$work/out3" 2>/dev/null && fail "package-arch accepted a chrome-sandbox"
rm "$pkg/usr/share/GitVolt/chrome-sandbox"
# Likewise without the install kind (the update check needs it).
rm "$pkg/usr/share/GitVolt/install-kind"
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/n.deb" >/dev/null
"$here/package-arch.sh" "$work/n.deb" "$work/out3" 2>/dev/null && fail "package-arch accepted a .deb without install-kind"
printf 'deb\n' > "$pkg/usr/share/GitVolt/install-kind"
# An unknown dependency fails the whole build.
sed -i 's/^Depends: .*/Depends: libc6, libfoo9/' "$pkg/DEBIAN/control"
dpkg-deb --root-owner-group -Zgzip -b "$pkg" "$work/u.deb" >/dev/null
"$here/package-arch.sh" "$work/u.deb" "$work/out2" 2>/dev/null && fail "package-arch accepted an unknown dependency"
echo "test-package-arch: OK"
