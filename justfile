set shell := ["bash", "-cu"]
# Only `package-windows` is meant for Windows; PowerShell there, never WSL's bash.
set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

default: test

test: test-rust test-ui test-demo test-scripts test-site

test-scripts:
    scripts/test-check-deb.sh
    scripts/test-package-meta.sh
    scripts/test-package-arch.sh
    scripts/test-package-rpm.sh
    scripts/test-package-compression.sh
    scripts/test-licenses.sh
    scripts/test-version-order.sh
    scripts/test-release.sh
    scripts/test-agent-pins.sh
    scripts/test-site-shots.sh
    scripts/test-site-release.sh
    scripts/test-workflows.sh
    scripts/test-windows-installers.sh
    scripts/test-name.sh

# Every label, tooltip and toast the web UI defines, looked up in the native app: what it lacks goes in
# target/parity-strings.md, less the known ones (scripts/parity-strings-known.txt).
parity-strings:
    python3 scripts/parity-strings.py --self-check
    python3 scripts/parity-strings.py . target/parity-strings.md

# Prepares a release on main: sets the version everywhere, dates CHANGELOG.md's Unreleased
# section, commits "Release <version>" and tags v<version>. It never pushes; it prints the push
# command, and the pushed tag builds a draft GitHub release. See docs/releasing.md.
release version:
    @scripts/release.sh "{{version}}"

# Pins the remote agent the app sends (its own release line: agent-release.yml publishes agent/v<version>): reads the
# published release's SHA256SUMS with gh, checks each asset against the digest GitHub computed for it, and writes
# packaging/agent.json (scripts/agent-pins.py), so the pins are the bytes actually published. Commit it before the app's
# release, which refuses placeholder pins. See docs/releasing.md.
pin-agent version:
    #!/usr/bin/env bash
    set -euo pipefail
    repo=${GITVOLT_RELEASE_REPO:-GitVoltApp/gitvolt}
    tag="agent/v{{version}}"
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    gh api "repos/$repo/releases/tags/$tag" > "$tmp/release.json"
    [ "$(jq -r .draft "$tmp/release.json")" = false ] || { echo "pin-agent: $tag isn't published yet" >&2; exit 1; }
    gh release download "$tag" --repo "$repo" --pattern SHA256SUMS --dir "$tmp"
    while read -r hash name; do
      got=$(jq -r --arg n "${name#\*}" '.assets[] | select(.name == $n) | .digest // "none"' "$tmp/release.json")
      [ -n "$got" ] || { echo "pin-agent: $tag has no asset $name" >&2; exit 1; }
      [ "$got" = "sha256:$hash" ] || [ "$got" = none ] || { echo "pin-agent: $name is $got on GitHub, not $hash" >&2; exit 1; }
    done < "$tmp/SHA256SUMS"
    python3 scripts/agent-pins.py write "{{version}}" "$tmp/SHA256SUMS"
    echo "Commit packaging/agent.json, then release the app (just release <version>)."

# cargo-nextest when it's installed (each test its own process, every test binary at once: about
# half the wall time of `cargo test` here); otherwise plain `cargo test`. No doctests to miss.
test-rust:
    if cargo nextest --version >/dev/null 2>&1; then cargo nextest run --workspace; else cargo test --workspace; fi

# Optional, not part of `just test` or CI: builds Orbital, checks `ref` (main's tip by default, or
# a tag: `just orbital-test v1.0.0`) out into a temp dir and runs `cargo test --workspace` on
# Orbital's own crates (needs crates.io for glam, wgpu, ...).
orbital-test ref="main":
    #!/usr/bin/env bash
    set -euo pipefail
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    repo="$(cargo run -q -p gitvolt-harness -- showcase orbital "$tmp/build")"
    git clone -q "$repo" "$tmp/checkout"
    cd "$tmp/checkout" && git checkout -q "{{ref}}" && cargo test --workspace

test-ui:
    cd ui && npx vitest run --passWithNoTests

