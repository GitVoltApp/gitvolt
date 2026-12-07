#!/usr/bin/env bash
# `just visual`: builds the pinned image (Containerfile) and runs the pixel tier in it, the checkout mounted at its own
# path (a failure's file:// page opens on the host) and the host's Rust toolchain and cargo caches mounted. Builds into
# target/visual. `GITVOLT_UPDATE_GOLDENS=1` rewrites the goldens. Linux, with docker or podman.
set -euo pipefail
root=$(git rev-parse --show-toplevel)
engine=${CONTAINER_ENGINE:-$(command -v podman || command -v docker)}
image=gitvolt-visual:1
"$engine" build -q -t "$image" -f "$root/crates/gitvolt-gpui/tools/visual/Containerfile" "$root/crates/gitvolt-gpui/tools/visual" >/dev/null
sysroot=$(rustc --print sysroot)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
mkdir -p "$cargo_home/registry" "$cargo_home/git" "$root/target/visual"
exec "$engine" run --rm --init --user "$(id -u):$(id -g)" \
  --cpus "${GITVOLT_VISUAL_CPUS:-3}" --memory "${GITVOLT_VISUAL_MEMORY:-8g}" \
  -v "$root:$root" -w "$root" \
  -v "$sysroot:/toolchain:ro" \
  -v "$cargo_home/registry:/cargo/registry" -v "$cargo_home/git:/cargo/git" \
  -e CARGO_HOME=/cargo -e HOME=/tmp -e PATH=/toolchain/bin:/usr/bin:/bin \
  -e CARGO_TARGET_DIR="$root/target/visual" -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}" \
  -e GITVOLT_UPDATE_GOLDENS="${GITVOLT_UPDATE_GOLDENS:-}" \
  "$image" \
  cargo test --locked -p gitvolt-gpui --bin gitvolt-gpui -- --ignored --test-threads=1 ::golden_ ::probe_ "$@"
