# Contributing to GitVolt

Thanks for helping. This file covers how to build and test a change, the rules every change
follows, and how to report a bug. For how the code is organized, read
[ARCHITECTURE.md](ARCHITECTURE.md) first.

## Getting set up

Follow [docs/dev-setup.md](docs/dev-setup.md): the toolchain and your platform's build
dependencies. Then install the web UI's dependencies once with `cd ui && npm ci`: its tests, the
e2e suite and the demo need them, and so does `just licenses` (the app embeds data from some of
those packages).

GitVolt has two UIs over one core: the desktop app, native and drawn with GPUI
(`crates/gitvolt-gpui`), and the web UI (`ui/`), which is the website's demo and what the e2e suite
drives. A user-facing change lands in both, each with its own tests ([AGENTS.md](AGENTS.md)). After one,
`just parity-strings` lists the web UI's texts the native app hasn't: fix each, or add it to
`scripts/parity-strings-known.txt` with why.

## Building, running and testing

| Command | What it does |
|---|---|
| `just dev [repo]` | Runs the desktop app from source (a debug build of `crates/gitvolt-gpui`), optionally opening `repo`. It keeps its own `gitvolt-gpui` folders, apart from an installed GitVolt's |
| `just build-app`, `just run-app [repo]` | Builds the release binary (`target/release/gitvolt-gpui`, unpackaged), then runs it |
| `just playground` | Builds throwaway repositories to try the app on (Orbital, basic, sync, conflicts, …) in `~/gitvolt-playground`; more in [docs/playground.md](docs/playground.md) |
| `just test` | The Rust tests (the native UI's included), the web UI's unit tests, the website demo's and the website's tests (needs the wasm toolchain, see [docs/dev-setup.md](docs/dev-setup.md)) and the script tests |
| `just test-rust` | The Rust tests, with cargo-nextest when it's installed |
| `just test-ui` | All the web UI's unit tests (vitest) |
| `just test-ui-changed` | Only the vitest files related to what your branch changed: a quick check while you work |
| `just test-demo` | The website demo's vitest suites: builds its wasm, then runs them, the parity suite included |
| `just test-scripts` | The self-tests of the packaging, release, licensing and website scripts in `scripts/` (synthetic packages; a missing tool skips its test) |
| `just e2e-demo` | The Playwright smoke test of the demo build |
| `just demo-data` | Rebuilds the website demo's repositories into `site/demo-data` (a repo whose content didn't change keeps its bundle); see [docs/playground.md](docs/playground.md) |
| `just orbital-test [ref]` | Optional: builds Orbital, checks `ref` out and runs its own crates' tests (needs crates.io) |
| `just demo-build` | Builds the website demo into `site/dist/demo` |
| `just site-build` | Builds the website's landing page into `site/dist` and checks it (needs `cd site && npm ci` once) |
| `just site-dev` | Serves the website's page with the last demo build, at http://localhost:1430 |
| `just test-site` | The website's unit tests |
| `just e2e-site` | The website's Playwright checks |
| `just site-shots` | Retakes the website's screenshots from the demo build (on demand; commit the result) |
| `just site-pages` | Builds the website as GitHub Pages serves it into `site/dist` (the page, the demo, the 404 page) and checks it: links, no third-party requests, sizes; see [docs/website.md](docs/website.md) |
| `just e2e [args]` | The Playwright smoke suite: the web UI against the test harness; arguments go to Playwright (`just e2e e2e/smoke.spec.ts`) |
| `just visual` | The native app's pixel goldens and probes, in a pinned container (below); `GITVOLT_UPDATE_GOLDENS=1 just visual` rewrites the goldens |
| `just lint` | `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `tsc --noEmit` in `ui/` and `site/` |
| `just licenses` | The app's third-party notices into `target/licenses`; fails on a license outside the allow-list ([docs/licensing.md](docs/licensing.md)) |
| `just package` | The Linux packages (`.deb`, Arch, RPM); `just package-windows` and `just package-macos` on those systems ([docs/releasing.md](docs/releasing.md)) |
| `just parity-strings` | Looks up every text the web UI shows (labels, tooltips, toasts) in the native app; what it lacks goes in `target/parity-strings.md` |
| `just gen-types` | Regenerates the TypeScript types in `ui/src/api/gen/` and `ui/src/demo/gen/` from the Rust types |

With [cargo-nextest](https://nexte.st) installed, you can run part of the Rust suite:
`cargo nextest run --workspace --lib -E 'package(gitvolt-core)'`, the native UI's tests with
`cargo nextest run --workspace --bin gitvolt-gpui`, or one area of the harness's integration tests with
`cargo nextest run --workspace --test it -E 'test(/^forge_stacks::/)'`. `--workspace` with a target rather than `-p`:
[Build and test speed](docs/dev-setup.md#build-and-test-speed) says why.

**Fixture repositories are cached.** Each named fixture (`gitvolt_core::testing::fixtures`) is
built once into `target/fixture-cache/`, keyed on the `testing` module's source and the git
program, and every test (and `gitvolt-harness fixture`) gets a copy of it. Set
`GITVOLT_FIXTURE_CACHE=0` to build them fresh, for instance while you debug a fixture.

**A test repository's plain steps run no git.** Processes are what the Rust suite spends its time on, on
Windows most of all. `TestRepo::git` does the commonest steps (`add`, `commit -q -m`, `config`, `rev-parse`,
`switch`, a push to `add_origin`'s repository) in the test's own process, when the result is git's to the byte
(`gitvolt_core::testing`'s `quick.rs`, which leaves everything else to git). Write such a step as the other tests
spell it and it's fast; `GITVOLT_TEST_REAL_GIT=1` gives them all to git, if you suspect one.

**Both object formats.** `TestRepo::both()` gives a SHA-1 repository and a SHA-256 one, for a test that
must hold in both (`crates/gitvolt-core/src/api/tests/formats.rs`). The whole suite runs on SHA-256
repositories with `GIT_DEFAULT_HASH=sha256`: spell an id a test makes up with `made_up_oid`, not as 40
characters.

**Pick the cheapest test layer that proves the behavior.** A rule in the core gets a Rust unit
test. In the native UI, pure logic gets a unit test, a view or its input a GPUI test
(`TestAppContext`), and a write a `#[tokio::test]` through a real `Api` on a throwaway repository
(`crates/gitvolt-gpui/README.md`). In the web UI, a component's logic or rendering gets a vitest
test. Playwright is for what only a browser over the real core can show, and the e2e suite is a
smoke set, not where a feature's behaviour is tested.

