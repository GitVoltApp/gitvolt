#!/usr/bin/env bash
# Usage: scripts/licenses.sh [out-dir]   (`just licenses`; default: target/licenses)
#
# The app's notices (crates/gitvolt-gpui), which its About › Open source licenses shows:
#   THIRD-PARTY-NOTICES-rust.txt    every crate gitvolt-gpui links on this platform, by license (cargo-about with about.toml's
#                                   allow-list, then scripts/notices.py gpui-rust), plus the unpublished crates cargo-about
#                                   leaves out (Zed's GPUI and the crates it's split into, Apache-2.0)
#   THIRD-PARTY-NOTICES-assets.txt  the npm packages it embeds data from (grammars, editor themes, icons, emoji), with their
#                                   license files (ui/node_modules: an npm install in ui/ first), and the fonts it embeds
#                                   (crates/gitvolt-gpui/assets/fonts), with theirs
#   DICTIONARY-en-US-LICENSE.txt    the spell-check dictionary's source and license (crates/gitvolt-gpui/assets/dictionaries/)
#   LICENSE                         GitVolt's license
# It also checks the remote agent's crates (crates/gitvolt-agent) against the same allow-list; their notices aren't written yet.
# The packages install them (scripts/package-deb.sh: /usr/share/doc/gitvolt/; Windows' licenses\ beside GitVolt.exe;
# GitVolt.app's Contents/Resources/licenses/); a build run from target/ finds them here. The crate graph is this platform's
# (Linux, Windows in Git for Windows' bash, or macOS). The spell check's dictionary (Chromium's en-US one) is built in.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
out=${1:-$root/target/licenses}
python=${PYTHON:-python3}
fail() { echo "licenses: $*" >&2; exit 1; }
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
# The remote agent's crates (a download of its own, docs/decisions/remote-agent.md): the same allow-list.
cargo about generate --format json --locked --fail -c "$root/about.toml" ${target[@]+"${target[@]}"} \
  -m "$root/crates/gitvolt-agent/Cargo.toml" -o "$out/about-agent.json"
rm "$out/about-agent.json"
"$python" "$here/notices.py" gpui-assets "$root/ui" "$out/THIRD-PARTY-NOTICES-assets.txt"
cp "$root/crates/gitvolt-gpui/assets/dictionaries/en-US-LICENSE.txt" "$out/DICTIONARY-en-US-LICENSE.txt"
cp "$root/LICENSE" "$out/LICENSE"
echo "licenses: wrote $(cd "$out" && ls | tr '\n' ' ')to $out"
sed -n '/^Summary$/,/^$/p' "$out/THIRD-PARTY-NOTICES-rust.txt" | tail -n +3