# Only the vitest files that import something changed since `since` (default: where this branch
# left main), plus uncommitted changes: a quick check while working. `just test-ui` stays the gate.
test-ui-changed since="":
    #!/usr/bin/env bash
    set -euo pipefail
    since="{{since}}"; [ -n "$since" ] || since="$(git merge-base HEAD main)"
    cd ui && npx vitest run --passWithNoTests --changed "$since"

gen-types:
    cargo test -p gitvolt-core -p gitvolt-graph export_bindings

# The graph pipeline as WebAssembly for the website demo (crates/gitvolt-graph-wasm) into
# ui/src/demo/wasm/ (git-ignored): the wasm-bindgen glue, and the .wasm gzipped (GitHub Pages
# doesn't compress it; the demo unpacks it with DecompressionStream). Also writes the notices of
# the crates it holds, failing on a license about.toml doesn't accept. Needs the wasm32 target
# and the pinned wasm-bindgen CLI (docs/dev-setup.md).
wasm_bindgen_version := "0.2.129"

demo-wasm:
    #!/usr/bin/env bash
    set -euo pipefail
    rustup target list --installed | grep -qx wasm32-unknown-unknown || { echo "missing the wasm32 target; install: rustup target add wasm32-unknown-unknown"; exit 1; }
    wasm-bindgen --version 2>/dev/null | grep -qxF 'wasm-bindgen {{wasm_bindgen_version}}' || { echo "wrong or missing wasm-bindgen CLI; install: cargo install wasm-bindgen-cli --version {{wasm_bindgen_version}} --locked"; exit 1; }
    # Remap the build machine's paths (serde's panic locations) out of the binary.
    RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$PWD=/gitvolt" \
      cargo build --release --locked -p gitvolt-graph-wasm --target wasm32-unknown-unknown
    target_dir="${CARGO_TARGET_DIR:-target}"
    out=ui/src/demo/wasm
    rm -rf "$out" && mkdir -p "$out"
    wasm-bindgen --target web --omit-default-module-path --out-dir "$out" "$target_dir/wasm32-unknown-unknown/release/gitvolt_graph_wasm.wasm"
    gzip -9 -n "$out/gitvolt_graph_wasm_bg.wasm"
    cargo about generate --format json --locked --fail -c about.toml --target wasm32-unknown-unknown -m crates/gitvolt-graph-wasm/Cargo.toml -o "$out/about.json"
    python3 scripts/notices.py rust "$out/about.json" "$out/THIRD-PARTY-NOTICES-wasm.txt"
    rm "$out/about.json"
    echo "$out/gitvolt_graph_wasm_bg.wasm.gz: $(du -k "$out/gitvolt_graph_wasm_bg.wasm.gz" | cut -f1) KB"

# The website demo's parity data (ui/src/demo/golden/): each fixture with a request list in
# requests/ built by the harness, packed (<fixture>.gbdemo) and answered by the real core
# (<fixture>/<n>.json), plus the core's default settings and a demo manifest. Rerun when the
# core's answers or the fixtures change, and commit the result.
demo-golden:
    cargo build -p gitvolt-harness
    node ui/scripts/demo-golden.mjs

# The website demo (ui/demo.html, `vite build --mode demo`) into site/dist/demo/, with the data in
# site/demo-data/ (GITVOLT_DEMO_DATA=<folder> picks another, e.g. ui/src/demo/golden).
demo-build: demo-wasm
    cd ui && npx vite build --mode demo

# The website demo's vitest suites, with the WebAssembly graph built first (without it the graph
# and parity tests skip).
test-demo: demo-wasm
    cd ui && npx vitest run src/demo

# The website demo's Playwright smoke test (ui/e2e-demo/, its own config: it serves a demo build
# over the parity suite's fixtures, not the harness). Arguments go to Playwright.
e2e-demo *args: demo-wasm
    cd ui && npx playwright test -c playwright.demo.config.ts {{args}}

