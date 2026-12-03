#!/usr/bin/env bash
# Usage: scripts/package-macos-gpui.sh   (`just package-gpui-macos`, on a Mac)
#
# The GPUI build's macOS package: target/release/bundle-gpui/dmg/GitVolt_<version>_<arch>.dmg (arch: aarch64 on Apple
# Silicon, x64 on Intel), holding GitVolt.app and a link to /Applications. Same name, bundle identifier and signature as
# the CEF app's (scripts/package-macos.sh), so the updater and the 1.x install take it as the next GitVolt.
#
# 1. The license notices (scripts/licenses-gpui.sh: this Mac's crates and the embedded assets' packages), failing on a
#    license outside about.toml's allow-list.
# 2. `cargo build --release -p gitvolt-gpui` with GITVOLT_PACKAGED (GitVolt's own folders, keyring service and releases)
#    and GITVOLT_BUILD_VERSION.
# 3. GitVolt.app by hand, no bundler: the binary as Contents/MacOS/GitVolt, Info.plist from
#    packaging/macos-gpui/Info.plist.in, the icon, and in Contents/Resources the `install-kind` marker (`dmg`, for the
#    updater) and the notices in `licenses/`. Signed with the hardened runtime and packaging/macos-gpui's entitlements,
#    then the .dmg (`hdiutil`).
# 4. Checks: the signature (`codesign --verify --deep --strict`, the hardened runtime, the entitlement, the designated
#    requirement), the marker, the notices, the folder document type, the version and the binary's architecture, then the
#    .dmg mounted read-only: GitVolt.app, signed, and the Applications link.
#
# The signature: with GITVOLT_MACOS_SIGNING_IDENTITY (a code-signing identity in the keychain search list, by SHA-1 or
# name: the release's self-signed certificate, which scripts/macos-keychain.sh imports), that identity; without it,
# ad-hoc. Never notarized. See docs/releasing.md, "macOS signing".
#
# The version follows scripts/package-version.sh: a stamped one for local builds, the plain one with
# GITVOLT_RELEASE_VERSION (the release workflow). CARGO_BUILD_JOBS defaults to 4. Needs Xcode's command line tools, jq,
# cargo-about and ui/node_modules (npm ci in ui/: the assets' notices).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
fail() { echo "package-macos-gpui: $*" >&2; exit 1; }
[ "$(uname -s)" = Darwin ] || fail "builds on macOS only"
case "$(uname -m)" in
  arm64) arch=aarch64 lipo_arch=arm64 ;;
  x86_64) arch=x64 lipo_arch=x86_64 ;;
  *) fail "unknown architecture $(uname -m)" ;;
esac

cd "$root"
scripts/licenses-gpui.sh
conf=crates/gitvolt-app/tauri.conf.json
v=$(scripts/package-version.sh "$conf")
bundle=target/release/bundle-gpui
app=$bundle/macos/GitVolt.app
dmg=$bundle/dmg/GitVolt_${v}_${arch}.dmg
identity=${GITVOLT_MACOS_SIGNING_IDENTITY:--}
bundle_id=$(jq -er .identifier "$conf")
notices=(LICENSE THIRD-PARTY-NOTICES-rust.txt THIRD-PARTY-NOTICES-assets.txt)

env -u CARGO_INCREMENTAL CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" GITVOLT_PACKAGED=1 GITVOLT_BUILD_VERSION="$v" \
  cargo build --release --locked -p gitvolt-gpui

# Old bundles first: the checks below must see only what this build makes.
rm -rf "$bundle/macos" "$bundle/dmg"
res=$app/Contents/Resources
mkdir -p "$app/Contents/MacOS" "$res/licenses" "$bundle/dmg"
cp target/release/gitvolt-gpui "$app/Contents/MacOS/GitVolt"
sed -e "s|@IDENTIFIER@|$bundle_id|g" -e "s|@VERSION@|$v|g" packaging/macos-gpui/Info.plist.in > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist" || fail "Info.plist isn't a valid property list"
cp crates/gitvolt-app/icons/icon.icns "$res/icon.icns"
cp crates/gitvolt-app/packaging/install-kind-dmg "$res/install-kind"
for f in "${notices[@]}"; do cp "target/licenses-gpui/$f" "$res/licenses/$f"; done
# Extended attributes (a quarantine flag, Finder info) would fail the signature: "resource fork, Finder information, or
# similar detritus not allowed".
xattr -cr "$app"
# One Mach-O, no helpers or frameworks: the bundle's signature covers it. With an identity, the designated requirement is
# codesign's default for it (the identifier and the certificate), the one 1.x's tokens in the login keychain are bound to.
codesign --force --options runtime --entitlements packaging/macos-gpui/GitVolt.entitlements --sign "$identity" \
  --timestamp=none "$app"