**vitest runs `.ts` tests in plain Node and `.tsx` tests in happy-dom.** Node starts several times
faster, so keep logic in `.ts` tests. A `.ts` test that needs a DOM (`document`, `localStorage`, a
store that touches them) says so on its first line: `// @vitest-environment happy-dom`. A test
that needs something only jsdom does says `// @vitest-environment jsdom` instead.

**The e2e suite is a smoke set, kept small.** A few tests on Chromium, under a minute on one
worker: one path through the app (open a repository, a commit and its diff, stage and commit, a
merge request on the fake forge) and the Content Security Policy (`ui/e2e/csp.spec.ts`). Add to it
only what nothing else can show, as a `test.step` of an existing test rather than a new page load;
a feature's cases go to vitest, the core's Rust tests (the harness's `tests/it/` against the fake
forge) or the native UI's.

**What a frame paints is tested in two tiers.** Scene checks run with the rest (`crates/gitvolt-gpui/src/visual.rs`):
a test reads the frame's quads and sprites in device pixels, at 1, 1.2, 1.25 and 1.5x and several scroll offsets, and
asserts what a paint bug breaks (a menu drawn over a panel, repeated marks one size, a 1 px line one device pixel thick,
an icon inside its box). Prefer one of these for a paint fix. **Pixel goldens** (`just visual`, `src/visual/pixels.rs`)
cover what only pixels show: a few key screens at 125 % (the graph, a split diff, an MR view, a menu over the reveal
panel) compared with PNGs in `crates/gitvolt-gpui/tests/goldens` (±2 per channel, a handful of pixels), and exact
probes such as an image's edge against the atlas's next one. They run GPUI's wgpu renderer on Mesa's lavapipe in a
container pinned to one Mesa (`tools/visual/Containerfile`), with the bundled font only, so they're Linux only and not
part of `just test`. Run `just visual` when you change how something is drawn; a mismatch prints a `file://` page with
the golden, what was drawn and their difference side by side. When the change is meant, rewrite the goldens with
`GITVOLT_UPDATE_GOLDENS=1 just visual`, look at the new PNGs, and commit them with the change. A new key screen is a
`golden_`-named test marked `#[ignore = "pixels: just visual"]` next to its view's tests.

If your change touches a type that crosses the Rust/TypeScript boundary, run `just gen-types` and
commit the regenerated files. Before you open a pull request, run `just lint` and `just test`,
and `just e2e` when you changed the web UI (`ui/`).

## Ground rules for tests

- **Fixtures are fictional.** Names, emails, hosts and project paths in tests are made up
  (`example.com` addresses, `gitlab.example.com`). Never use a real person, or a real host or
  repository.
- **Tests never touch the real keyring or a real forge.** Forge tests talk only to the harness's
  fake GitHub/GitLab, and tokens go in a token store inside a temporary directory, never the
  system Secret Service. Git in tests runs with the isolated environment from
  `gitvolt_core::testing`, never your own config, credentials or ssh agent.
- **Tokens never appear** in logs, error messages, the UI, test output, snapshots or committed
  fixtures. Use obviously fake tokens (`glpat-FAKE-…`, `ghp_FAKE-…`), or build real-looking ones at
  run time.
- **Secret scanning.** `.gitleaks.toml` holds the repository's [gitleaks](https://github.com/gitleaks/gitleaks)
  configuration: the default rules, plus an allowlist for known false positives. Run
  `gitleaks git` from the repository root before you push (it reads `.gitleaks.toml` from there).
  If it flags a test value that isn't a secret, change the value rather than widening the
  allowlist.