# The site's screenshots (site/shots/*.webp): headless Chromium on the demo
# build, on demand only (never in CI), each saved at 2x and 1x as WebP (Pillow). A scene whose demo
# methods are still pending (ui/src/demo/coverage.ts) is skipped. Commit the result. Arguments go
# to Playwright (`just site-shots -g image` retakes one).
site-shots *args: demo-build
    #!/usr/bin/env bash
    set -euo pipefail
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    (cd site && GITVOLT_SITE_SHOTS_RAW="$tmp" npx playwright test -c playwright.shots.config.ts --workers=1 {{args}})
    python3 scripts/site-shots.py "$tmp" site/shots

# The site's social-sharing image (site/public/og.jpg, og:image): site/og/og.html, drawn with the
# page's tokens, fonts and art and the hero screenshot, rendered by headless Chromium
# (site/scripts/og-image.ts) and saved as a JPEG under 300 KB (Pillow). On demand: rerun after the
# hero shot or the brand changes, and commit the result.
site-og:
    #!/usr/bin/env bash
    set -euo pipefail
    [ -d site/node_modules ] || (cd site && npm ci)
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    node site/scripts/og-image.ts "$tmp/og.png"
    python3 scripts/site-og.py "$tmp/og.png" site/public/og.jpg

# The website's Playwright checks (site/e2e/, its own config): the built site and demo, served as
# static files: no request to another origin, no console error, the downloads from release.json,
# the live demo booting and resetting, a phone getting the still. Arguments go to Playwright.
e2e-site *args: site-build demo-build
    cd site && npx playwright test --workers=1 {{args}}

# The website's landing page (site/: Vite, plain TypeScript and CSS) into site/dist/. The demo is
# built separately into site/dist/demo/ (either order). Then the page's own checks (nothing left
# unfilled, the first screen's weight); the whole Pages artefact is `just site-pages`.
site-build:
    [ -d site/node_modules ] || (cd site && npm ci)
    cd site && npx vite build
    node site/scripts/check-page.ts site/dist

# The page's dev server (http://localhost:1430), with the last `just demo-build` at /demo/.
site-dev:
    cd site && npx vite

# The website's unit tests (site/: its page code, build code and scripts).
test-site:
    [ -d site/node_modules ] || (cd site && npm ci)
    cd site && npx vitest run

# The website as GitHub Pages serves it, into site/dist/: the landing page, the demo (its
# WebAssembly built first) and the 404 page, then its checks (ui/scripts/check-site.mjs: links,
# no third-party requests, image sizes, size budgets). The local dry run of a deploy; see
# docs/website.md.
site-pages:
    scripts/site-pages.sh

# The Playwright smoke suite (Chromium, one worker; under a minute) against a production build of
# the UI, rebuilt only when ui/src changes. Arguments go to Playwright: `just e2e e2e/csp.spec.ts`.
# GITVOLT_E2E_TRACE=1 keeps a trace of each failure (off by default:
# recording them doubles the CPU time); GITVOLT_E2E_DEV=1 tests the Vite dev server instead. Set
# GITVOLT_E2E_PORT_BASE (e.g. `GITVOLT_E2E_PORT_BASE=7600 just e2e`) to run this from several
# worktrees at once without port collisions. See docs/dev-setup.md.
e2e *args:
    cargo build -p gitvolt-harness
    cd ui && npx playwright test {{args}}

# Throwaway repos to try the app in, all direct children of one folder (so "Add a folder" lists
# them): orbital, basic, sync, conflicts, stack, wip_staging, rebase-lab, previews, submodules,
# lfs (`gitvolt-harness showcase`). Their local bare remotes live in .remotes/ and linked
# worktrees in .worktrees/. Re-running resets them; it only ever deletes a folder that
# carries the .gitvolt-playground marker (see scripts/playground.sh).
playground dir="~/gitvolt-playground":
    @echo "building the fixture harness (first run takes a few minutes)…"
    @cargo build -p gitvolt-harness
    @scripts/playground.sh "${CARGO_TARGET_DIR:-target}/debug/gitvolt-harness" "{{dir}}"

