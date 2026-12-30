# Notes for AI coding agents

GitVolt is a desktop Git client: a Rust core (`crates/`) with two UIs over it, the desktop app's,
native and drawn with GPUI (`crates/gitvolt-gpui`), and a React one (`ui/`), the website's live demo
and the e2e suite's target (1.x shipped it in Tauri on Chromium). Read these before changing anything
substantial:

- [ARCHITECTURE.md](ARCHITECTURE.md): how the pieces fit, and where things live.
- [CONTRIBUTING.md](CONTRIBUTING.md): building, testing, test ground rules, commit style.
- [docs/dev-setup.md](docs/dev-setup.md): machine setup and each platform's build dependencies.
- [SECURITY.md](SECURITY.md) and [PRIVACY.md](PRIVACY.md): the guarantees your change must keep.
- [docs/licensing.md](docs/licensing.md) and [docs/releasing.md](docs/releasing.md) when you
  touch dependencies or packaging.
- [docs/decisions/gpui-rewrite.md](docs/decisions/gpui-rewrite.md) before touching the native UI.

## Two UIs, kept in step

- **The native UI is the desktop app** (2.0 on). Its packages are built from `crates/gitvolt-gpui`.
- **The web UI stays.** It is the website's live demo (`ui/src/demo`, `just demo-build`) and what
  the harness's e2e smoke suite drives (`ui/e2e/`), so it keeps working, and keeps being tested.
- **A user-facing change lands in both,** with the same behaviour, text, tooltips and keys, each
  with its own tests. Where one can't follow the other, say why in the decisions doc: "Differences
  from the web UI", or "Better than the web UI, on purpose" for a deliberate improvement.
- **Run `just parity-strings` after a user-facing change:** it lists the web UI's texts the native app
  lacks. Fix each, or add it to `scripts/parity-strings-known.txt` with the reason.

## Working rules

- **Match the surrounding code.** Its naming, idioms and comment density. Keep comments for the
  non-obvious "why".
- **Prove it with the cheapest test layer.** Unit tests (vitest, nextest) first. The e2e suite
  is a smoke set (a few Chromium tests, under a minute): add to it only what nothing else can
  show, as a `test.step` of an existing test rather than a new page load. Run `just e2e` when
  `ui/` changed.
- **Run the narrow checks while iterating, the full ones before you finish:**
  - `just test-ui-changed`; `cargo nextest run --workspace` with `--bin gitvolt-gpui` (the app), `--lib -E
    'package(gitvolt-core)'` or `--test it` (the harness): `-p <crate>` rebuilds the dependencies with other features;
  - then `cargo fmt --all`, `just test`, `cargo clippy --workspace --all-targets -- -D warnings`, and
    `cd ui && npx tsc --noEmit`.
- **Changed a Rust type the UI uses?** Run `just gen-types` and commit the regenerated
  `ui/src/api/gen/` and `ui/src/demo/gen/` files.
- **Leave `CARGO_INCREMENTAL` unset.** Setting it to `1` breaks sccache, and `0` makes rebuilds
  slow. The harness's integration tests are one binary, `crates/gitvolt-harness/tests/it/`.
- **Running e2e from parallel worktrees?** Give each one its own `GITVOLT_E2E_PORT_BASE`.

## Things that will bite you

- **Fixtures are fictional:** no real people, emails, hosts, repos or MR numbers.
- **Tests never use the real keyring or a real forge;** use the harness's fake forge.
- **Tokens never appear** in logs, errors, UI, test output or fixtures.
- **Writes go through the `git` CLI** (hooks, config and credentials must behave as in a
  terminal). In process, only objects may be written (`write/objects.rs`), never refs, the index or
  files. Never pass `-c user.*` or otherwise override the user's git identity.
- **The network is the core's alone.** The native app has no webview: anything that needs the
  network goes through `gitvolt-core` or `gitvolt-forge`, and a new remote resource needs a
  PRIVACY.md update.
- **Repository content a parser can't be bounded from the inside runs in a worker process**
  (PDFs, Mermaid, videos: `crates/gitvolt-gpui/src/worker.rs`, `media/mpv`), memory-capped and
  killed past its time (SECURITY.md). A new such format goes there too, not in the app process.
- **The web UI runs under a Content Security Policy** (`ui/csp.json`), in the demo and the e2e
  build alike; it never fetches from another origin.
- **Dependencies are license-checked at build time** (`just licenses`). A new dependency must be
  under an allowed license; copyleft is refused.
- **Stage files explicitly** (`git add <paths>`), never `git add -A`.
- **Keep main's history linear.** Squash-merge a branch or round of work into main as one commit
  with a summary message (`git merge --squash`); no merge commits.

## UI conventions

- **Destructive or irreversible actions arm in place:** the first click arms the control (its
  label says what the second click does, in red if destructive), the second click runs it, and
  clicking elsewhere or Esc cancels. No timers, and no modal dialogs.
- **A bulk destructive action (several branches at once) confirms in a modal that lists everything it will do,**
  the one exception to arming in place: its red button names the exact action, and the keyboard starts on Cancel.
- **Input goes where the click was, not in a dialog over the window.** One name is typed in place (the row, the chip, the
  list that's open); a small form opens in a panel at its control or in its menu's place (`ui/modal/panel.rs`,
  `ui/src/ui/FormPanel.tsx`), without a shade.
- **Other popovers are for real choices only,** or for actions started from the keyboard.
- **No layout shift:** loading and armed states reserve or overlay their own space.
- **Every action is reachable by keyboard.** New shortcuts go in the shortcuts registry, so the
  Keyboard Shortcuts panel lists them.
- **An idle app costs nothing.** No animation that never ends unless something is working (a
  spinner while an op runs), and then only `transform` or `opacity`, which the compositor runs
  alone. A decorative effect plays a few times and stops. No `requestAnimationFrame` or
  `setInterval` loop that keeps running while nothing changes. See CONTRIBUTING.md › Code style.
