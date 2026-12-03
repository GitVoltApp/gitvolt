#!/usr/bin/env bash
# Usage: scripts/licenses-gpui.sh [out-dir]   (default: target/licenses-gpui)
#
# The GPUI build's notices (crates/gitvolt-gpui, the preview package), which its About › Open source licenses shows:
#   THIRD-PARTY-NOTICES-rust.txt    every crate gitvolt-gpui links on this platform, by license (cargo-about with about.toml's
#                                   allow-list, then scripts/notices.py gpui-rust), plus the unpublished crates cargo-about
#                                   leaves out (Zed's GPUI and the crates it's split into, Apache-2.0)
#   THIRD-PARTY-NOTICES-assets.txt  the npm packages it embeds data from (grammars, editor themes, icons, the editor font,
#                                   emoji), with their license files (ui/node_modules: an npm install in ui/ first)
#   DICTIONARY-en-US-LICENSE.txt    the spell-check dictionary's source and license (crates/gitvolt-gpui/assets/dictionaries/)
#   LICENSE                         GitVolt's license
# The packages install them (scripts/package-gpui-deb.sh: /usr/share/doc/gitvolt/; Windows' licenses\ beside GitVolt.exe;
# GitVolt.app's Contents/Resources/licenses/); a build run from target/ finds them here. The crate graph is this platform's
# (Linux, Windows in Git for Windows' bash, or macOS), as in scripts/licenses.sh. There's no CEF or Chromium
# in this build; the spell check's dictionary is Chromium's, built in.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
out=${1:-$root/target/licenses-gpui}
python=${PYTHON:-python3}
fail() { echo "licenses-gpui: $*" >&2; exit 1; }
command -v cargo-about >/dev/null ||
  fail "cargo-about isn't installed: cargo install cargo-about --version 0.9.2 --locked --features cli"
[ -d "$root/ui/node_modules" ] || fail "ui/node_modules is missing: npm install in ui/ first"
mkdir -p "$out"
manifest=$root/crates/gitvolt-gpui/Cargo.toml
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) triple=x86_64-pc-windows-msvc ;;
  Darwin) [ "$(uname -m)" = arm64 ] && triple=aarch64-apple-darwin || triple=x86_64-apple-darwin ;;
  *) triple=x86_64-unknown-linux-gnu ;;
esac
# about.toml's own targets are Linux's: another platform's build names its own.
target=()
[ "$triple" = x86_64-unknown-linux-gnu ] || target=(--target "$triple")
cargo about generate --format json --locked --fail -c "$root/about.toml" ${target[@]+"${target[@]}"} -m "$manifest" -o "$out/about.json"
cargo metadata --format-version 1 --locked --filter-platform "$triple" --manifest-path "$manifest" > "$out/metadata.json"
"$python" "$here/notices.py" gpui-rust "$out/about.json" "$out/metadata.json" "$out/THIRD-PARTY-NOTICES-rust.txt"
rm "$out/about.json" "$out/metadata.json"
"$python" "$here/notices.py" gpui-assets "$root/ui" "$out/THIRD-PARTY-NOTICES-assets.txt"
cp "$root/crates/gitvolt-gpui/assets/dictionaries/en-US-LICENSE.txt" "$out/DICTIONARY-en-US-LICENSE.txt"
cp "$root/LICENSE" "$out/LICENSE"
echo "licenses-gpui: wrote $(cd "$out" && ls | tr '\n' ' ')to $out"
sed -n '/^Summary$/,/^$/p' "$out/THIRD-PARTY-NOTICES-rust.txt" | tail -n +3