# The demo's repositories (site/demo-data/*.gbdemo and manifest.json): each showcase repo built
# with the harness and packed with ui/scripts/pack-demo.mjs; one whose content didn't change keeps
# its committed bundle. Fails over the 15 MB budget. See docs/playground.md.
demo-data:
    cargo build -p gitvolt-harness
    node ui/build/demoBundles.ts "${CARGO_TARGET_DIR:-target}/debug/gitvolt-harness" site/demo-data

# The README's screenshot, docs/images/screenshot.webp: the made-up repos of scripts/showcase-repo.sh
# in seven tabs in three groups (Web collapsed); driftwood on the harness's fake GitHub with three open PRs, a
# linked worktree, Stashes collapsed, a commit selected with its files as a tree; 1600x1000
# (ui/e2e/readme-screenshot.spec.ts; skipped by `just e2e`). Reduced to 256 colours with Pillow, then oxipng or optipng when installed.
readme-screenshot:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo build -p gitvolt-harness
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    (cd ui && GITVOLT_README_SHOT="$tmp/raw.png" npx playwright test --project=chromium e2e/readme-screenshot.spec.ts)
    mkdir -p docs/images
    python3 -c 'import sys; from PIL import Image; Image.open(sys.argv[1]).convert("RGB").save(sys.argv[2], lossless=True, method=6)' "$tmp/raw.png" docs/images/screenshot.webp
    echo "docs/images/screenshot.webp: $(du -k docs/images/screenshot.webp | cut -f1) KB"

# The app from source (crates/gitvolt-gpui), a debug build. It keeps its own `gitvolt-gpui` folders, window class and
# keyring service, apart from an installed GitVolt's; `repo` opens a repository (GITVOLT_OPEN).
dev repo="":
    GITVOLT_OPEN="{{repo}}" cargo run -p gitvolt-gpui

# The release build, unpackaged (target/release/gitvolt-gpui), with the same folders as `just dev`. `env -u
# CARGO_INCREMENTAL` (here and in `package`): a CARGO_INCREMENTAL=0 from the caller would override the release profile's
# `incremental = true` (Cargo.toml), and sccache refuses a 1.
build-app:
    env -u CARGO_INCREMENTAL CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" cargo build --release --locked -p gitvolt-gpui

# Runs the release binary from `just build-app`.
run-app repo="":
    GITVOLT_OPEN="{{repo}}" target/release/gitvolt-gpui

# The third-party notices the packages ship and About › Open source licenses shows (docs/licensing.md), into
# target/licenses: the app's Rust crates (cargo-about, Zed's unpublished GPUI crates added) and the npm packages it
# embeds data from (ui/node_modules). Fails on a license outside the allow-list in about.toml. `just package` runs it.
licenses:
    scripts/licenses.sh

# The Linux packages, in target/release/bundle/{deb,arch,rpm}/, under 1.x's names, so each upgrades an installed 1.x in
# place: the notices (`just licenses`), the release binary built as GitVolt itself (GITVOLT_PACKAGED) with the package's
# version, the .deb (scripts/package-deb.sh) and its checks (scripts/check-deb.sh), then the Arch package and the RPM
# made from it, side by side. Each build gets its own, increasing version (<version>+<UTC time>.<sha>), so `apt install`
# of a newer build replaces the installed one; GITVOLT_RELEASE_VERSION=<version> (the release workflow) builds the plain
# version, which must equal packaging/app.json's (scripts/package-version.sh). GITVOLT_BUILD_VERSION bakes the same
# version into the binary (the status bar, the update check). CARGO_BUILD_JOBS defaults to 4. See docs/releasing.md.
package:
    #!/usr/bin/env bash
    set -euo pipefail
    scripts/licenses.sh
    v="$(scripts/package-version.sh)"
    env -u CARGO_INCREMENTAL CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" GITVOLT_PACKAGED=1 GITVOLT_BUILD_VERSION="$v" \
      cargo build --release --locked -p gitvolt-gpui
    out=target/release/bundle
    scripts/package-deb.sh target/release/gitvolt-gpui "$v" "$out/deb"
    deb=("$out"/deb/GitVolt_*_amd64.deb)
    scripts/check-deb.sh "${deb[@]}"
    scripts/package-arch.sh "${deb[@]}" "$out/arch" & arch=$!
    scripts/package-rpm.sh "${deb[@]}" "$out/rpm" & rpm=$!
    status=0
    wait "$arch" || status=1
    wait "$rpm" || status=1
    exit "$status"

