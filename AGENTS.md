# Notes for AI coding agents

GitVolt is a desktop Git client: a Rust core (`crates/`) with two UIs over it, a native one drawn
with GPUI (`crates/gitvolt-gpui`) and a React one (`ui/`), shipped until 2.0 in Tauri on the Chromium
(CEF) runtime. Read these before changing anything substantial:

- [ARCHITECTURE.md](ARCHITECTURE.md): how the pieces fit, and where things live.
- [CONTRIBUTING.md](CONTRIBUTING.md): building, testing, test ground rules, commit style.
- [docs/dev-setup.md](docs/dev-setup.md): machine setup, including the Chromium sandbox helper.
- [SECURITY.md](SECURITY.md) and [PRIVACY.md](PRIVACY.md): the guarantees your change must keep.
- [docs/licensing.md](docs/licensing.md) and [docs/releasing.md](docs/releasing.md) when you
  touch dependencies or packaging.
- [docs/decisions/gpui-rewrite.md](docs/decisions/gpui-rewrite.md) before touching the native UI.

## Two UIs, kept in step

- **The native UI becomes the desktop app at 2.0.** The CEF shell (`crates/gitvolt-app`,
  `vendor/tauri-runtime-cef`) is expected to go then.
- **The web UI stays.** It is the website's live demo (`ui/src/demo`, `just demo-build`), so it
  keeps working, and keeps being tested, after the CEF app is gone.
- **A user-facing change lands in both,** with the same behaviour, text, tooltips and keys, each
  with its own tests. Where one can't follow the other, say why in the decisions doc: "Differences
  from the web UI", or "Better than the web UI, on purpose" for a deliberate improvement.

## Working rules

- **Match the surrounding code.** Its naming, idioms and comment density. Keep comments for the
  non-obvious "why".
- **Prove it with the cheapest test layer.** Unit tests (vitest, nextest) first. Add an e2e test
  only when nothing else can show the behaviour, and fit it into an existing spec as a
  `test.step` rather than a new page load, so the suite stays fast.
- **Run the narrow checks while iterating, the full ones before you finish:**
  - `just test-ui-changed`, `cargo nextest run -p <crate>`;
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
  terminal). Never pass `-c user.*` or otherwise override the user's git identity.
- **The webview is locked down:**
  - a strict Content Security Policy (`crates/gitvolt-app/tauri.conf.json`);
  - Chromium can't resolve any host name except localhost.

  Anything that needs the network goes through the Rust core, and a new remote resource needs
  an explicit exception and a PRIVACY.md update.
- **Dependencies are license-checked at build time** (`just licenses`). A new dependency must be
  under an allowed license; copyleft is refused.
- **Stage files explicitly** (`git add <paths>`), never `git add -A`.
- **Keep main's history linear.** Squash-merge a branch or round of work into main as one commit
  with a summary message (`git merge --squash`); no merge commits. The one exception is the native
  UI's branch (`gpui-rewrite`, PR #25): it lands by fast-forward, keeping its commits.

## UI conventions

- **Destructive or irreversible actions arm in place:** the first click arms the control (its
  label says what the second click does, in red if destructive), the second click runs it, and
  clicking elsewhere or Esc cancels. No timers, and no modal dialogs.
- **Popovers are for real choices only,** or for actions started from the keyboard.
- **No layout shift:** loading and armed states reserve or overlay their own space.
- **Every action is reachable by keyboard.** New shortcuts go in the shortcuts registry, so the
  Keyboard Shortcuts panel lists them.
- **An idle app costs nothing.** No animation that never ends unless something is working (a
  spinner while an op runs), and then only `transform` or `opacity`, which the compositor runs
  alone. A decorative effect plays a few times and stops. No `requestAnimationFrame` or
  `setInterval` loop that keeps running while nothing changes. See CONTRIBUTING.md › Code style.