## Code style

- Match the code around you: its naming, structure and level of detail.
- Don't add comments that restate the code. A comment says why, or what isn't obvious.
- Rust is formatted by `cargo fmt --all` (`rustfmt.toml`: 120 columns) and must pass
  `cargo clippy --workspace --all-targets -- -D warnings`; TypeScript (`ui/`, `site/`) must pass
  `tsc --noEmit`. `just lint` checks them all.
- Every write to a repository goes through the write pipeline (`run_write`, see
  [ARCHITECTURE.md](ARCHITECTURE.md#writes)). A new write method is listed in `WRITE_METHODS` in
  `crates/gitvolt-core/src/api/tests/never_writes.rs`; a new read gets a sample in the API test
  that checks reads never write (beyond refreshing the index's stat info, as git does).
- A new request is a `Request` variant (`crates/gitvolt-core/src/api/request.rs`) and a row in
  the router's `routes!` table (`api/router.rs`) that declares its reply type:
  `MyRead { repo, path } -> MyPayload => self.my_read(repo, path).await,`. The compiler holds the
  handler to that type, and `just gen-types` puts it in `RequestReplies`, which types the web UI's
  `call('myRead', …)` and the website demo's handler. The native app sends the same request
  through `Api::dispatch`.
- An idle GitVolt uses no CPU, so animations are held to a budget. In the native app, what turns
  goes through `ui::spin::spinner`, never GPUI's `with_animation` (a frame of the whole window at
  the display's rate), and nothing requests frames or runs a timer while nothing changes. In the
  web UI:
  - An animation that never ends (`infinite`) is only for work in progress (a spinner while an
    operation runs), and animates only `transform` or `opacity`. The compositor runs those alone;
    anything else (`box-shadow`, colours, sizes) restyles and repaints on the main thread every
    frame. The update pill's endless `box-shadow` glow cost about 130 ms of main-thread time per
    second at 60 Hz (twice that at 120 Hz), with the app otherwise idle; a spinner costs about 3.
    `ui/src/theme/animations.css.test.ts` fails on an infinite animation of anything else.
  - A spinner uses the shared `spinner-turns` keyframes (`animation: spinner-turns 60s linear
    infinite`, sixty turns an iteration). Every iteration fires `animationiteration`, which React
    listens for, and Chromium then runs main-thread frames around it: a turn per iteration cost
    about 5 of them a second, however compositor-only the turn.
  - A spinner for work outside GitVolt (a forge pipeline) pauses while the window is in the
    background: `[data-window-blurred] … { animation-play-state: paused; }` (`ui/src/ui/windowBlur.ts`).
  - A decorative effect (a glow, a pulse) plays a few times, then stops.
  - A `requestAnimationFrame` or `setInterval` loop stops when there's nothing left to follow:
    one that waits on animations ignores the ones that never end (`settling` in
    `ui/src/tabs/GroupLines.tsx`).

## Commit messages

Look at `git log` for the style: a short summary line in sentence case, with no trailing period,
saying what the change does ("Move the WebKitGTK spike write-up to
docs/decisions/cef-over-webkitgtk.md"). An `area:` prefix is fine when it helps
("dev-setup: …"). Add a body when the reason for the change isn't obvious from the summary.

## Releasing

`just release <version>` prepares the release commit and tag, and pushing the tag builds the
packages into a draft GitHub release. [docs/releasing.md](docs/releasing.md) has the steps, the
version rules and the dry run.

## Licensing

GitVolt is MIT licensed (see [LICENSE](LICENSE)). By contributing, you agree that your
contribution is licensed under the same terms.

The packages ship the license notices of the third-party code they contain (the Rust crates, and
the npm packages the app embeds data from); the website demo carries its own. They're generated
at build time, never committed. When you add or upgrade a dependency, check its license: `just
licenses` for the app, the web UI's build for its bundle; both fail on a license outside the
allow-list ([docs/licensing.md](docs/licensing.md)).

## Reporting bugs

Open an issue on GitHub with:
- what you did, what you expected, and what happened instead;
- your OS (on Linux, the distribution and desktop), how you installed GitVolt (`.deb`, `.rpm`,
  Arch package, Windows installer or MSI, `.dmg`, or built from source), and your git version;
- the diagnostics: Help → Debug…, then **Copy diagnostics**, and paste the text. It holds the
  GitVolt, git and OS versions and your settings, with secrets removed;
- for a crash or an error, the relevant part of the log file. Logs are in
  `~/.cache/gitvolt/logs/` (under `$XDG_CACHE_HOME` if you set it), `%LOCALAPPDATA%\gitvolt\logs`
  on Windows and `~/Library/Caches/GitVolt/logs` on macOS; **Open logs folder** in
  Settings › Advanced opens it. For more detail, turn on Settings › Advanced › Debug logging and
  reproduce the problem.

GitVolt keeps tokens out of its logs and diagnostics, but they can contain repository paths,
branch names and remote URLs. Read them before you post, and remove anything you don't want public.

Please report security issues privately, not as public issues.