# On Windows: the NSIS per-user installer and the per-machine MSI, in target\release\bundle\windows\, with 1.x's names,
# UpgradeCode and install folders (scripts/package-windows.ps1 has the steps and requirements). Versions as in
# `just package`; GITVOLT_SIGN_COMMAND signs.
package-windows:
    powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File scripts/package-windows.ps1

# On macOS: target/release/bundle/dmg/GitVolt_<version>_aarch64.dmg, GitVolt.app (com.gitvolt.desktop, signed with
# GITVOLT_MACOS_SIGNING_IDENTITY, else ad-hoc) beside a link to /Applications, then its checks
# (scripts/package-macos.sh). Versions as in `just package`.
package-macos:
    scripts/package-macos.sh

# The Arch package and the RPM installed in throwaway archlinux:latest and fedora:latest containers and checked (Docker
# and the network, so `just package` doesn't run them): dependencies, the package manager's own checks, the notices,
# ldd, a headless launch that opens the window (scripts/launch-check.sh), and a clean removal. See
# scripts/check-arch-pkg.sh and scripts/check-rpm-pkg.sh.
check-arch-pkg:
    scripts/check-arch-pkg.sh target/release/bundle/arch/GitVolt-*-x86_64.pkg.tar.zst

check-rpm-pkg:
    scripts/check-rpm-pkg.sh target/release/bundle/rpm/GitVolt-*.x86_64.rpm

# The packages installed over 1.8.1's (the last Chromium-based release) in Ubuntu, Fedora and Arch containers: an
# upgrade in place, nothing of 1.x's Chromium left, the settings kept, the new app started (scripts/test-upgrade.sh;
# `deb`, `rpm` or `arch` for one).
test-upgrade *args:
    scripts/test-upgrade.sh {{args}}

# The remote agent's bootstrap against a real remote (Docker): an Ubuntu container running sshd (gitvolt-remote-test:1,
# built once and kept), reached through ssh and docker exec, the built agent uploaded and a fictional repository opened
# through it, then a noexec folder, a full one and another user's refused (crates/gitvolt-agent/tests/container.rs);
# then the desktop app's remote form through the same container (crates/gitvolt-gpui/src/open/remote/container.rs).
test-remote-containers:
    cargo nextest run -p gitvolt-agent --test container --run-ignored only
    cargo nextest run -p gitvolt-gpui --run-ignored only -E 'test(/open::remote::container::/)'

# The .deb updating itself in an Ubuntu container: a fictional newer release from a fake GitHub on 127.0.0.1, found by
# the automatic check, installed by Install and restart through apt, and the app started again (scripts/test-update.sh).
# Its .deb reads the fake GitHub's address only when built to: `GITVOLT_TEST_HOOKS=1 just package` first.
test-update *args:
    scripts/test-update.sh {{args}}

# The app's icon set (packaging/icons) from its source.svg, with the 32-64 px outputs from source-mid.svg and the 16
# and 24 px layers from source-small.svg (scripts/icons.py; needs the Tauri CLI's icon generator and Pillow).
icons:
    python3 scripts/icons.py

# A desktop entry for the unpackaged release build: the dock and the app grid then show GitVolt's icon and match its
# window (StartupWMClass = the window's app id, `gitvolt-gpui` for a build from source). Writes only under
# $XDG_DATA_HOME (default ~/.local/share): applications/gitvolt-gpui.desktop and
# icons/hicolor/<size>/apps/gitvolt-gpui.png, plus the scalable source.svg. It launches this checkout's release binary
# (target/release/gitvolt-gpui, from `just build-app`) through `just run-app`. The packages have their own entry. Run
# it from the MAIN checkout: Exec bakes in this checkout's path, and a `.claude/worktrees/` worktree is temporary (the
# entry would point at a removed directory later). Re-run it after regenerating the icons.
# `just uninstall-desktop` removes exactly what it writes.
desktop_icons := "32x32:32x32.png 64x64:64x64.png 128x128:128x128.png 256x256:128x128@2x.png 512x512:icon.png"

