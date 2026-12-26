# Dev setup

What you need to build, run and test GitVolt from source: the desktop app (`crates/gitvolt-gpui`,
native, drawn with GPUI), the web UI (`ui/`: the website's demo and the e2e suite's target), the
website (`site/`) and the packages. Linux is the main development platform; Windows and macOS
have their sections at the end.

## Toolchain

- **Rust** 1.100 or newer (stable, through rustup; GPUI follows the latest stable: `rustup update
  stable`), **just**, **Node 22** with npm, **Python 3** (the scripts) and **git** 2.40 or newer.
- **The web UI's packages:** `cd ui && npm ci`, once and after a lockfile change. The web UI's
  tests, the e2e suite and the demo need them, and so does `just licenses`, which reads the
  licenses of the npm packages the app embeds data from (`ui/node_modules`). The website has its
  own: `cd site && npm ci` (its recipes run it when `site/node_modules` is missing).
- **cargo-about** 0.9.2, for the license notices (`just licenses`, `just package`, `just demo-wasm`):
  `cargo install cargo-about --version 0.9.2 --locked --features cli`.
- **The WebAssembly toolchain**, which `just test` needs (its `test-demo` step builds the demo's
  wasm via `just demo-wasm`) as well as `just e2e-demo` and the website demo build: the
  WebAssembly target and the wasm-bindgen CLI pinned to the `wasm-bindgen` crate's version:
  `rustup target add wasm32-unknown-unknown` and
  `cargo install wasm-bindgen-cli --version 0.2.129 --locked` (`just demo-wasm` checks both and
  prints these commands when one is missing).
