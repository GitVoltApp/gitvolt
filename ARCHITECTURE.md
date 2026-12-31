# Architecture

This is a map of how GitVolt is put together, for anyone about to change it. It describes what
the code does today; when the two disagree, the code wins, and this file should be fixed.

GitVolt is a desktop app for Linux, Windows and macOS: a Rust core that does all the git work,
and a native UI drawn with GPUI (Zed's UI framework) in the same process. A second UI, the React
one in `ui/`, makes the same requests from a browser: it's the website's live demo and what the
end-to-end suite drives. (1.x shipped that UI in Tauri on Chromium; 2.0 is the native app.)

```
┌──────────────────────────── gitvolt (one process) ─────────────────────────────┐
│                                                                                │
│  gitvolt-gpui  the window: GPUI on Vulkan, Metal or Direct3D 11                │
│    Api::dispatch(Request)  ──►                ◄── EventBus (AppEvent)          │
│  ──────────────────────────────────────────────────────────────────────────    │
│  gitvolt-core  Api::dispatch(Request) · event bus · reads · write pipeline     │
│                watcher · graph layout · settings · journal · askpass · updates │
│  gitvolt-forge GitHub / GitLab / Forgejo providers · HTTP · token store        │
│                                                                                │
└──────┬─────────────────────┬───────────────────────────┬─────────────┬─────────┘
       │ gix (in-process)    │ git CLI (child process)   │ HTTPS       │ pipes
       ▼                     ▼                           ▼             ▼
   .git objects/refs   hooks, config, credentials   the forges    workers: PDFs,
                                                                  diagrams, videos
```

## Crates and the UIs

The Cargo workspace's crates are under `crates/`; the web UI is a separate npm project in `ui/`.

**`gitvolt-core`** owns everything a git client does, with no UI dependency. Its entry point is
`Api` (`src/api.rs`): one `Request` enum of every method a UI can call (`api/request.rs`), and
one `call` that answers it through a router (`api/router.rs`) to the handlers, grouped by domain
in `api/` (`reads.rs`, `writes.rs`, `forge.rs`, `openers.rs`, `app.rs`, `repos.rs`). Around that: repository reads (`walk.rs`, `snapshot.rs`, `details.rs`,
`diff.rs`, `history.rs`, …), the graph layout (`graph/`), the write pipeline (`write/`) and its
undo journal (`journal/`), the file watcher (`watch.rs`), the event bus (`events.rs`), settings and
profiles (`settings.rs`), askpass (`askpass.rs`), log files (`logging.rs`), the single-instance
guard (`instance.rs`), updates (`updates/`), and the forge layer's
contract (`forge/`: the normalized types the UI sees, the `ForgeProvider` trait, the hub that holds
accounts, the cache). Core never speaks HTTP; it defines traits that the other crates implement.

**`gitvolt-forge`** implements that contract for real forges: `github.rs` (GitHub REST, and GraphQL where REST lacks it),
`gitlab.rs` (GitLab REST v4), `forgejo.rs` (Forgejo's API v1, Gitea's), one HTTP client per account (`http.rs`), the token store
(`tokens.rs`), avatar and Markdown-image fetching, and Gravatar (`gravatar.rs`). It depends on core,
never the other way round. Each provider's file holds its struct and the `ForgeProvider` impl; the
longer methods are in the same areas under its folder: `client.rs` (the token's user, the
repository, paging, GraphQL), `users.rs` (avatars, people), `pulls.rs`, `reviews.rs`, `checks.rs`,
and `json.rs` (the forge's JSON → core's types). `http/` holds `media.rs` (images, videos,
downloads) and `response.rs` (rate-limit and `Link` headers, error bodies).

**`gitvolt-gpui`** is the desktop app: the binary `gitvolt-gpui`, which the packages install as
`gitvolt`, `GitVolt.exe` or `GitVolt.app`. `main.rs` builds the `Api` with the real
implementations (system openers, Gravatar, the forge connector, the keyring token store, the
update source), claims the single instance, starts askpass and the update checks, and opens the
window. `GitVolt` (`app.rs`) holds the tabs and draws everything from them. It calls the core in
process: a request runs on a tokio runtime and its answer comes back to GPUI's thread; the event
bus is one subscription (`GitVolt::listen`). Each feature is a port of the web UI's, in a module
of its own:

- `ui/`: the shared widgets: text input, menus, tooltips, arming in place, pickers, modals,
  popovers, toasts, scrollbars.
- `commands.rs`: the one table of actions, which the palette, the hamburger menu, the chords and
  the toolbar's tooltips read; `shortcuts.rs`, the Keyboard Shortcuts panel.
- `write.rs`: the port of the web UI's `runWrite`. A write is a `Request` like the web UI's, so
  the core's pipeline and journal apply; a question from the core arms the control it came from.
- `graph.rs`, `sidebar/`, `details/`, `wip/`, `forge/`, `settings/` (`pages.rs`, one row per
  setting; `effects.rs`, what a change does), `chrome.rs` (the title bar), `updates.rs`,
  `about.rs`, `spell.rs`.
- `diff/`: its own diff editor, laid out with Monaco's metrics, and a TextMate tokenizer on
  Oniguruma (`diff/textmate.rs`) with Shiki's grammars and themes, so a file gets the web UI's
  colours. `md/` renders Markdown; `pdf.rs`, `media/` (sounds, videos, fonts) and `delimited.rs`
  (CSV and TSV) are the other previews.
- `theme.rs`: every token of the web UI's `tokens.css` by its name, and the editor's colours.
- `assets/`: what the binary embeds. `assets/generate.mjs` makes it from the web UI's npm
  packages (grammars, editor themes, icons, emoji), so both UIs draw the same;
  `assets/fonts/` holds the bundled fonts as their projects release them (JetBrains Mono, Ubuntu Sans), and
  `assets/dictionaries/` the spell check's.
- `tools/`: scripted and real-input runs, screenshots, the flow suite, the fake-forge lab.

`crates/gitvolt-gpui/README.md` ("How it's put together") is the crate's map, and
[docs/decisions/gpui-rewrite.md](docs/decisions/gpui-rewrite.md) says what differs from the web UI
and why.

**Window chrome** (`chrome.rs`, the port of `ui/src/chrome/`). Settings › Appearance › Title bar
picks the frame: System keeps the desktop's, GitVolt's own draws a title bar above the tab bar
with the window buttons as the desktop lays them out, and Combined makes the tab bar the title
bar. An X11 session keeps the system's. It's read when the window is built, so a change waits for
a restart (Restart GitVolt, there). In a browser (the harness, the website demo) the web UI has
no title bar, and ☰ stays in the tab bar.

**`gitvolt-harness`** serves the same `Api` over a WebSocket so the web UI can run in a plain
browser, and adds a fake GitHub/GitLab/Forgejo, fixture repositories and test-only routes. It's what
the Playwright suite drives; see [Testing](#testing).

**`gitvolt-agent`** is the core on a remote machine or in a container, answering the same
`Request`s over its stdin and stdout (`gitvolt-agent --stdio`, at the far end of `ssh` or
`docker exec -i`). It builds the core without its `desktop` feature, the routes only the app serves
(the forge, settings, openers, updates). **`gitvolt-remote`** is the pipe both ends share (frames,
compression, the hello), the app's client, `AgentClient`, and the bootstrap that uploads and starts
the agent through the system's `ssh` or `docker exec -i` (`bootstrap.rs`, `bootstrap.sh`); the app
downloads the agent from the agent's own release (`gitvolt-core`'s `updates/agent.rs`; the agent has
its own version and `agent/v<version>` tags, and the app pins one in `packaging/agent.json`), checked
against the SHA-256 its build carries. Nothing in the app uses them yet; see
[docs/decisions/remote-agent.md](docs/decisions/remote-agent.md).

**`gitvolt-graph`** is the graph's pure pipeline: the walk's order, the pinned trunk, the WIP rows,
the lane layout and the labels, from plain data (`GraphInput`) to `GraphPayload`, with no gix and no
I/O. Core reads the repository with gix and calls it (`snapshot.rs`); **`gitvolt-graph-wasm`**
compiles it to WebAssembly (`just demo-wasm`) for the website demo, whose in-browser backend
(`ui/src/demo/`: `DemoTransport` over isomorphic-git) answers the UI's requests from repository
bundles. Its writes run on the same in-memory repositories: a sequencer for rebases, cherry-picks
and reverts built on a three-way tree merge, and fetch and push between in-memory git dirs (a remote
that isn't one is "Not in the demo"). A fake GitLab in the page holds the harness fake forge's data
and answers as the GitLab provider maps them. It also acts on the bundle's in-memory origin: a merge
or GitLab's rebase writes commits there, and a push to an MR's branch moves the MR and runs its
pipeline. A scripted teammate pushes one commit to Orbital's origin, so a fetch has something to
bring in. Nothing the demo does reaches the network. The demo's parity suite compares its answers
to the core's (`just demo-golden`); the forge's effects on the origin are off there, since the
harness's fake forge has none.

**`site/`** is the website: one static page (Vite, plain TypeScript and CSS) that embeds the demo
build in an iframe in its hero. Its features and GitKraken table are generated from README.md, and
its downloads from `site/data/release.json`, at build time; its screenshots come from the demo
build (`just site-shots`).

**`ui/`** is the web UI: React 19, TypeScript and Vite, with zustand for state. It's the website's
demo and the e2e suite's target, and the reference the native UI ports from: a user-facing change
lands in both (AGENTS.md). It runs under a Content Security Policy, `ui/csp.json`: a `<meta>` in
the demo, a header in the e2e build. It's organized by feature
(`graph/`, `diff/`, `stage/`, `forge/`, `markdown/`, `settings/`, …). Each feature module
registers its actions, menus and UI slots at import time (`ui/src/app/features.ts` lists them), so
the command palette, menus and shortcuts all draw from one registry, and features don't edit each
other's files. Per-tab view state (selection, open diff, caches) lives in a store per tab
(`app/tabStores.ts`). Monaco, Shiki and Mermaid load lazily; `ui/scripts/check-entry-chunk.mjs`
fails the build if Monaco or Shiki reach the startup bundle.

## The process model

GitVolt is one process: the window, the core and its tokio runtime, the watcher and the forge
clients. Besides git and ssh, it starts processes of its own only for what takes a repository's
bytes into a parser that can't be bounded from the inside:

- **A PDF or a Mermaid diagram** goes to a worker (`src/worker.rs`): this same binary with
  `--render-worker`, one to a document, as pdf.js has a Web Worker.
- **A video** plays through the user's own libmpv in a worker of its own (`src/media/mpv/serve.rs`,
  `--video-worker`), one to each video shown. Only the worker loads libmpv; its frames come back
  through memory both processes map (`media/mpv/frames.rs`).

A worker has a memory limit of its own (its address space; a job object's on Windows) and no core
dump, and one that runs past its time is killed; the view then says the file couldn't be shown,
and the app keeps running. On Linux a video's worker is also confined (`worker/confine.rs`: no file
writes outside `/dev`, no TCP, no signals outside itself). SECURITY.md has the guarantees.

Before any window, `main` checks the other ways the binary can be started:
- **As a worker.** It serves its pipe and exits.
- **As askpass.** Git and ssh run the binary itself as their credential prompt (see
  [Askpass](#askpass)). In that mode it asks the running app and exits.
- **As a second launch.** One GitVolt runs per config directory, guarded by a lock and a socket
  (`$XDG_RUNTIME_DIR/gitvolt-instance-<hash of the config dir>.{lock,sock}`; a named pipe on
  Windows). A second launch on
  the same config dir hands its path (argv or `GITVOLT_OPEN`) to the running one, which opens it in
  a tab and comes to the front, and exits 0. `GITVOLT_MULTI_INSTANCE=1` skips the guard (both
  instances then write the same settings files; the last write wins).

**Which GitVolt it is** is fixed at compile time (`main.rs`). Built with `GITVOLT_PACKAGED=1`, as
the packages are, it's GitVolt itself: the `gitvolt` folders (`GitVolt` on macOS), keyring
service, window class and single instance, and GitHub's releases for updates. A build from
`target/` uses `gitvolt-gpui` for all of those and has no update source, so it runs beside an
installed GitVolt. `GITVOLT_PREVIEW_ID=1` builds the side-by-side preview (`gitvolt-gpui-preview`),
which shares only GitVolt's forge tokens. `GITVOLT_BUILD_VERSION` stamps the version. A release
build with the core's `testing` feature (the harness's test-only API) doesn't compile.

### The request API

Both UIs talk to the core through one call: a `Request` in, JSON or a `GbError` out. `Request`
is a serde enum tagged as `{"method": "...", "params": {...}}`. The native app calls
`Api::dispatch` in process (with typed methods, such as `Api::graph`, where a payload is big); the
web UI sends the same JSON over the harness's WebSocket, or to the website demo's handlers.
Adding a method means adding a variant and a row in the router's `routes!` table
(`api/router.rs`): `Variant { fields } -> ReplyType => handler`. The table is one exhaustive
match, so a variant without a row doesn't compile, and a handler whose value isn't the declared
reply type doesn't either. The same rows generate `RequestReplies` (`ui/src/api/gen/`), each
method's reply type, so the web UI's side is typed end to end: `ui/src/api/methods.ts` has
`ParamsOf<M>` and `ReplyOf<M>`, `ui/src/api/client.ts`'s wrappers go through one
`call(method, params)` typed by them, and the website demo's handlers (`ui/src/demo/`) must answer
`ReplyOf<M>` too. The web UI's transport is `ui/src/api/transport.ts` (a WebSocket to the harness;
the demo installs its own).

One request answers with bytes instead of JSON: `blobBytes`, a file side's bytes as they are, for
the sides `diffContents` marks `raw` (images, PDFs, audio, video, fonts). `Api::call` returns it as
`Reply::Bytes` (its declared reply type is `Bytes`, `ArrayBuffer | Uint8Array` in the web UI); the
harness sends it as a binary WebSocket frame, and the website demo as a `Uint8Array`.
The web UI's contents cache (`diff/hexContents.ts`) keeps those bytes beside the side's metadata and counts
them to the byte.

The TypeScript types for every request, payload and event are generated from the Rust types with
ts-rs into `ui/src/api/gen/`, which is committed. After
changing a type that crosses the boundary, run `just gen-types` and commit the result.

### The event bus

The backend pushes changes to the UIs through one broadcast channel (`EventBus`, `events.rs`):
`repoChanged` (which parts of which worktrees changed), `refsUpdated`, an operation's
`opStarted` / `opProgress` / `opOutput` / `opFinished`, `journalChanged`, `queueChanged`,
`authWaiting` / `authResolved` for credential prompts, and `openRequested` from a second launch.
The native app subscribes to it directly; the harness sends each event on every WebSocket as an
`{"event": …}` frame. Each UI subscribes once and fans events out to its tabs.

## Reads and writes

### Reads

Most reads go through [gitoxide](https://github.com/GitoxideLabs/gitoxide) (`gix`) in-process:
refs, the commit walk for the graph, commit details, trees and blobs. Some reads still run the git
CLI, where git's own output is the reference: `git status --porcelain=v2`, changed-file lists
(`diff-tree` / `diff --raw --numstat`), the hunks used for staging, blame, file history
(`log --follow`), signature verification and commit search.

A repository's ids are SHA-1 (40 hex digits) or SHA-256 (64, `extensions.objectFormat`), and the hash
always comes from the repository (`RepoHandle::object_hash`, `oid::hash_of` where none is open). An
id from outside is checked against it before a lookup (`oid::parse_oid`), and a short one goes
through `oid::by_prefix` or `oid::resolve`, never gix's own parsing: that finds no loose object by a
short id in a SHA-256 repository.

Every git CLI run goes through one runner, `GitCli` (`git.rs`). It requires git 2.40 or newer,
applies timeouts and cancellation, redacts secrets from what it records, and keeps the last 1000
commands for Help → Debug. Git runs with the user's login-shell environment (captured once at
startup, so `SSH_AUTH_SOCK` and `PATH` additions apply even when GitVolt starts from a desktop
launcher). A profile's extra gitconfig is passed as `-c include.path=…`.

A cancelled or timed-out write stops between two of git's steps: the runner first takes the
worktree's `index.lock` once git lets go of it, within a second (git writes the worktree only
while it holds that lock, so it isn't stopped mid-checkout; should git finish its work meanwhile,
that's the result), then stops git's process group: SIGTERM, so git removes its own locks, then
SIGKILL. git's handler misses one it was creating at that instant, and Windows has no SIGTERM for
git and kills the job outright, so once every process in it is gone the runner removes the
`.lock` files git wrote since that command started (`git/locks.rs`; on Unix all but `index.lock`,
which a read may hold); one it can't remove (another program has it open) makes the error
"index locked", not a quiet Cancelled. The op then aborts what it started (`rebase --abort`, …).

A read may refresh the index, as the same command does in a terminal, and never changes anything
else: `git status` (and the unstaged `git diff` after it) writes back the stat info it re-hashed,
so a fresh clone or a tool that touched every file costs one slow status, not one per save. Only
while no GitVolt write runs (the write holds the repository's refresh gate, `RefreshPermit` in
`write/queue.rs`), and not while a rebase or cherry-pick sequence is under way: a refresh holds
`index.lock` for a moment, and a git command that finds it there fails. git skips the refresh
when it can't take the lock. Every other read runs with `GIT_OPTIONAL_LOCKS=0`.

### Writes

Every write runs the git CLI, and every write goes through one function, `run_write`
(`write/mod.rs`). Refs, the index and the files are git's alone to change; what GitVolt may write
itself is objects (below). A write is a `WriteIntent`; only the write module can mint the `WriteToken` that
`GitInvocation::write` requires, so a read path can't build a write by accident. An API test
(`WRITE_METHODS` in `api/tests/never_writes.rs`) checks that every method either is a declared write or never writes
(an index refresh aside: the index's entries stay as they were).

Why the CLI: GitVolt should behave exactly as `git` does in a terminal. Hooks (pre-commit,
commit-msg, pre-push, …) run, every kind of config applies (includes, conditional includes,
per-repo settings), commit signing works however it's configured, and credential helpers and ssh
agents are used as usual.

A process costs 10 to 60 ms on Windows, so an operation asks git each question once. A stash of some files picks them
from one `git status` read under the lock (`write/stash/seen.rs`) and reads the commits, trees, blobs and stash list it
works with in process. What guards against another program's change stays a read of its own, made just before the step
it guards.

Trees, commits and blobs that only GitVolt makes (undo snapshots, a narrowed stash, the staging log's trees) are stored
in process (`write/objects.rs`): an object is named by its content, so the same bytes are git's object whoever wrote
them. Each is written whole beside the others, flushed to the disk where git would flush it (`core.fsync`), then moved
to its name, what it names before it. A worktree's file goes in that way only when `rules.rs` is sure of the blob `git
add` would make: no filter, `ident` or encoding, and line endings only by the plain `autocrlf` and `text=auto` rule. The
WIP lists' line counts are made the same way from the status just read (`diff/counts.rs`), where git's diff can only be
a shortest one. Anything else, a git whose environment isn't this process's (`git/alike.rs`) or a setting that has
objects stored otherwise goes to git, as before.

`run_write`'s steps, in order:

1. **Queue and lock.** Each repository has one write lock and one action queue, shared by all its
   tabs and worktrees (`write/queue.rs`). User operations run one at a time, in click order; a
   failure stops the items queued behind it until Resume or Clear. Quick writes (stage, discard)
   skip the queue and take the lock directly. A background fetch runs only when the queue is
   idle, and queuing a user operation cancels it.
2. **Preflight**: read-only checks: HEAD and the refs are still what the UI showed (`Expect`),
   which paths the operation touches and which of them are dirty, and whether restoring an
   autostash would conflict.
3. **Journal write-ahead**: the entry is recorded before anything changes.
4. **Snapshot** of the paths the operation may destroy (see below).
5. **Autostash**, only when the operation needs a clean tree and the dirty files overlap it.
6. **Run** the git command(s).
7. **Verify** the result, then **restore** the autostash.
8. **Finalize** the journal entry.
9. **Announce**: `repoChanged` (and `refsUpdated` if a ref moved) to every tab of the repository,
   whatever the outcome.

**Submodules** are offered only in a worktree that uses them (`submodules.rs`: a `.gitmodules` or
a gitlink in its index, reported per worktree by `repoInfo`). A WIP submodule row carries
`git status`'s state of it, and its diff sides name each commit's subject from the submodule's
own repository. The sidebar's Submodules panel comes with the `sidebar` read: each worktree's
gitlinks, `.gitmodules` entries and checkouts, read in process (`submodules::sidebar_by_worktree`,
which opens no other repository where there are none), and the panel shows the tab's active
worktree's. The core remembers what it listed (`submodules::Seen`): a write or a watched change
that alters it adds `submodules` to `repoChanged`, which reloads the sidebar, so an ordinary
index change still reloads the graph alone. Update (`git submodule update --init --recursive`),
Sync URLs, Add (`git submodule add`) and Remove (`git rm`) are writes like any other
(`write/submodules.rs`); Update and Add run as network commands (Update outside the write lock,
as a push; Add under it, since git stages the submodule after its clone), and Update asks first
when it would leave a submodule's commits on no branch behind. None is journaled.

**Git flow** (`write/gitflow.rs`) keeps its settings where the `git flow` command line does
(`gitflow.branch.*`, `gitflow.prefix.*` in the repository's config), so either tool sees the
other's branches. The `sidebar` read carries them, read in process from the repository's own
config file (a global `git flow init --global` doesn't count), once they name both branches and
both exist; the UI's Git Flow panel then lists the local branches under the three prefixes. Init writes them, and creates the
development branch at the production one if it's missing (MoveRefs, the config recorded with
it). Start is an ordinary create-and-checkout from the base branch. Finish is one write that
runs `git merge --no-ff` into each target in turn (a feature into development; a release or
hotfix into production, then development), tags production for a release or hotfix, deletes
the branch, and ends on development wherever it started, as `git flow` does. Its plan predicts
each merge in memory (`integrate::predicted_conflicts`) and skips a target that already has the
branch; tracked changes, or an untracked file one of its checkouts would overwrite, refuse it
before anything runs. A merge that would conflict isn't started: the finish stops before it,
having done what came first, and the UI offers that merge as an ordinary one. Finishing again
afterwards does only what's left, and keeps the tag an earlier finish put on production
(`gitflowFinishedTag`, which the dialog shows). It's journaled as a Switch, whose undo moves
every ref except the checked-out one before it switches, and the checked-out one after; one
that started on development rewinds that branch instead.

### Undo and redo

The journal (`journal/`) records GitVolt's own operations, one file per worktree in the data dir
(`<data>/journal/<hash>.json`, mode 0600), never inside `.git`. It keeps the last 50 operations. An
entry holds the ref moves (applied back with compare-and-swap, so a change made outside GitVolt
isn't overwritten) and, where files were at risk, a snapshot: stash-shaped commits of the index,
the worktree and the untracked files involved, built in process or through a temporary index, so the
real one is never touched. No ref points at them, so git's default prune expiry (two weeks) keeps them, and
the journal lets them go after the same 14 days. Undo and redo are writes themselves. Redo replays the
recorded result; it never re-runs the original command, so hooks and signing don't run twice.

Staging has its own, separate undo stack (`journal/staging.rs`): the last 100 stage/unstage steps
per worktree, in memory only.

Forge actions (replying, approving, merging an MR/PR, …) are remote calls, not git writes, and aren't
journaled.

### Askpass

Git and ssh never prompt on a terminal. Network commands run with `GIT_TERMINAL_PROMPT=0`, stdin
closed, and with no controlling terminal (their own session when GitVolt has one, else their own
process group). `GIT_ASKPASS` and `SSH_ASKPASS`
point at the running app's own binary (`SSH_ASKPASS_REQUIRE=force`, so ssh uses it with or without
`DISPLAY`; OpenSSH 8.4+).

When git runs it, the binary connects to the app's per-session Unix socket
(`$XDG_RUNTIME_DIR/gitvolt-askpass-<pid>-<rand>.sock`, mode 0600, removed on exit), sends the
prompt with the session's random token, and prints the answer. The app checks the peer's user
(`SO_PEERCRED`) and the token, and shows a modal only for an operation the user started. A
background fetch that needs credentials is denied at once and reported as skipped in the status
bar. An HTTPS username or password prompt that its operation ties to one remote (by the prompt's
host) also offers that remote's SSH URL, the forge's when an account covers the host, else
derived from the HTTPS one. Choosing it cancels the prompt; the operation fails as Cancelled
with the switch to make, and the UI runs `git remote set-url`, then the same request again. `docs/dev-setup.md` has a walk-through for trying this without real keys.

## The graph

**Snapshot.** The `graph` request builds a `GraphPayload` (`snapshot.rs`): the refs, a commit walk
from every tip (newest first, with clock-skew inversions fixed so children always come before
parents; `walk.rs`), the stashes, WIP rows from `git status`, and the lane layout.
It loads up to the commit limit (2000 by default, a setting). A truncated graph ends in a **Load
older commits** row that raises the limit by one more step; after three minutes back near the top
(and with neither the selection nor an open reveal panel in the older part) the UI lets the extra
commits go (`ui/src/graph/olderWindow.ts`).

**Walk cache.** Each open repository keeps its last walk, keyed by the tips, the limit and the
stash set. Commits are immutable, so when those match, a rebuild (switching the active worktree, a
status-only change) lays out again without walking.

**Lane layout** (`graph/layout.rs`) is one top-to-bottom pass whose only state is the lane vector,
so a window can be laid out in chunks and a shorter window lays out as the prefix of a longer one.
A commit lands in the lane of the first child that reached it; a tip takes the left-most free
lane; the parents of a merge are locked to their lanes, so a trunk of merges stays straight. The
layout emits per-row segments that the UI only has to draw.

**Pinned trunk.** One branch can be pinned to lane 0. By default it's the local counterpart of the
main remote's default branch: the remote's HEAD (or main, master, dev, develop), with remotes
ordered so a fork's parent comes first (from the forge's cached data, then `upstream` before
`origin`), then the local branch tracking it. Each repository can pick another ref or turn it off.

In a fork the default pair is the original project's trunk first, then the local main (even when
main tracks the fork's own main, which is never pinned): diverged, the original's commits run down
lane 0 and main's own take lane 1. `snapshot::fork_of` tells a fork from cached data only, never a
request:
- **By the forge** (`ForgeHub::cached_forks`): a remote whose project is a fork of another
  remote's, and which is yours: `origin`, or a remote the original's local trunk branch tracks or
  pushes to (`branch.<name>.pushRemote`, `remote.pushDefault`). A maintainer with a contributor's
  fork as a remote isn't in a fork.
- **By convention**, else: a remote named `upstream` next to `origin`, unless a forge account
  covers origin's host (then the forge's data alone decides), the forge knows origin's project
  isn't a fork, or `upstream` is origin's own project under another URL (same host and path).

The graph payload reports the fork (`ForkPayload`: the remotes, how it was told, both trunks, the
original's host kind), whatever the pin. The commit panel uses it to note a commit on the fork's
trunk branches (a pull or merge request usually starts from a branch of its own).

**Branch presets.** The UI owns the presets (built-ins, the user's, a repository's Custom, the
picks) and sends the current one with each graph read as a `ViewSpec`; All sends none, and the
payload is then the plain graph's. The view transform runs in `gitvolt-graph`, inside `assemble`,
on the walked window and before the lane layout, so lanes close up around what it removes:
- **Rules** (`presets/`): every branch unit (a short name with its local and remote refs) gets
  facts in one pass over the window (trunk, checked out, own authors, tip age, merged into the
  trunk, a per-commit bitset of the units reaching it) and a decision: the trunk shows, then
  `expanded`, picks, the first matching rule, Everything else; a rule or Everything else never
  hides a checked-out branch, and nothing hides the tab's own worktree's (a pick hides one checked
  out elsewhere, and that worktree's WIP row with it). The core fills in who "me" is (`me.rs`: the repository's `user.email` and the profile's
  forge accounts' emails), only when a rule asks.
- **Visibility** (`view/plan.rs`): a commit stays a row when a shown branch, the trunk, a detached
  HEAD or no branch at all reaches it; a stash goes with its base commit. Commits only one
  collapsed branch reaches become runs, one per line of history (a line starts at each of the
  branch's tips and where its lines fork or merge, so a diverged local and remote collapse apart
  and no tip is ever inside a run): a run's newest and oldest stay rows, a ⋮ row stands for the
  middle (at least 3 commits) and a dotted lane joins them. A run's key (its reveal panel's) is
  `branch:<name>@<newest sha>`; `branch:<name>` expands all of them. Shared commits never collapse. With
  folding on, a branch merged into the trunk's first-parent line folds into its merge. The rest
  are hidden; a row that branches hidden by a rule fork from lists them. A hidden branch has no
  chip, even on a commit that stays a row.
- **Marks** (`layout.rs`): a folded merge's tail and a hidden-branch stub are lines the lane
  allocator places like real ones, so other lines route around them and the graph is no wider
  than with the branch shown. The tail is the merge's second-parent edge (`Parent::Tail`), ending
  dotted, off the node, in the row under the merge (none when the merge is the window's last
  row); the stub (`LayoutNode::stub`, one per commit however many branches fork there, none on
  row 0) starts dotted in the row above, in the first lane nothing there touches, and curves into
  the commit as a fork does. Each keeps its lane through the row it ends in, so adjacent marks
  alternate lanes. The UI draws them with the ordinary segments (`ui/src/graph/stubs.ts` tells
  their dotted ends, which stop short of the centre line) and follows the payload's lanes
  (`FoldMark.tailLane`, `RowPayload.stubLane`) to hit-test them.
- **Rows** (`view/rows.rs`): the reduced rows go through the same lane layout, and the payload
  says each unit's state (`GraphPayload.view`).

Everything is within the loaded window: a branch partly outside it collapses with what's loaded.
The reveal panel's rows (`graphReveal`) are laid out on request, by the same layout with its lanes
pinned to the ones the graph gave the ⋮ row or merge (a fold's branch to its tail's lane), so the
panel lines up with the graph.
`branchPresetPreview` counts a preset's decisions for the settings page, and `graphHiddenOwner`
names what to expand so navigating to a hidden commit can land on it. All three run on the cached
walk. A guard test keeps a 20 000-commit, 1 000-branch view linear (`view/perf_tests.rs`).

**Drawing.** The native app paints the graph's lines and nodes with GPUI's `canvas`
(`graph.rs`). In the web UI the rows are DOM elements in a list virtualized with
`@tanstack/react-virtual`; the lines and nodes are drawn on one `<canvas>` beside them (`ui/src/graph/GraphCanvas.tsx`,
`draw.ts`). The canvas sits inside the scrolled content and covers a band taller than the
viewport, so the compositor scrolls it together with the rows. It's redrawn only when the viewport
gets close to the band's edge, so a fast scroll never shows the graph out of step with its rows.

## Watching and refreshing

Only the active tab is watched (`watch.rs`, inotify through the `notify` crate). Instead of one
recursive watch per worktree, which ignored trees like `node_modules` would exhaust, it watches
every tracked directory (from the index) and every directory holding an untracked, non-ignored
file, non-recursively, plus `.git`, `.git/worktrees`, `.git/info` (its `exclude`), each linked
worktree's gitdir, and `.git/refs` recursively. Events are classified (worktree, index, refs, HEAD,
stash, config, merge/rebase state), debounced (150 ms, at most 1 s while events keep coming), and a worktree change
is confirmed against a digest of `git status`, so churn in ignored files and GitVolt's own reads
never reach the UI. An index rewrite that leaves its entries as the last status found them (a
refresh's, GitVolt's or a terminal's) calls for no status at all. Past 20 000 directories, or at
inotify's own limit, the watch is degraded: it still reports what it sees, but every graph build
re-reads status. During a write, the watcher is held and the write announces its own changes.
When the ignore rules kept outside the worktrees change (`info/exclude`, the global excludes file,
the config that names it), every worktree's status is read again; the global file isn't watched,
but compared when the window gets the focus back.

Inactive tabs aren't watched, and aren't even opened until first activated. Activating a tab
re-reads status for every worktree.

**Background fetch.** The UI's scheduler (`feedback/schedule.rs` in the native app,
`ui/src/app/fetchSchedule.ts` in the web UI) fetches the active tab's
repository every `fetchIntervalSecs` (60 by default; 0 turns it off). Ticks are skipped while the
window is minimized and caught up on focus. The fetch is `git fetch --all` with `--prune` or
`--no-prune` per the Prune setting, `--no-prune-tags` and `--no-write-fetch-head`, so it changes
only remote-tracking refs and objects. Like a plain `git fetch`, it then lets git run its auto
maintenance. A successful background fetch shows only in the activity log.

**Remote tags** (`remote_tags.rs`). git keeps no remote-tracking refs for tags, so every fetch
(background, Fetch, Pull's own) then runs `git ls-remote --tags <remote>` for each remote it
fetched, under a non-interactive op of its own (it never prompts), and stores each remote's tag →
peeled commit per repository: in memory and in `<data>/remote-tags/`. A failed listing keeps the
last one and is only logged. A tag push or delete updates a known remote's list without a request.
The graph takes it as `RefsIn::remote_tags`, and each tag chip gets `RefLabel::tag_remotes` (same,
other or missing per known remote; absent while none is known).

## Diffs

Both UIs draw the same diffs from the same answers: the core supplies changed-file lists and both
sides' contents, and neither UI re-derives which blobs to compare. This section names the web
UI's files; the native app's ports are at the end.

**Text** diffs use Monaco's diff editor (`ui/src/diff/monaco/host.ts`): inline or side by side,
with GitVolt's own hunk and line staging actions.

Syntax highlighting is Shiki's TextMate grammars on the Oniguruma WASM, in a Web Worker started
with the first diff (`ui/src/diff/highlight/`). The worker tokenizes each open text from the top at
full speed and sends the lines back in batches, already in Monaco's token encoding; the lines on
screen go first, guessed from a nearby less-indented line until the exact pass gets there. Monaco
takes them through its background tokenizer hook (`monacoInternals.ts`: internal, so a test checks
its shape) and is given an end state for every line, so it never tokenizes on the UI thread; after
an edit it re-tokenizes the edited lines from a copy of the worker's tokens, and the worker
re-tokenizes from the edit until the grammar's state matches the old one. Finished texts' tokens are
kept by language, theme and content (`tokenCache.ts`), so a reopened diff is coloured at once.
Markdown code blocks are tokenized in the same worker. A side that is a Git LFS pointer is read as its real file from
the local LFS store (`lfs.rs`, `blob::resolve`), or comes back marked as not downloaded.

**Images** (`ui/src/image/`) compare side by side, with a swipe, as onion skin, or as a pixel
difference, with zoom. **Binary** files show in a hex view: the core makes capped hex dumps
(`hex.rs`) and two read-only Monaco panes show hex and text, scrolled together, changed bytes
marked.

**Rendered Markdown** (`ui/src/markdown/`) is used for `.md` files, their diffs, and MR/PR text:
1. **Parse**: unified with `remark-parse` and `remark-gfm`, plus GitVolt's plugins for emoji,
   issue/MR references, heading ids and an autolink guard (`parse.ts`). A file's YAML (`---`) or
   TOML (`+++`) front matter becomes a key/value table (`remark-frontmatter`, then `yaml` or
   `smol-toml`; `plugins/frontmatter.ts`); MR/PR text keeps it as typed, as the forges do. Up to 16 KiB parses on the main
   thread in an idle callback; longer texts parse in a Web Worker (`parse.worker.ts`) and arrive in
   chunks that render progressively.
2. **Sanitize**: `remark-rehype`, `rehype-raw` (inline HTML becomes real nodes), then
   `rehype-sanitize` with GitHub's schema, tightened (`sanitize.ts`): no `style` or form
   attributes, ids prefixed `user-content-`, links limited to http(s), mailto and relative, and
   `data:` images limited to raster formats.
3. **Render** to React with `hast-util-to-jsx-runtime`, with GitVolt components for code blocks
   (Shiki), links, images and Mermaid diagrams.
4. **Diff** (`markdown/diff/`): the old and new trees are aligned block by block (paragraphs,
   headings, list items, table rows), similar blocks are paired and word-diffed with `jsdiff`, and
   the result renders inline or side by side. Very long blocks aren't word-diffed, and an
   alignment that takes too long falls back to the source diff.

**CSV and TSV** files (`ui/src/table/`) show as a table, Markdown's `Source | Rendered` control
labelled Table with its own pick: GitVolt's own RFC 4180 parser (`csv.ts`), a grid that renders
only the rows in view (`@tanstack/react-virtual`), and in Diff View a row diff (`rowDiff.ts`: rows
lined up with `jsdiff`, a changed row's cells marked). Parsing is on the main thread, so the limits
(`limits.ts`) show the source instead: over 8 MB, over 500 columns, more rows than a grid can lay
out, or, for a diff, over 50,000 rows a side. The body publishes which it shows (`tableStatus.ts`),
and the toolbar goes by that.

Remote images in Markdown are fetched by the core, not by either UI: a forge's own image hosts
through that account's provider, any other host only when the user chooses to load it.

**Rendered HTML** (`.html`, `.htm`, `.xhtml`; `ui/src/diff/pageDoc.ts`, `HtmlPage.tsx`) has
Markdown's `Source | Rendered` toggle with a pick of its own, Source by default. The page shows as a static document in an
`<iframe sandbox>` with no permissions, through `srcdoc`, with its scripts and handlers taken out
and a stricter Content Security Policy added first. Its relative images and stylesheets are read
from the repository and inlined; anything on http(s) doesn't load, and a bar names those hosts
with an Open in browser action. A diff shows the old and new pages side by side.

**In the native app** (`crates/gitvolt-gpui/src/`) each of these is a port. `diff/` is its own
diff editor, laid out with Monaco's metrics, with a TextMate tokenizer on Oniguruma
(`diff/textmate.rs`: the algorithm Shiki runs, with the same grammars and themes, tested against
Shiki's output). `md/` parses Markdown with pulldown-cmark plus the web UI's plugins, sanitizes it
with `sanitize.ts`'s tables and lays it out as Chromium does; a repository's Markdown is untrusted,
so every loop over it is bounded. PDFs (`hayro`) and Mermaid diagrams (`mermaid-rs-renderer`) are
drawn in a worker process, videos through libmpv in another ([The process model](#the-process-model)),
sounds through rodio, and fonts from their own outlines, never added to the app's fonts.
`delimited.rs` is the CSV and TSV table. HTML pages aren't rendered: a bar over the source opens
either side in the default browser. [docs/decisions/gpui-rewrite.md](docs/decisions/gpui-rewrite.md)
lists what else differs.

## Forge layer

GitHub, GitLab and Forgejo are the providers (`gitvolt-forge`), all over personal access tokens. Core
holds the `ForgeHub` (`forge/hub.rs`): the active profile's accounts (any number per host, a
private and a work one, say), a provider per account built on first use, and each account's last
known status. An account's id names its host: the host itself for the account a host had first,
`<host>#<user id>` for the others (`ForgeAccount::id`). A repository's
`RepoSettings::forge_account` picks which account its remotes on that host use
(`RemotePayload::account`, `hub::account_for_selected`); otherwise, or once that account is
removed, they use the host's default, its first account. It maps each remote to its forge project and
answers the MR/PR badges, the sidebar list, the MR/PR view, the Create MR/PR flow, stacked
MRs/PRs and inline review comments (`forge/mrs.rs`, `forge/create.rs`, `forge/stack.rs`,
`forge/review.rs`: the lines a forge's diff takes comments on, positions and GitLab line codes,
drafts and their submit). The UI keeps one review session per tab (`ui/src/forge/review/`), and the
diff view draws its threads and drafts (`ui/src/diff/review/`).

**HTTP** (`gitvolt-forge/src/http.rs`): one client per account with bearer auth, an ETag cache
(`If-None-Match`, so an unchanged answer is a cheap 304), the forges' poll-interval hints, rate
limits (once limited, requests fail fast until the reset time), timeouts, and
`User-Agent: GitVolt/<version>`.

**Network settings** (`gitvolt-core/src/network.rs`, `gitvolt-forge/src/net.rs`): Settings › Network,
per profile. The core makes the active profile's settings (and its proxy password, from the token
store) the process's own on load, save and switch, with a generation that moves on each change;
every agent (the API clients, downloads, Gravatar, forge detection) is built from them, its TLS
config (rustls, the platform verifier or the bundled roots, plus an extra CA file) and its proxy,
and built again at its next request once the generation moved. git's own config is only read.

**Tokens** (`gitvolt-forge/src/tokens.rs`) live in the system Secret Service through the `keyring`
crate (service `gitvolt`, account `<profile id>/<account id>`: `<profile id>/<host>` for the account a
host had first, the name 1.5.0 gave every account, so a downgrade still finds that token, and
`<profile id>/<host>#<user id>` for the others). Removing an account deletes its token and cache
only; the host's other accounts keep their names, and the host's own name goes to a new account
only when the host has none. Where there's no Secret Service, they go
to `~/.local/share/gitvolt/forge-tokens` (file 0600, directory 0700), and Settings › Accounts warns
about it. Tokens never go in settings files, and nothing logs, prints or formats one. On macOS they
are one Keychain item instead (`tokens/one_item.rs`, account `:tokens.<n>`, read at launch, the older
per-account items copied in once and left alone), and an in-app update's old build hands them to the
new one before the bundle swap, each checking the other's running code against GitVolt's designated
requirement (`tokens/handoff.rs`, `tokens/macos.rs`, core's `UpdateConfig::before_swap`), so an
update asks the Keychain nothing (SECURITY.md, "Forge tokens").

**Cache** (`forge/cache.rs`): per project, the last MR/PR lists and badge lookups with their ETags,
in `<data dir>/forge-cache/<profile>/<account id>/`. A relaunch shows the last list at once, and its first poll
revalidates instead of downloading everything again. It holds the forge's own data, never a token.

**Polling** (`ui/src/forge/poller.ts`, ported in the native app's `forge/`): only the active tab polls, when it becomes active, on the
fetch timer (at most once a minute, and only while the window has the focus), when the window gets
the focus back, and after a GitVolt forge action. While a visible MR/PR's pipeline runs, or a visible
commit's in the graph, it polls faster (20 s, backing off to 2 min). A failed poll keeps the data shown.

**Pipelines in the graph** (`ui/src/forge/pipelines.ts`, the native app's `forge/pipelines.rs`): the UI names
the commits on screen that a branch of the forge's remotes has, once the scrolling settles
(`forgeCommitPipelines`), and says which may cost a request (`PipelineAsk`: the new and due ones, or on a
poller's tick only the running ones). The provider answers from its `PipelineCache`, which the MR/PR list
shares, and asks for the rest: GitLab's 100 recent pipelines (the list's own request) and, for older commits,
25 to a GraphQL query; GitHub's checks 50 commits to a GraphQL query (one rate-limit point each); Forgejo's
statuses a request per commit, so branch tips only. A commit without a pipeline is remembered and asked again less and
less often, and a failure holds a project's asks for a minute, then longer. Nothing running and nothing new: no
request, and no timer of its own.

## Updates

`gitvolt-core/src/updates/` checks GitHub Releases for a newer version (SemVer; a local build's
`+<stamp>` doesn't count), downloads the package for the install kind into the cache, keeps it only
if the release's `SHA256SUMS` matches, and installs it (`pkexec apt`/`dnf`/`zypper`/`pacman` on Linux, the
installer on Windows, a copy of the `.dmg`'s GitVolt.app over the running bundle on macOS). The
fetching is `gitvolt-forge/src/updates.rs`, through the forge HTTP client without a token; the
commands run through an `UpdateRunner` (the app's `SystemRunner`; the harness only records them).
The install kind comes from `install-kind` beside the binary (in `Contents/Resources` on macOS),
which the packages write (docs/releasing.md). Only a packaged build asks GitHub
(`updates.rs`'s `release_source` in the native app); a build from `target/` has no update source.
The pill and dialog are `ui/src/updates/` and the native app's `updates.rs`; progress arrives as
`updateChanged` events.

## Settings, profiles and logs

| What | Where |
|---|---|
| App settings (fetch interval, prune, commit limit, date format, Gravatar, window geometry, …) | `$XDG_CONFIG_HOME/gitvolt/settings.json` |
| Profiles (tabs, recent repos, groups of repos, repos folder, editor, extra gitconfig, host overrides, per-repo settings, file colours (by common git dir)) | `$XDG_CONFIG_HOME/gitvolt/profiles/<id>/profile.json` |
| Undo journal | `$XDG_DATA_HOME/gitvolt/journal/` |
| Remotes' tags (the last fetch's listing, per repository) | `$XDG_DATA_HOME/gitvolt/remote-tags/` |
| Forge cache | `$XDG_DATA_HOME/gitvolt/forge-cache/` |
| Forge tokens (only without a Secret Service) | `$XDG_DATA_HOME/gitvolt/forge-tokens` |
| Log files | `$XDG_CACHE_HOME/gitvolt/logs/gitvolt.YYYY-MM-DD.log` |
| Avatars, forge avatars, "open old version" copies, the downloaded update | `$XDG_CACHE_HOME/gitvolt/{avatars,forge-avatars,open,updates}/` |
| The native app's pane sizes and other view state the web UI keeps in `localStorage` | `$XDG_CACHE_HOME/gitvolt/layout.json` |

The XDG defaults are `~/.config`, `~/.local/share` and `~/.cache`. On Windows the config folder is
`%APPDATA%\gitvolt` and the data and cache folders `%LOCALAPPDATA%\gitvolt`; on macOS config and
data are in `~/Library/Application Support/GitVolt` and the cache in `~/Library/Caches/GitVolt`
(`gitvolt-core/src/paths.rs`).
`gitvolt` is the packaged app's folder name: a build from `target/` uses `gitvolt-gpui` instead
([The process model](#the-process-model)). 1.x's Chromium profile (`com.gitvolt.desktop/cef/` in
the cache folder) is left behind by the upgrade, and nothing reads it. Settings and profiles are
written debounced and flushed once more on exit. To run a second instance without touching your
own, point `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` and `XDG_DATA_HOME` at throwaway directories (in a
debug build on any platform, `GITVOLT_DEV_DIRS=<absolute dir>` puts all three under it).

**The Settings screen** is a row per setting in the native app (`settings/pages.rs`, what a
change does in `settings/effects.rs`). In the web UI (`ui/src/settings/`) it's built from a registry (`registry.ts`). A page
module calls `registerSettingsPage` (id, scope, order, icon, summary, an optional `Body`) and
`registerSettings` (each setting's label, page, group, one-line description, hidden keywords, its
`Control`, and a `binding` to where its value lives: `appSetting`, `profileField`, `repoField` or
`storeBinding` in `bindings.ts`). The scopes are `app` (GitVolt), `profile` and `repo` (the shown
tab's repository), the nav's three groups. The overlay, its nav, the search, the changed dot and ↺
on a setting, Reset all (app scope only) and the palette's `#` settings all come from the registry,
so a feature adds a page, or a setting to an existing page, from its own module; Settings' own
pages are in `settings/pages/`. `useSettingsUi.show(id)` opens Settings on one setting,
`useSettingsPaste` takes Ctrl+V on a page, and `registerSettingsFloat` lets the overlay give way to
a floating panel that leaves the app usable behind it.

**Logs** rotate daily; 7 files and 50 MB at most are kept. The level is `info`; Settings › Advanced ›
Debug logging switches to `debug` live, and `RUST_LOG` applies until it does. A release build writes
to the console only when `RUST_LOG` is set. Help → Debug… opens the Debug modal: the last 1000 git
commands, the actions you ran, the activity log of fetches and clones, **Copy diagnostics**
(versions, OS, git and the settings, with secrets removed) and **Open logs folder**.

**Folder picker.** Open folder… asks GPUI for the system's folder dialog
(`crates/gitvolt-gpui/src/open/actions.rs`): xdg-desktop-portal's `FileChooser` on Linux. Without
a portal it says so in a toast and picks nothing.

## Testing

Tests live in layers. Use the cheapest one that proves the behavior.

- **Rust** (`cargo nextest run --workspace`, or `just test-rust`): unit tests next to the code, on
  throwaway repositories from `gitvolt_core::testing` (`TestRepo`, deterministic fixtures with
  fixed dates and an environment isolated from your git config and ssh agent). Each fixture is
  built once into `target/fixture-cache/` and copied for each test (`testing/cache.rs`), and the
  steps most tests build on are done without a git process (`testing/quick.rs`). The harness's
  integration tests are one test binary, `crates/gitvolt-harness/tests/it/`, one module per area:
  `cargo nextest run --workspace --test it -E 'test(/^forge_stacks::/)'`.
- **The native UI** (`cargo nextest run --workspace --bin gitvolt-gpui`): pure logic in plain unit tests, views
  and input in GPUI's `TestAppContext`, writes in a `#[tokio::test]` through a real `Api` on a
  throwaway repository (`write::testing::Fixture`). Scripted and real-input runs of the app
  (`GITVOLT_SCRIPT`, `tools/flows/`) are for what a test can't show; the crate's README has them.
- **Web UI unit tests** (vitest, `just test-ui`): components and logic, next to the source
  as `*.test.ts(x)`.
- **End to end** (Playwright, `just e2e`, `ui/e2e/`): a smoke set, the web UI against the real
  core through the harness: one path through the app, a merge request on the fake forge, and the
  Content Security Policy.

`testdata/` holds JSON test vectors that both the Rust and the TypeScript tests check, so the two
sides of a shared rule can't drift.

**The harness.** `gitvolt-harness serve [--port N] [--config-dir DIR]` serves `Api::dispatch`
over a WebSocket (`/ws`: `{id, req}` in, `{id, ok|err}` and `{event}` out as text frames; a
`blobBytes` reply as a binary frame, the request's id as a little-endian u32, then the bytes), so the UI runs in an
ordinary browser. It uses a throwaway config dir (never `~/.config/gitvolt`), a temp home and
runtime dir, an isolated git environment and no avatar provider. It starts with background fetch
off, records "Open in…" launches instead of running them, and refuses writes to any repository
that isn't a marked fixture. Test-only routes: `POST /test/reset`, `/test/emit`, `/test/next-pick`,
`/test/write`, `GET /test/watched`, `GET /launches`, `ANY /test/auth/*` (always 401), and the fake
forge's `/test/forge/{seed,script,requests,account}`. `gitvolt-harness fixture <name> <dir>` builds
a fixture repository (the showcase ones, for previews, submodules and LFS: [docs/playground.md](docs/playground.md)).

**The fake forge** (`crates/gitvolt-harness/src/fake_forge/`) answers the subset of the GitHub,
GitLab and Forgejo REST APIs that the providers use, from a seed: ETags with 304s, each forge's
rate-limit headers, scripted one-shot answers (429s, 500s, poll intervals), and a request log that
records whether a valid token came but never the token. The Forgejo one (`forgejo.example.com`)
keeps the rules GitVolt works around: a message for a pending review and for Request changes, one
timeline entry per review POST, a branch deleted after a merge only when asked. It runs on its own ephemeral port. The harness's
connector points the real providers at it and can reach no other host, and its tokens go in a file
in the temp dir, never the system keyring.

**Fixtures** are made once per e2e run with `gitvolt-harness fixture` (a copy from the fixture
cache), the first time a test asks for one, and copied for each test that does
(`freshFixture` in `ui/e2e/fixtures.ts`).

**Playwright** runs on one worker against a production build of the UI (`vite build --mode e2e`,
rebuilt only when its inputs change), in Chromium. `docs/dev-setup.md` covers the options:
running one spec, traces, the dev server, and ports for running from several worktrees at once.