install-desktop:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{justfile_directory()}}" in
      */.claude/worktrees/*) echo "warning: this is a temporary worktree ({{justfile_directory()}}); the entry's Exec points here. Run 'just install-desktop' from the main checkout instead." >&2 ;;
    esac
    [ -x "{{justfile_directory()}}/target/release/gitvolt-gpui" ] || echo "note: target/release/gitvolt-gpui isn't built yet; run 'just build-app' before launching it from the dock." >&2
    data="${XDG_DATA_HOME:-$HOME/.local/share}"; apps="$data/applications"; icons="$data/icons/hicolor"
    mkdir -p "$apps"
    for size in {{desktop_icons}}; do
      dir="$icons/${size%%:*}/apps"; mkdir -p "$dir"
      cp "{{justfile_directory()}}/packaging/icons/${size#*:}" "$dir/gitvolt-gpui.png"
    done
    mkdir -p "$icons/scalable/apps"
    cp "{{justfile_directory()}}/packaging/icons/source.svg" "$icons/scalable/apps/gitvolt-gpui.svg"
    printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=GitVolt (from source)' 'Comment=Git GUI' \
      'Exec="{{just_executable()}}" --justfile "{{justfile()}}" run-app' 'Icon=gitvolt-gpui' \
      'StartupWMClass=gitvolt-gpui' 'Categories=Development;RevisionControl;' 'Terminal=false' \
      > "$apps/gitvolt-gpui.desktop"
    command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons" || true
    echo "Wrote $apps/gitvolt-gpui.desktop (Exec: just run-app in {{justfile_directory()}})"

uninstall-desktop:
    #!/usr/bin/env bash
    set -euo pipefail
    data="${XDG_DATA_HOME:-$HOME/.local/share}"; apps="$data/applications"; icons="$data/icons/hicolor"
    rm -f "$apps/gitvolt-gpui.desktop" "$icons/scalable/apps/gitvolt-gpui.svg"
    for size in {{desktop_icons}}; do rm -f "$icons/${size%%:*}/apps/gitvolt-gpui.png"; done
    [ -d "$apps" ] && command -v update-desktop-database >/dev/null && update-desktop-database "$apps" || true
    [ -d "$icons" ] && command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$icons" || true
    echo "Removed GitVolt's desktop entry and icons from $data"

# The native app's pixel tier (CONTRIBUTING.md, "Pixel goldens"): key screens drawn by GPUI's wgpu renderer on Mesa's
# lavapipe in a pinned container, compared with crates/gitvolt-gpui/tests/goldens. `GITVOLT_UPDATE_GOLDENS=1 just visual`
# rewrites them. Linux, with docker or podman; not part of `just test`.
visual:
    crates/gitvolt-gpui/tools/visual/run.sh

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cd ui && npx tsc --noEmit
    cd site && npx tsc --noEmit

# A smoke check of the two performance budgets that need a live app (idle CPU, memory). Non-gating: it prints numbers
# next to the budgets and never fails on them. Point GITVOLT_PID at a running instance's app process (open the tabs you
# want measured first); its workers (PDFs, diagrams, videos) count with it. See docs/dev-setup.md.
bench:
    #!/usr/bin/env bash
    set -uo pipefail
    : "${GITVOLT_PID:?set GITVOLT_PID to a running GitVolt (see docs/dev-setup.md)}"
    export GITVOLT_PID
    echo "== idle CPU, 60 s (budget < 1.5%; keep the window focused and idle) =="
    scripts/measure-idle.sh 60 || echo "(measure-idle failed)"
    echo
    echo "== memory (budget < 650 MB with 12 tabs open) =="
    scripts/measure-mem.sh || echo "(measure-mem failed)"
    echo
    echo "Budgets: idle CPU < 1.5%, memory (12 tabs) < 650 MB. Informational only."