- **cargo-nextest** (optional, recommended): see [Build and test speed](#build-and-test-speed).

## Linux

**To build the app**, a C compiler and pkg-config, and the headers of what GPUI links (Debian and
Ubuntu names; the release workflow installs the same):

```sh
sudo apt install build-essential pkg-config libasound2-dev libfontconfig-dev libfreetype-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev
```

**To run it**, what it opens at run time:
- the Vulkan loader and a driver (`libvulkan1`, and Mesa's `mesa-vulkan-drivers` or the GPU
  vendor's); EGL (`libegl1`) is GPUI's fallback;
- a Wayland or X11 session (`libwayland-client0` for Wayland);
- a UI font from GPUI's fallbacks (DejaVu Sans, Noto Sans, Ubuntu or Cantarell; a desktop has
  one). Without any, the app draws everything in its editor font and says so on stderr;
- for Open folder…, `xdg-desktop-portal` and a desktop backend (GNOME: `xdg-desktop-portal-gnome`;
  KDE: `-kde`), which standard desktops already run;
- optionally libmpv (`libmpv2`), for videos in diffs. It's loaded at run time in a worker process;
  without it a video opens in the system's player, and the app says how to install it.

The packages' `Depends` and `Recommends` say the same (see [Packaging](#packaging-just-package)).

**To build the packages**, besides the above: `dpkg-dev` (`dpkg-shlibdeps`, `dpkg-deb`), `zstd`,
`jq`, `binutils` (`readelf`, for the RPM's `Requires`), and `appstream` and `desktop-file-utils`
(the `.deb`'s checks): `sudo apt install dpkg-dev zstd jq binutils appstream desktop-file-utils`.
The container checks (`just check-arch-pkg`, `just check-rpm-pkg`, `just test-upgrade`,
`just test-update`) need Docker and the network.

## Running the app

- **`just dev [repo]`** runs a debug build (`cargo run -p gitvolt-gpui`); `repo` opens a repository
  (`GITVOLT_OPEN`, or the binary's first argument). **`just build-app`** builds the release binary,
  `target/release/gitvolt-gpui`, unpackaged, and **`just run-app [repo]`** runs it.
- **A build from `target/` is its own app:** its config, data and cache folders, window class
  (Wayland app id, X11 `WM_CLASS`), keyring service and single instance are `gitvolt-gpui`, apart
  from an installed GitVolt's `gitvolt`, and it has no update source. Only the packages are built
  as GitVolt itself (`GITVOLT_PACKAGED=1` at compile time; [docs/releasing.md](releasing.md)).
- **The side-by-side preview:** compiled with `GITVOLT_PREVIEW_ID=1`, the build is
  `gitvolt-gpui-preview` instead, with "GitVolt (GPUI preview)" in its title bar. It shares only
  GitVolt's forge tokens (the `gitvolt` keyring service), so accounts copied over with the
  settings work.
- **A throwaway instance:** point `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` and `XDG_DATA_HOME` at
  throwaway directories; a debug build also takes `GITVOLT_DEV_DIRS=<absolute dir>`, which puts
  all three under that folder (on any platform). One GitVolt runs per config folder: a second
  launch on the same one hands its path to the first and exits. `GITVOLT_MULTI_INSTANCE=1` skips
  that guard.
- **No real forge:** `GITVOLT_TEST_FORGE=http://127.0.0.1:<port>` points the build's forge hosts
  (and its update check) at the harness's fake forge, with tokens in a file in the data folder,
  never the keyring. `crates/gitvolt-gpui/README.md` ("The forge") has the lab script.
- **Scripted runs** (`GITVOLT_SCRIPT`, `GITVOLT_SHOW`), real-input runs in a nested compositor,
  screenshots and the flow suite are in `crates/gitvolt-gpui/README.md`.
- **Logs:** `RUST_LOG` applies until Settings › Advanced › Debug logging is switched; a release
  build writes to the console only when it's set. The log files are in the cache folder's
  `logs/`.

## Dock and app-grid icon (builds from source)

A Wayland dock shows a window's icon from the `.desktop` entry that matches its app id: Wayland has
no window-icon property. A build from `target/` names its window `gitvolt-gpui`, so it has no entry
until you install one. From the main checkout, after `just build-app`:

```bash
just install-desktop     # ~/.local/share/applications/gitvolt-gpui.desktop + hicolor icons
just uninstall-desktop   # removes them again
```

Both honour `XDG_DATA_HOME` (default `~/.local/share`). The entry runs `just run-app` in this
checkout, so don't install it from a temporary worktree. Re-run `just install-desktop` after
regenerating the icons (`just icons`); GNOME may need you to log out and back in before it picks
up a changed icon. The packages install their own entry, `GitVolt.desktop`, for the `gitvolt`
window class, so the two don't shadow each other.

`just icons` renders `packaging/icons/` from its three SVG sources (`scripts/icons.py`). It uses
the Tauri CLI's icon generator as a tool (`cargo tauri icon`; `cargo install tauri-cli`) and
Pillow.

## Running `just e2e`

`just e2e` builds the harness, then runs the Playwright smoke suite in Chromium on one worker.
Arguments go to Playwright: `just e2e e2e/csp.spec.ts`, `just e2e -g '<part of a test title>'`.

- **The UI is a production build**, not the Vite dev server: `vite build --mode e2e` into
  `ui/dist-e2e`, served by `vite preview`. The build is redone only when its inputs change
  (`ui/src`, the build config, the lockfile: `ui/e2e/build-ui.mjs`), so a one-spec run starts in
  seconds. The `e2e` mode keeps the test hooks (`window.__gb`) that the release bundle compiles
  out. `GITVOLT_E2E_DEV=1` tests the dev server instead (unminified, for debugging a spec);
  `GITVOLT_E2E_REBUILD=1` forces a fresh build.
- **Traces are off.** Recording one for every test (to keep the failures') took about half the
  run's CPU time. A failure still leaves a screenshot under `ui/test-results/`. To get its trace,
  rerun the spec with `GITVOLT_E2E_TRACE=1` and open it with `npx playwright show-trace`.
- **Fixtures** are built once per run by `gitvolt-harness fixture`, when a test first asks for
  one, and copied for each test that does (`freshFixture` in `ui/e2e/fixtures.ts`): `cp -a`, the copy's absolute
  paths repointed, its index refreshed.
- `expect.poll` (from `ui/e2e/test.ts`) retries every 100 ms instead of Playwright's back-off to
  once a second.

### From parallel worktrees

`just e2e` starts the `gitvolt-harness` WebSocket server and the UI server on fixed ports
(7433 and 1420 by default). Two `just e2e` runs on those same ports collide, so if you're running
the suite from more than one git worktree at once, give each worktree a
distinct `GITVOLT_E2E_PORT_BASE`:

```bash
# worktree A
just e2e
# worktree B (concurrently)
GITVOLT_E2E_PORT_BASE=7600 just e2e
# worktree C (concurrently)
GITVOLT_E2E_PORT_BASE=7700 just e2e
```

Setting `GITVOLT_E2E_PORT_BASE=N` runs the harness on port `N` and the UI on port `N+1`; leave it
unset to keep the defaults (7433 / 1420). Pick bases far enough apart that `N` and `N+1` don't
overlap another worktree's pair -- e.g. 7500, 7600, 7700. This only affects the web UI's test
servers; the desktop app listens on no port.

## The website demo

`just demo-build` builds `ui/demo.html` into `site/dist/demo/` (`GITVOLT_DEMO_DATA=<folder>` for
other data than `site/demo-data/`); `just test-demo` runs its vitest suites, the parity suite
included; `just e2e-demo` its Playwright smoke test (its own config, port
`GITVOLT_E2E_PORT_BASE + 2`, 1422 by default). `just demo-golden` re-records the core's answers the
parity suite compares with, after a change to them or to the `basic` and `long_history` fixtures.
`just demo-data` rebuilds the demo's repositories into `site/demo-data/` (see docs/playground.md);
a change to `playground/media_repos.rs` needs both `just demo-data` and `just demo-golden`.

The website itself is `site/`, its own npm project (Vite, plain TypeScript and CSS; run
`cd site && npm ci` once). `just site-build` builds the landing page into `site/dist/` and checks
it (nothing left unfilled, the first screen's weight); `just demo-build` adds the demo under
`site/dist/demo/`; `just site-dev` serves the page at http://localhost:1430 with the last demo
build at `/demo/`; `just test-site` runs its unit tests and `just e2e-site` its Playwright checks
(port `GITVOLT_E2E_PORT_BASE + 3`, 1423 by default). The features and the GitKraken table are
generated from README.md and the downloads from `site/data/release.json` at build time.
`just site-shots` retakes the screenshots in `site/shots/` from the demo build (headless Chromium,
port base + 4; needs Pillow): on demand only, then commit them. The four review, undo,
rebase and stack shots wait for the writes, rebase and forge phases: until their demo
methods exist, the page shows a placeholder card in their place
(`ui/src/demo/coverage.ts` lists the methods still pending). `just site-pages` builds the whole
website the way its deploy does and checks it ([docs/website.md](website.md)).

## Build and test speed

- **Debug info.** Dev and test builds keep line tables only for our crates (backtraces and panic
  locations still give file:line) and none for dependencies (`[profile.dev]` in `Cargo.toml`):
  a worktree's `target/` is about a third the size, and links are cheaper. Run a debugger on a
  build with `CARGO_PROFILE_DEV_DEBUG=true` if you need full debug info. Test builds have no line tables
  (`[profile.test]`): a panic's message keeps its line, a backtrace names functions only
  (`CARGO_PROFILE_TEST_DEBUG=line-tables-only` for the lines).
- **Test with `--workspace` and a target, not `-p`.** `-p gitvolt-core` resolves the dependencies' features for that
  crate alone, `--workspace` for all of them, so each `-p` builds and keeps its own copy of most dependencies
  and of our crates: after a full build the first `-p gitvolt-core` took 111 s, the first `-p gitvolt-gpui` 188 s. With
  the workspace's features they're there already:
  - the app: `cargo nextest run --workspace --bin gitvolt-gpui [filter]`;
  - the core: `cargo nextest run --workspace --lib -E 'package(gitvolt-core)'`;
  - the harness's integration tests: `cargo nextest run --workspace --test it [filter]`.

  The app itself still builds with `-p gitvolt-gpui`: the workspace's features have the core's `testing` one on
  ([SECURITY.md](../SECURITY.md)).
- **Leave `CARGO_INCREMENTAL` unset.** Incremental builds are the default for dev builds; with them
  a one-line change in core or the app rebuilds the app's test binary in about a quarter of the time a
  `CARGO_INCREMENTAL=0` build takes (18-20 s against 76 s), and clippy reruns in seconds. Never set it to `1`:
  sccache, where someone uses it, refuses to run at all then.
- **Release builds are incremental too** (`[profile.release] incremental = true`; still
  opt-level 3), so `just package` after a small change rebuilds what changed instead of
  re-optimising all of core. `just package`, `just package-macos` and `just build-app` unset
  `CARGO_INCREMENTAL` for their build so a caller's `=0` can't undo that.
- **One harness test binary.** The harness's integration tests are modules of `tests/it/`:
  `cargo test --workspace --test it forge_stacks::` runs one old file's tests.
- **cargo-nextest** (`cargo install --locked cargo-nextest`, or the prebuilt binary from
  nexte.st into `~/.cargo/bin`) runs the workspace's tests in under half the time of
  `cargo test` here: every test is its own process, and all the test binaries run at once instead
  of one after the other. `just test-rust` uses it when it's installed; its settings are in
  `.config/nextest.toml`. There are no doctests, so nothing is skipped.
- **Vitest** keeps its default pool (forks) and worker count. `just test-ui-changed` runs only
  the files related to what this branch changed; `just test-ui` stays the full gate.
- **mold** is optional and not configured by this repo: set it up yourself in `~/.cargo/config.toml`. It links a
  test binary in about 0.3 s, where GNU ld took about 10 s. On Windows, `linker = "rust-lld"` under
  `[target.x86_64-pc-windows-msvc]` (it comes with rustup) links the app's test binary in 2.7 s, where `link.exe` took
  3.7 s; the packages are built with `link.exe`.
- **sccache isn't worth it here:** about 1 compile in 10 came from its 40 GB cache. It never caches our own incremental
  crates, build scripts, proc macros or test binaries, and a dependency's key includes the worktree's own paths.
- **What's left.** After a one-line change most of the wait for the app's tests is rustc on the one crate
  `gitvolt-gpui` (expansion, resolution, partitioning, the dependency graph), whatever changed; a smaller crate is what
  would shorten it. `target/` only grows: cargo keeps the build of every version, feature set and toolchain, so
  `cargo clean` one that's old.

## How the app behaves at runtime

How GitVolt works inside (the request API, reads and writes, askpass, the watcher, background
fetch, where settings and logs live, the harness) is in [ARCHITECTURE.md](../ARCHITECTURE.md).
A few things that matter while developing:

- **One instance per config dir.** A second `just dev` or `just run-app` on the same folders only
  focuses the first and exits; see [Running the app](#running-the-app) for throwaway ones.
- **Open** (Ctrl+O, or the automatic tab of an empty profile), in two tabs. Repositories: Recent (pinned first,
  filterable), "Your repos" (a scan of the profile's default repos folder; a banner offers to set
  one), **Open folder…** and Clone. Groups: a tree of groups of repositories, kept in the profile's `repoGroups`. Any folder inside a repository opens that repository; a linked
  worktree opens as its own tab. **Open folder…** needs the desktop portal on Linux (above).
- **Command palette:** Ctrl+P. Prefixes narrow it to one group: `>` actions, `@` branches and
  tags, `/` files at HEAD, `#` settings (opens the Settings dialog on that setting). The Settings
  dialog itself is Ctrl+, (or the hamburger's File menu).
- **Fetch feedback:** a user's Fetch always says how it went: a short "Fetched: …" toast, or an
  8 s "Fetch failed: …" toast with git's message and an "Activity log" link. One still running
  after 2 s shows "Fetching <repo>… N%" with Cancel in the status bar. Background fetch errors go
  to the status bar's bell.
- **Activity log and Debug:** open the activity log from the bell's "Activity log" submenu or Help
  → Activity log (in the web UI's dev server, also `window.__gb.activity()` in the browser's
  devtools). Help → Debug… opens the same modal on its **Commands** tab (git's command log) or
  **Actions** tab.

## Trying the askpass flow (no real keys)

Everything lives in `/tmp/gb-askpass` and runs in a **throwaway GitVolt instance**. Neither the
setup nor that instance reads your git config:
- `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_CONFIG_NOSYSTEM=1` keep out `~/.gitconfig`, so no
  `credential.helper store`, no signing and no password-manager ssh agent.
- Throwaway `XDG_*` dirs give a fresh default profile, with no extra gitconfig and none of your
  tabs or recent repos.

Nothing here touches `~/.ssh`, your ssh agent, `~/.git-credentials`, your GitVolt settings or a
real repository. (This holds unless your shell's startup files set `GIT_CONFIG_GLOBAL`
themselves: GitVolt runs git with your login shell's environment.)

`scripts/fake-ssh` stands in for ssh. It asks for a key passphrase the way OpenSSH decides
(through `SSH_ASKPASS`), then serves a local bare repo, so no sshd or key is needed. It needs a
release build (`just build-app`).

**1. Set up a throwaway repo whose remote is "ssh".** Paste this as is: it runs in a subshell, so
your shell keeps its own directory and environment.

```sh
(
  set -e
  export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
  GB=~/repos/gitvolt          # your GitVolt checkout
  T=/tmp/gb-askpass
  id="-c user.name=gb-test -c user.email=gb-test@example.invalid"
  rm -rf $T && mkdir -p $T
  git init -q --bare -b main $T/origin.git
  git init -q -b main $T/seed
  git -C $T/seed $id commit -q --allow-empty -m first
  git -C $T/seed push -q $T/origin.git main
  git clone -q $T/origin.git $T/work
  git -C $T/work remote set-url origin ssh://fake$T/origin.git
  git -C $T/work config ssh.variant simple
  git -C $T/work config core.sshCommand "$GB/scripts/fake-ssh --passphrase testpass"
  git -C $T/work config credential.helper ""      # belt and braces: no helper, even if one slipped in
  git -C $T/seed $id commit -q --allow-empty -m "new upstream commit"
  git -C $T/seed push -q $T/origin.git main
)
```

**2. Start the throwaway instance** on that repo. Your usual GitVolt can stay open.

```sh
env GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 \
  XDG_CONFIG_HOME=/tmp/gb-askpass/xdg/config XDG_CACHE_HOME=/tmp/gb-askpass/xdg/cache XDG_DATA_HOME=/tmp/gb-askpass/xdg/data \
  just --justfile ~/repos/gitvolt/justfile run-app /tmp/gb-askpass/work &
```

Its git sees no credential helper at all. To check, run this; it prints only the repo's own
empty `credential.helper` line (config, never credentials):

```sh
GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -C /tmp/gb-askpass/work config --show-origin --get-all credential.helper
```

**3. SSH key passphrase.** The first background fetch can't prompt, so the status bar says
"Fetch skipped: authentication required"; that's expected. Click **Fetch**:

- The modal asks "Enter passphrase for key '/tmp/gb-askpass-key'". Type `testpass`: the toast says
  "Fetched: remote changes", and "new upstream commit" shows on `origin/main`.
- Click **Fetch** again and type anything else: the toast says "Fetch failed: Authentication failed
  (fake: Permission denied (publickey).)". Its **Activity log** link lists every fetch and how it
  went.
- Press Esc in the modal: the fetch is cancelled quietly (no toast).

**4. A dead agent, and a stuck remote.** A dead agent is what a closed password manager's ssh
agent looks like to an ssh remote:

```sh
git -C /tmp/gb-askpass/work config core.sshCommand "$HOME/repos/gitvolt/scripts/fake-ssh --dead-agent"
```

**Fetch** shows "Fetch failed: Authentication failed (fake: Permission denied (publickey).)". For a
stuck remote, use `--hang` instead: **Fetch** spins, and after 2 s the status bar shows "Fetching
work…" with **Cancel**, which stops it.

**5. HTTPS username and password.** Start an always-401 server (its PID goes in a file, so any
shell can stop it), then point the repo at it:

```sh
python3 -c 'import http.server as h
class H(h.BaseHTTPRequestHandler):
    def do_GET(s): s.send_response(401); s.send_header("WWW-Authenticate", "Basic realm=gitvolt-test"); s.send_header("Content-Length", "0"); s.end_headers()
    def log_message(s, *a): pass
h.HTTPServer(("127.0.0.1", 8765), H).serve_forever()' & echo $! > /tmp/gb-askpass/server.pid
git -C /tmp/gb-askpass/work config --unset core.sshCommand
git -C /tmp/gb-askpass/work remote set-url origin http://127.0.0.1:8765/x.git
```

In the throwaway instance, **Fetch** asks "Username for 'http://127.0.0.1:8765'", then the
password, then fails with "Fetch failed: Authentication failed (…)". No credential helper is
consulted, so whatever you type is never stored, and `~/.git-credentials` is never opened.

**6. Clean up:** quit the throwaway instance, then run
`kill "$(cat /tmp/gb-askpass/server.pid)"; rm -rf /tmp/gb-askpass`.

A real ssh key with a passphrase isn't covered here. It would be
`ssh-keygen -t ed25519 -N testpass -f /tmp/gb-askpass-key`, then
`core.sshCommand = ssh -i /tmp/gb-askpass-key -o IdentitiesOnly=yes -o IdentityAgent=none`. But it
needs an sshd that accepts that key: ssh only asks for the passphrase after the server accepts
the public key.

Why the throwaway instance and `GIT_CONFIG_GLOBAL=/dev/null` rather than just a repo-local
`credential.helper ""`:
- That reset does work against `~/.gitconfig` (git 2.53, checked).
- But GitVolt passes the active profile's extra gitconfig as `-c include.path=…`. That is read
  after the repo's config, so a helper set there comes back.
- With such a helper, git still calls it to `get` and, after a 401, to `erase`; `store` rewrites
  `~/.git-credentials` on erase.
- A fresh profile has no extra gitconfig, and `/dev/null` has no helper.

## Packaging (`just package`)

`just package` builds the Linux packages into `target/release/bundle/{deb,arch,rpm}/`, under 1.x's
names and layout, so each upgrades an installed 1.x in place (1.x was Chromium-based;
[docs/releasing.md](releasing.md) has the upgrade). Its steps:

1. **The notices:** `scripts/licenses.sh` (`just licenses`) writes `target/licenses/`, and fails on
   a dependency whose license isn't on the allow-list. It needs cargo-about and `ui/node_modules`.
   See [licensing.md](licensing.md).
2. **The binary:** `cargo build --release -p gitvolt-gpui` with `GITVOLT_PACKAGED=1` (GitVolt
   itself: its folders, keyring service, window class and releases) and
   `GITVOLT_BUILD_VERSION=<the package's version>` (the status bar, the update check).
3. **The `.deb`:** `scripts/package-deb.sh`, then its checks, `scripts/check-deb.sh`.
4. **The Arch package and the RPM**, side by side, both made from the `.deb`.

- **What the `.deb` holds:** the package `gitvolt`, with `/usr/share/GitVolt/gitvolt` (the binary,
  stripped) and `install-kind` (`deb`) beside it, `/usr/bin/gitvolt` as a symlink to it, the desktop
  entry, the AppStream metainfo and the icons below, and in `/usr/share/doc/gitvolt/` the
  DEP-5 `copyright` file, `LICENSE` and the notices.
- **Its dependencies:** `Depends` is what `dpkg-shlibdeps` finds for the binary, plus what it
  opens at run time: `libvulkan1`, `mesa-vulkan-drivers | vulkan-icd`, `libwayland-client0`, one of
  the UI fonts, and `git (>= 1:2.40)`. `Recommends` is EGL (`libegl1`, `libwayland-egl1`) and
  `libmpv2`. `check-deb.sh` checks those, that nothing of 1.x's Chromium is in the payload, the
  control fields, the desktop entry, the metainfo, the icons, `install-kind` and the notices. It
  needs `appstreamcli` and `desktop-file-validate`.
- **The Debian form of the version** (`scripts/version.py deb`): a SemVer pre-release's `-` becomes
  `~` (`0.1.0-alpha.1` → `0.1.0~alpha.1`), which sorts before `0.1.0`.
- **Versions:** a local build is `packaging/app.json`'s version with a build stamp,
  `<version>+<UTC time>.<commit>` (`scripts/package-version.sh`), so each build installs over the
  last. `GITVOLT_RELEASE_VERSION=<version> just package` builds the plain version, as the release
  workflow does; it must equal `packaging/app.json`'s. See [releasing.md](releasing.md).
- **Local packages are compressed fast:** zstd 3 for the `.deb`, the Arch package and the RPM
  (seconds each, and larger). Installing a zstd `.deb` needs dpkg 1.21.18 or later (Debian 12,
  Ubuntu 22.04). A release build (`GITVOLT_RELEASE_VERSION` set) compresses as the release ships:
  gzip 6 for the `.deb`, zstd -19 for the other two. `GITVOLT_PACKAGE_COMPRESSION=release` or
  `fast` picks one either way (`scripts/package-compression.sh`).
- **The scripts' self-tests** (`just test-scripts`, part of `just test`) run them on synthetic
  packages, with no release build: `test-check-deb.sh`, `test-package-meta.sh` (the metainfo and
  copyright generator, and the real metainfo when `appstreamcli` is installed),
  `test-package-arch.sh`, `test-package-rpm.sh`, `test-package-compression.sh`,
  `test-licenses.sh` and `test-version-order.sh`, among others. A test whose tool is missing
  (`dpkg-deb`, `appstreamcli`, `desktop-file-validate`) skips that part and exits 0.

### Software centres (AppStream)

Double-clicking a `.deb` opens it in the desktop's software centre. None of them reads the
package's AppStream file before it's installed:

- **GNOME Software** (50): its `dpkg` plugin runs `dpkg-deb -W` for `Package`, `Version`,
  `License`, `Installed-Size`, `Homepage` and `Description` (`plugins/dpkg/gs-plugin-dpkg.c`);
  its `packagekit` plugin asks PackageKit's `GetDetailsLocal`, whose apt backend always reports
  the license as `unknown` (`backends/apt/apt-job.cpp`, `emitPackageDetail`), and takes the app
  id from the shortest `.desktop` file name in the package (`file_to_app_get_files_cb`). An app
  without an icon then gets the generic `system-component-application`
  (`lib/gs-plugin-job-file-to-app.c`). It shows the name as the package name, `gitvolt`.
- **Ubuntu's App Center**: PackageKit's `GetDetailsLocal` only (`lib/deb/local_deb_model.dart`):
  the package name as the title, the summary and description, `Homepage`, and the license, which
  is `unknown` there too. Its local `.deb` page has no icon at all (`AppTitleBar.fromLocalDeb`).
- **KDE Discover**: PackageKit's `GetDetailsLocal` and `GetFilesLocal`
  (`LocalFilePKResource.cpp`); the file name as the name, the generic `applications-other` icon.

So for that page the control fields are what count: `package-deb.sh` writes `License: MIT` (not
a Debian field, but GNOME Software reads it), `Homepage`, and the short and long `Description`
from `packaging/app.json`. Once installed, the software centres read
`/usr/share/metainfo/com.gitvolt.desktop.metainfo.xml` (the id is `packaging/app.json`'s
`identifier`):

- It's generated by `scripts/package-meta.py` from
  `packaging/linux/com.gitvolt.desktop.metainfo.xml.in`: the releases (version and date)
  from CHANGELOG.md's dated sections, and the README screenshot by its raw GitHub URL at the
  newest release's tag.
- Its `<pkgname>` is the package's name, `gitvolt` in the `.deb`, the RPM and the Arch package.
  App Center and Discover match an installed component to its package by it, and GNOME Software
  finds the package to remove that way, since no distribution catalog lists GitVolt.
- Its `<replaces>` names GitBolt's id, `dev.gitbolt.desktop` (the app's name before 0.7.0), so software
  centres carry the listing over.
- The desktop entry keeps 1.x's name, `GitVolt.desktop` (from `packaging/linux/GitVolt.desktop.in`,
  `StartupWMClass=gitvolt`), so existing installs' dock pins and menu entries carry over; the
  metainfo's `<launchable>` names it.
- The icons are installed under the app id (`com.gitvolt.desktop.png` at 32 to 512 px, and
  `.svg`), which the desktop entry's `Icon=` and the metainfo name, and again as `gitvolt`, the
  names 1.x's package installed.
- `check-deb.sh` validates it (`appstreamcli validate --pedantic --no-net`) and checks it against
  the package: file name, launchable, icon, pkgname, license, and the newest release against the
  package's version.
- **Install and check:**
  1. Quit any running GitVolt that uses your config. With the single-instance guard, a running
     one would just be focused instead of the installed app starting.
  2. Run `sudo apt install ./target/release/bundle/deb/GitVolt_*_amd64.deb`, then launch
     GitVolt from the app menu. The file name carries a build stamp
     (`GitVolt_0.1.0+<UTC time>.<commit>_amd64.deb`, e.g. `0.1.0+202610051325.ab4dbf9e`), and
     `package-deb.sh` deletes older packages first, so the glob matches only the new one.
  3. Optionally, `GITVOLT_PID=<the app's pid> just bench` ([below](#just-bench-idle-cpu-and-memory-smoke)).
- **Remove it:** `sudo apt remove gitvolt`.

### Arch Linux package (`just check-arch-pkg`)

- `just package` turns the `.deb` into
  `target/release/bundle/arch/GitVolt-<ver>-1-x86_64.pkg.tar.zst` without makepkg
  (`scripts/package-arch.sh`; the Python helpers are in `scripts/arch-pkg.py`).
  - The payload is the `.deb`'s data member, path for path and mode for mode; the script checks
    that. The one addition is `/usr/share/licenses/gitvolt`, a symlink to the license notices in
    `/usr/share/doc/gitvolt`, and the one change is the AppStream metainfo's `<pkgname>`.
  - `license` lines: MIT, then the licenses in the notices' summaries (`arch-pkg.py licenses`).
  - `pkgver` is the `.deb` version with `+` turned into `.` (`0.1.0+202610051325.ab4dbf9e` →
    `0.1.0.202610051325.ab4dbf9e-1`), and a pre-release's `~` dropped (`0.1.0~alpha.1` →
    `0.1.0alpha.1-1`): pacman's `vercmp` would sort `0.1.0.alpha.1` after `0.1.0`. Every entry
    gets the build stamp's time, and so does `builddate`; `$SOURCE_DATE_EPOCH` overrides it (a
    release build has no stamp: the workflow sets it to the commit time, and a local one falls
    back to the `.deb`'s mtime).
  - `depend` lines come from the `.deb`'s `Depends` through the `DEB_TO_ARCH` table in
    `scripts/arch-pkg.py`, and `optdepend` lines from its `Recommends`. A Debian name the table
    doesn't know fails the build: add a row.
  - `.MTREE` is written in Python in the format makepkg's bsdtar uses (no bsdtar on Ubuntu).
- `scripts/test-package-arch.sh` checks the version and dependency mapping, mtree escaping, and a
  synthetic `.deb` through the whole script.
- `just check-arch-pkg` installs the package in a throwaway `archlinux:latest` Docker container
  (`--rm`; it needs Docker and the network, so `just package` doesn't run it). It runs
  `pacman -Syu`, then `pacman -U`, and checks `pacman -Qkk gitvolt`, that nothing of 1.x's Chromium
  is installed, the license notices, the AppStream metainfo, desktop entry and icons, `ldd` on the
  binary, and a headless launch (`scripts/launch-check.sh`: the window opens on Xvfb, with Mesa's
  software Vulkan, as `WM_CLASS gitvolt`, in GitVolt's own folders).
- `packaging/arch/PKGBUILD` is a template for a future `gitvolt-bin` AUR package that repackages
  the release `.deb`. The build doesn't use it.
- **Install on Arch:** `sudo pacman -U GitVolt-<ver>-1-x86_64.pkg.tar.zst`. **Remove:**
  `sudo pacman -R gitvolt`.

### RPM (`just check-rpm-pkg`)

- `just package` also turns the `.deb` into
  `target/release/bundle/rpm/GitVolt-<version>-1.x86_64.rpm` for Fedora and openSUSE, without
  rpmbuild (`scripts/package-rpm.sh`; `scripts/rpm-pkg.py` writes the package: the lead, the
  signature header with its digests, the header, and a zstd-compressed cpio payload, as rpmbuild
  does). It reads the package back and checks it against the `.deb` before keeping it.
  - The payload is the `.deb`'s, path for path and mode for mode, with the Arch package's two
    changes (the `/usr/share/licenses/gitvolt` symlink, and `<pkgname>`), `install-kind` saying
    `rpm`, and without the system's directories (`/usr`, `/usr/bin`, the icon theme's): the
    package owns only `/usr/share/GitVolt` and `/usr/share/doc/gitvolt`. Fedora's `/usr/bin` is
    mode 555, and owning a directory with another mode is a file conflict. A `.deb` directory in
    neither list fails the build (`OWNED_DIRS` and `SYSTEM_DIRS` in `rpm-pkg.py`).
  - The license notices are `%license` files: dnf installs them even with `tsflags=nodocs`.
  - `Requires` are what rpmbuild would generate: the libraries the ELF files need and the
    payload doesn't bring, with their symbol versions (`libxkbcommon.so.0()(64bit)`,
    `libc.so.6(GLIBC_2.34)(64bit)`, from `readelf`), so Fedora's and openSUSE's own package names
    don't matter. From the `.deb`'s `Depends` it adds `git-core >= 2.40`; its `Recommends` and
    the Vulkan driver are weak dependencies.
  - `Version` is the `.deb`'s (`0.1.0~alpha.1`, `0.1.0+202610051325.ab4dbf9e`): rpm sorts `~`
    before anything, as dpkg does, and `+` as a separator. `Release` is 1. The file name keeps
    the SemVer form of the `.deb`'s (`GitVolt-0.1.0-alpha.1-1.x86_64.rpm`). Times as in the Arch
    package.
  - It isn't signed (rpm reports `Signature: (none)`); dnf says it skipped the OpenPGP check of a
    local file, and zypper wants `--allow-unsigned-rpm`.
- `scripts/test-package-rpm.sh` checks the version and dependency mapping and a synthetic `.deb`
  through the whole script; `GITVOLT_TEST_DOCKER=1` adds rpm's own checks of the result in
  `fedora:latest`.
- `just check-rpm-pkg` installs the package in a throwaway `fedora:latest` Docker container: `rpm
  -K`, `dnf install` (every Requires resolved from Fedora's repositories), `rpm -V`, that nothing
  of 1.x's Chromium is installed, the license notices, `install-kind`, the AppStream metainfo,
  desktop entry and icons, `ldd`, the same headless launch as Arch's, and `dnf remove` leaving
  nothing behind.
- The release's `Requires` come from the Ubuntu 24.04 runner's libraries (glibc 2.39), so it
  needs Fedora 40 or later; openSUSE Tumbleweed installs it too. RHEL 9 (glibc 2.34) and
  openSUSE Leap 15 can't.
- **Install on Fedora:** `sudo dnf install ./GitVolt-<version>-1.x86_64.rpm`; on openSUSE,
  `sudo zypper install --allow-unsigned-rpm ./GitVolt-<version>-1.x86_64.rpm`. **Remove:**
  `sudo dnf remove gitvolt` (`sudo zypper remove gitvolt`).

### Upgrades and updates, in containers

- `just test-upgrade [deb|rpm|arch]` installs 1.8.1 (the last Chromium-based release, downloaded
  from its GitHub release and checked against its `SHA256SUMS`) in Ubuntu, Fedora and Arch
  containers, writes a user's 1.8.1 settings, then installs the packages from `just package` over
  it: the package manager upgrades `gitvolt` in place, nothing of 1.8.1's Chromium is left, the
  settings are kept, and the new app starts on them (`scripts/test-upgrade.sh`).
- `just test-update` installs the `.deb` (built with `GITVOLT_TEST_HOOKS=1 just package`: only
  such a packaged build reads the fake GitHub's address) in an Ubuntu container and lets the app update itself to a
  fictional newer release from a fake GitHub on 127.0.0.1 (`scripts/fake-releases.py`): the
  automatic check, the update dialog, Install and restart through apt, and the app started again
  (`scripts/test-update.sh`).

## `just bench` (idle CPU and memory smoke)

A small, non-gating check of the two performance budgets that need a live app: idle CPU and
memory. It runs `scripts/measure-idle.sh 60` and `scripts/measure-mem.sh` against a running
instance and prints each next to its budget (idle CPU < 1.5%, memory with 12 tabs < 650 MB). It
never fails on a number.

```
# the app process: a gitvolt-gpui (from target/) or gitvolt (installed) process that isn't a worker
GITVOLT_PID=$(for p in $(pgrep -x gitvolt-gpui); do grep -qaE -- '--(render|video)-worker' /proc/$p/cmdline || echo $p; done | head -1)
echo "$GITVOLT_PID"; GITVOLT_PID=$GITVOLT_PID just bench
```

- `GITVOLT_PID` is the instance's app process; it scopes the scripts to that instance and its
  workers (PDFs and diagrams, videos), which are its children and count with it
  (`scripts/proc-tree.sh`). Start the instance yourself (`just run-app`, with any throwaway XDG
  dirs you like), open the tabs to measure, and leave the window focused and idle for the 60 s.

## Windows

The app builds, runs and packages on Windows (x64). It draws with Direct3D 11.

- **To build:** Visual Studio's C++ build tools (MSVC) with a Windows SDK (a release build
  compiles GPUI's shaders with the SDK's `fxc.exe`; `GPUI_FXC_PATH` names another), Git for
  Windows and Node.
- **Build and run with cargo:** `cargo run -p gitvolt-gpui`, `cargo build --release -p
  gitvolt-gpui`. `just` runs recipes in PowerShell on Windows, and only `just package-windows` is
  meant for it.
- **A throwaway instance:** in debug builds, `GITVOLT_DEV_DIRS=<absolute dir>` puts the config,
  cache and data folders under that folder (Windows' Known Folders ignore the environment; set
  `TEMP` and `TMP` too for the single-instance and askpass files).
- **Videos** need mpv's `libmpv-2.dll` in a folder on `PATH` (mpv's own libmpv download); the app's
  advice links it.
- **The installers:** `just package-windows` (or `powershell -File scripts\package-windows.ps1`)
  builds the NSIS per-user installer and the per-machine MSI into
  `target\release\bundle\windows\`. Besides the above it needs Python 3 (`PYTHON` picks one),
  cargo-about 0.9.2, `ui\node_modules` (`npm ci` in `ui`) and the .NET SDK (WiX is a .NET tool);
  NSIS, WiX and rcedit are downloaded into `target\windows-tools` on first use.
  [docs/releasing.md](releasing.md) has the details, the versions and the signing hook.
- **On GitHub's runners:** `.github/workflows/platforms.yml` (see [macOS](#macos)) builds the app
  on Windows, runs clippy and its tests, and takes screenshots of it on the runner's desktop.

## macOS

The app builds and runs on macOS (Apple Silicon checked, macOS 12 or later). It draws with Metal.

- **To build:** Xcode's command line tools, and the Metal shader compiler: GPUI's build compiles
  its shaders with `xcrun metal`, which comes with Xcode (install Xcode and select it with
  `xcode-select` if `xcrun metal` isn't found). Node, for `ui/node_modules`.
- **Run it** like on Linux: `cargo run -p gitvolt-gpui` (or `just dev`); a bare binary starts,
  no bundle needed. A debug build takes `GITVOLT_DEV_DIRS` too. The single-instance and askpass
  sockets are in `$TMPDIR`.
- **Videos** need Homebrew's mpv (`brew install mpv`): the app looks for libmpv by the loader's
  search, then in `/opt/homebrew/lib` and `/usr/local/lib`.
- **The package:** `just package-macos` builds `GitVolt.app` by hand (no bundler) and
  `target/release/bundle/dmg/GitVolt_<version>_aarch64.dmg`, then checks both
  (`scripts/package-macos.sh`; docs/releasing.md, "macOS disk image"). It needs jq, cargo-about and
  `ui/node_modules`. Without `GITVOLT_MACOS_SIGNING_IDENTITY` the app is signed ad hoc.
- **No Mac at hand:** `.github/workflows/platforms.yml` ("macOS and Windows"; on demand: add the
  label `gpui-ci` to a pull request, or push to the `gpui-platforms` branch with `[gpui ci]` in the
  head commit's message) builds the app on macOS and Windows, runs clippy and the app's tests (on
  macOS also the core's, the forge's and the harness's), and runs
  `crates/gitvolt-gpui/tools/smoke.sh`: a debug build on a fictional repository, a screenshot of
  each view, and a merge request on the harness's fake forge (`gpui-screenshots-<os>`). A release
  workflow's dry run builds the `.dmg` and installs it over 1.8.1's on a fresh Mac
  ([docs/releasing.md](releasing.md#dry-run)).