# `hdiutil create` sometimes fails with "Resource busy" (a scan of the fresh image still holds it; common on CI runners):
# tried three times.
stage=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-dmg-stage.XXXXXX")
mnt=$(mktemp -d "${TMPDIR:-/tmp}/gitvolt-dmg.XXXXXX")
trap 'rm -rf "$stage"; hdiutil detach -quiet "$mnt" 2>/dev/null || hdiutil detach -quiet -force "$mnt" 2>/dev/null || true; rmdir "$mnt" 2>/dev/null || true' EXIT
ditto "$app" "$stage/GitVolt.app"
ln -s /Applications "$stage/Applications"
for try in 1 2 3; do
  if hdiutil create -volname GitVolt -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg"; then break; fi
  [ "$try" != 3 ] || fail "the .dmg failed three times"
  echo "package-macos-gpui: the .dmg failed; trying again ($((try + 1)) of 3)" >&2
  sleep 15
done
[ -f "$dmg" ] || fail "no $dmg"
[ "$identity" = - ] || codesign --force --sign "$identity" --timestamp=none "$dmg"

designated() { codesign -d -r- "$1" 2>/dev/null | sed -n 's/^designated => //p'; }
# codesign's default for a certificate outside Apple's: the identifier and the hash of the chain's root, which for a
# self-signed one is the certificate itself.
names_cert() {
  local req
  req=$(designated "$1")
  [ "$req" = "identifier \"$2\" and certificate root = H\"$3\"" ] || [ "$req" = "identifier \"$2\" and certificate leaf = H\"$3\"" ] ||
    fail "$1: the designated requirement is '$req', not its identifier and the certificate's hash"
}
leaf_sha1() {
  local d
  d=$(mktemp -d)
  codesign -d --extract-certificates="$d/cert" "$1" 2>/dev/null && shasum -a 1 "$d/cert0" | cut -c1-40
  rm -rf "$d"
}

# The signature, valid as `--strict` sees it, with the hardened runtime and the entitlement. With an identity, the
# designated requirement, which Keychain and Privacy & Security remember the app by, must be the identifier and the
# certificate's hash: the same in every release, and the same as the CEF app's. Ad-hoc, it's the cdhash, new with each
# build.
check_signature() {
  local app=$1 info ents id leaf
  codesign --verify --deep --strict "$app" || fail "$app: the signature doesn't verify"
  info=$(codesign -dvv "$app" 2>&1)
  grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$info" || fail "$app: no hardened runtime"
  # codesign's output is captured, not piped to `grep -q`: that stops reading at the match, and codesign's next write
  # then fails the pipeline (pipefail).
  ents=$(codesign -d --entitlements - --xml "$app" 2>/dev/null)
  [[ $ents == *'<key>com.apple.security.cs.disable-library-validation</key>'* ]] ||
    fail "$app: no disable-library-validation entitlement"
  id=$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")
  [ "$id" = "$bundle_id" ] || fail "$app: CFBundleIdentifier $id, not $bundle_id"
  [ "$(sed -n 's/^Identifier=//p' <<<"$info")" = "$id" ] || fail "$app: not signed as $id"
  if [ "$identity" = - ]; then
    grep -qx 'Signature=adhoc' <<<"$info" || fail "$app: not ad-hoc signed"
  else
    leaf=$(leaf_sha1 "$app")
    [ -n "$leaf" ] || fail "$app: no certificate in its signature"
    if [[ $identity =~ ^[0-9A-Fa-f]{40}$ ]] && [ "$(tr '[:upper:]' '[:lower:]' <<<"$identity")" != "$leaf" ]; then
      fail "$app: signed with the certificate $leaf, not $identity"
    fi
    names_cert "$app" "$id" "$leaf"
  fi
}

check_app() {
  local app=$1 res=$1/Contents/Resources plist=$1/Contents/Info.plist exe f
  check_signature "$app"
  [ "$(cat "$res/install-kind")" = dmg ] || fail "$app: no install-kind 'dmg' in Contents/Resources"
  for f in "${notices[@]}"; do
    [ -s "$res/licenses/$f" ] || fail "$app: licenses/$f is missing or empty"
  done
  [ -s "$res/icon.icns" ] || fail "$app: no icon.icns"
  plutil -extract CFBundleDocumentTypes.0.LSItemContentTypes.0 raw "$plist" | grep -qx public.folder ||
    fail "$app: Info.plist doesn't declare the folder document type"
  [ "$(plutil -extract CFBundleShortVersionString raw "$plist")" = "$v" ] || fail "$app: not version $v"
  exe=$app/Contents/MacOS/$(plutil -extract CFBundleExecutable raw "$plist")
  [ -f "$exe" ] && [ -x "$exe" ] || fail "$app: no executable $exe"
  [ "$(lipo -archs "$exe")" = "$lipo_arch" ] || fail "$exe: built for $(lipo -archs "$exe"), not $lipo_arch"
}
check_app "$app"
codesign -dvv "$app" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier|Signature|CodeDirectory)[= ]'
echo "designated => $(designated "$app")"

hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$mnt" "$dmg" >/dev/null
check_app "$mnt/GitVolt.app"
[ "$(readlink "$mnt/Applications")" = /Applications ] || fail "$dmg: no link to /Applications"
echo "package-macos-gpui: $dmg ($(du -h "$dmg" | cut -f1); GitVolt.app $(du -sh "$app" | cut -f1)), version $v"
