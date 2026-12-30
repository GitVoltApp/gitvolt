# Working over SSH and in containers: a remote agent

**Status: decided and built: the agent, its pipe, its bootstrap, its download and release build, the
native app's side of it and its connection form (Open repository › Remote).** Issue #41 ("Work over SSH"):
some development environments have no display, a remote machine or a container, and GitVolt only
works on repositories on the machine it runs on. This records what was decided, how it fits the
code as it is (2.0.7), and what a spike in December 2026 measured. The agent is
`crates/gitvolt-agent`, the pipe both ends share, the app's client and the bootstrap
`crates/gitvolt-remote`, the download `gitvolt-core`'s `updates/agent.rs`, the app's tabs over it
`crates/gitvolt-gpui/src/backend.rs` ([What's built](#whats-built)); the spike's throwaway code is gone,
and what it measured is below.

**Decision:** a headless `gitvolt-agent`, built from the core, runs on the remote machine or in
the container and answers the core's own Request/answer API over its stdin and stdout, as VS Code
Remote-SSH's server does. The desktop app reaches it through the system's `ssh` (or `docker exec -i`,
`podman exec -i`), uploads it there if it isn't, and keeps everything else local: the window, forge
accounts and tokens, forge requests, previews and settings.

## The problem

GitVolt's core reads repositories in process with gix, runs the git CLI for writes and some
reads, and watches the active worktree with inotify. All three need the repository on a local
disk. A repository on a server, a VM without a desktop, or inside a container can be opened today
only through a network file system, which is slow for gix's many small reads, breaks the watcher
(inotify sees no remote changes) and runs git hooks on the wrong machine with the wrong tools.

What people want is what VS Code's Remote-SSH and Dev Containers give: the UI here, the files,
git, hooks, credentials and toolchain there.

## What was decided

These are the maintainer's decisions; the rest of this file works them out.

- **A remote agent.** `gitvolt-agent` is the core without a UI, a forge client or anything else
  that stays local. It speaks the existing Request/answer API (the router's `routes!` table) over
  stdin/stdout. The app starts it with `ssh <host> <agent> --stdio` through the system's own ssh, so
  `~/.ssh/config`, ssh-agent, `known_hosts`, jump hosts and ControlMaster work as in a terminal. GitVolt
  has no SSH code of its own. For containers, `docker exec -i <container> …` or `podman exec -i …`.
- **Remote side: Linux, and Windows over SSH** (Windows since agent 0.2.0, December 2026). Static musl
  builds for Linux, static-CRT ones for Windows, x86_64 and aarch64 each. No APE/Cosmopolitan. It was
  Linux only at first: containers and servers were the need, and whether a binary could be uploaded and
  run through Windows' sshd on one connection was unknown. A user asked for Windows (#41), and a second
  spike showed it holds ([Windows machines](#windows-machines)). The app offers Windows only while the
  agent it pins has Windows builds: with 0.1.0 it says "Windows machines aren't supported as remotes
  yet". macOS is still out.
- **SHA-256 repositories since agent 0.3.0** (#50). An older agent answers "Not a git repository" for one; the
  app then asks it for the folder's listing, and when that marks a repository there, says that a SHA-256
  one needs a newer agent (`Connection::too_old_for`).
- **The agent is an optional download, not bundled** (decided after the spike measured it at 3.8 MB
  with xz per architecture, [Size](#size)). It's published in its own GitHub releases, and the
  app downloads the one for the remote's architecture when the user first sets up a remote, checked
  against a SHA-256 the app itself carries for the agent version it pins. It's then updated when an
  app update pins a newer one. Installers stay as they are. This is a new remote resource for PRIVACY.md; the
  core makes the request, as it does the update check.
- **Its own release line** (December 2026): the agent has its own version (0.1.0 first, its
  `Cargo.toml`'s, independent of the app's; the pipe's compatibility stays `PROTOCOL`), its own
  `agent/v<version>` tags and its own workflow (`agent-release.yml`), publishing pre-releases while
  it's below 1.0, never the repository's latest release. The app pins one published version in
  `packaging/agent.json` (`just pin-agent`, from the published `SHA256SUMS`), so an app release no
  longer rebuilds the agent, and an app fix doesn't make every remote download a new agent. Only
  `v<version>` tags are app releases: the update check and the website's downloads skip the agent's.
  It goes 1.0, and the feature loses its Experimental mark, once users have tried it.
- **Experimental, for now** (December 2026): the Open screen's Remote box caption ("Remote ·
  Experimental"), the opt-in explanation's first line, Settings › Remote repositories' summary and
  "Open remote repository…"'s tooltip say so, in both UIs; one constant each (`optin::EXPERIMENTAL`,
  `REMOTE_EXPERIMENTAL` in `ui/src/open/remoteExperimental.ts`) takes it out.
- **Opt-in: explained, downloaded on enable** (December 2026). Remote repositories are off by default
  (`AppSettings::remote_repositories`). Until they're on, the Open screen's Remote box says what they
  are and what they imply (a helper program downloaded from the release and checked, copied to the
  machine's temp folder and run there as the user over their own connection, no port opened, removed
  on disconnect unless kept; the repository's files and git stay there, forge accounts and tokens
  here; no Open in editor in a remote tab; the host key known first), with one button, "Download and
  enable": both architectures' `.xz` agents downloaded and checked, then the setting on. Settings ›
  Remote repositories has the switch (on downloads first, the same way), the agents kept, and
  "Remove downloaded agents" (armed in place; it turns the feature off). Off, no agent is downloaded
  at all: not by a connection, not by `refresh` after an update (`AgentDownloads::set_enabled`).
- **Nothing permanent on the remote.** The app streams the agent over the connection into a
  per-user temp folder, keyed by version: the user chooses `/tmp/gitvolt-<uid>/` (mode 0700, kept
  across logouts until a reboot) or `$XDG_RUNTIME_DIR` (in memory, cleared at logout),
  and runs it from there. It never writes to `~`, git config or anything else permanent; what it
  caches stays in the agent's memory. An option chooses whether to remove the agent on disconnect
  (keeping it saves the upload and the start next time). If the temp folder is `noexec`, GitVolt says
  so and offers `~/.cache/gitvolt-agent/` only with the user's OK, or a folder they name.
- **The Open/Add repository screen gets a remote form:** an SSH host (an ssh-config alias, or
  `user@host:port`) or a Docker or Podman container, and a path, with a folder browser that lists
  the remote's folders through the agent. Recents and the tab show `host:path`.
- **Forge accounts and tokens stay local** (the keyring), and forge requests run locally. git's own
  network (fetch, push, clone) runs on the remote with the remote's credentials; `ssh -A` forwards
  the local ssh-agent when the user's config asks for it.
- **Remote mode disables or adapts what needs local paths:** Open in editor or file manager (VS
  Code's `vscode-remote://` URI is an option), anything else that takes a local path. Images, PDFs and
  videos over a threshold aren't fetched by themselves: the preview shows a "Load (2.3 MB)" button.
  The threshold is 500 KB by default, in Settings.

## Architecture

### Where the boundary is

The native app already talks to the core through a narrow surface. Outside tests and `main.rs`'s
setup, `crates/gitvolt-gpui` calls five things on `Api`: `dispatch` (134 call sites), `call` (3, for
`blobBytes`), `subscribe` (the event bus, once), `show_worktree` (3) and `graph_payload` (1). It
reads no repository file itself: every read goes through a request. The web UI's boundary is
already a transport (`ui/src/api/transport.ts`: the harness's WebSocket, or the demo's in-page
handlers).

So remote mode is a second implementation of that surface, not a change to the features:

- **A `Backend` in the native app**, per tab: `Local(Arc<Api>)` as today, or `Remote(AgentClient)`.
  `dispatch` and `call` serialize the `Request` (it's already serde, tagged as `{method, params}`),
  send it down the pipe and decode the reply; `subscribe` merges the agent's events into the app's
  one event stream. Request handlers in the app don't change.
- **The two typed calls get wire forms.** `show_worktree` becomes a request without a reply (the
  spike's `showWorktree` control frame). `graph_payload` returns a Rust struct in process; over the
  pipe it's `graph` with `since`, the versioned reply the web UI already uses (`GraphReply`: the whole
  payload, then deltas). `gitvolt_graph::apply_delta` already applies one in Rust; what's
  missing is `Deserialize` on `GraphPayload`, `GraphDelta` and their parts.
- **Repository ids get a connection.** The core numbers its repositories from 1, and the app packs
  a tab's id as the core's id plus a tab index (`CORE_BITS`). Two agents and the local core each
  number from 1, so the app maps `(connection, core id)` to its own id and back at the
  `Backend`, and rewrites the `repo` in each event it receives.
- **The web UI isn't a target.** It runs in a browser over the harness or the demo; nothing there
  connects to a remote. Remote mode is a native-app feature (a "Better than the web UI, on purpose"
  entry in the GPUI decisions doc). The harness gets an agent transport only for tests (below).

### Where each request runs

The router has 215 routes: about 130 run on the agent, about 55 are the forge's, about 30 are the
app's alone, and 4 answer from both (`appInfo`, `diagnostics`, the two logs). The full inventory
is under [What remote mode disables](#what-remote-mode-disables).

- **On the agent: the repository.** Every read and write that takes a `repo` or a path on disk:
  `openRepo`, `graph` and its relatives, `sidebar`, `fileList`, `diffContents`, `blobBytes`,
  `commitDetails`, blame, file history, find, LFS, submodules, the write pipeline and its queue,
  the undo journal, staging, `watchRepo` and `holdRepo`, `fetch`/`pull`/`push`/`clone` (git's network,
  on the remote), `authAnswer` (askpass runs there), `scanFolders`, `peekRepo`,
  `suggestReposFolder`, `worktreeAdd`. gix and the git CLI run there, as does the watcher.
- **Local: the app.** Settings and profiles (`loadState`, `saveSettings`, …), forge accounts and
  tokens, updates, logs, fonts, `openUrl`, `pickFolder`, `saveExport`, `relaunchApp`, the
  diagnostics' local half. These never touch a repository.
- **Local, with facts from the agent: the forge.** Every `forge*` request that takes a `repo`
  needs the repository's remotes (`forge_remotes_of`: about 45 handlers), and a few need more:
  `forgeBranchMrs` and `forgeCachedMrs` read branch tips (`badge_refs`), `forgeReviewDiff` runs
  `git merge-base` and a diff (`files_here`, `work_out_unsent`), `forgeStack` reads branches, and
  `avatar` takes the repository's forge remotes to pick an account. In process they read the
  `RepoHandle`. Remote, the local core asks the agent for those facts (a `forgeFacts` read: remotes,
  and the refs or merge-base asked for) and caches the remotes until a `repoChanged` says the
  config changed. This is the one place the core itself changes shape: the forge handlers take a
  `RepoFacts` trait instead of a `RepoHandle`, with a local and a remote implementation.
- **Disabled or adapted.** The openers (`openIn`, `openFolder`, `listOpeners*`, `validateEditorTemplate`),
  which launch local programs on local paths. See the inventory.

The other direction exists too. Askpass's "Use SSH instead" asks the forge for the project's SSH
URL (`set_forge_ssh_url`), and the forge is local, so the agent asks the app over the same pipe.
The pipe carries calls both ways.

### Events, progress and long operations

The core pushes everything through one broadcast channel (`EventBus`): `repoChanged`,
`refsUpdated`, `opStarted`/`opProgress`/`opOutput`/`opFinished`, `journalChanged`,
`queueChanged`, `authWaiting`/`authResolved`. The agent subscribes once and sends each event as a
frame of its own, between replies; the app's `AgentClient` turns them back into `AppEvent`s
(already `Deserialize`) on the app's bus, with the repo id rewritten. Nothing about a long
operation changes: a fetch's progress is `opProgress` events, its end `opFinished`, and `cancelOp`
is a request like any other. In the spike one commit sent 8 events.

What the pipe needs that the in-process bus doesn't:

- **Back-pressure.** The in-process bus drops events for a lagging subscriber; the pipe should
  never block a reply behind events. The agent coalesces `opProgress` per op (the last one wins) when
  the pipe's write queue is behind, as the harness's socket drops a frame past its queue.
- **Ordering.** One ordered pipe: an event sent after a reply arrives after it, as in process.
- **Disconnects.** A dropped connection ends every request in flight with a `Disconnected`
  error, marks the connection's tabs "Reconnecting…", and retries with backoff. An op running on
  the remote when the pipe drops is cancelled by the agent (stdin closed: it cancels its ops,
  unwatches and exits; the spike's agent only unwatches and exits), because no one can answer its
  prompts.

### The pipe

Frames, as the spike had them (now `crates/gitvolt-remote/src/frame.rs`, [The pipe as
built](#the-pipe-as-built)): a `u32` length, a kind byte, a `u32` id, the payload. Requests and
replies are JSON, exactly what `Api::call` takes and returns;
`blobBytes`' reply is the bytes as they are, as the harness sends a binary WebSocket frame. Kinds:
request, control (the typed calls), JSON reply, bytes reply, error, event, and for the reverse
direction a call from the agent and its answer.

Two additions the spike's numbers ask for (below):

- **Compression.** A frame over 1 KB is zstd-compressed (a flag in the kind byte). The 2,000-row
  graph is 808 KB of JSON and 87 KB at zstd level 3. ssh's own `Compression yes` is zlib and off
  by default; GitVolt can't rely on it.
- **No head-of-line blocking.** A reply over 64 KB goes out in 64 KB chunks, interleaved with
  other replies, so the WIP lists (6 KB) don't wait behind the graph on a slow link.

### Starting the agent: upload, exec, cleanup

One ssh connection does everything; its stdin and stdout become the pipe. (This is Linux's side; over
ssh the line has a few words more, for [Windows machines](#windows-machines).) The app runs
`ssh <host> sh -c '<bootstrap>'` (`docker exec -i <c> sh -c '…'`), with a short POSIX `sh` script as
the argument (`crates/gitvolt-remote/src/bootstrap.sh`). ssh hands the remote login shell one line,
so the script travels as one, with no single quote, backslash or `!` in it: bash, dash, csh and fish
all pass it on. It speaks in `GITVOLT-BOOT …` lines until the agent takes over; anything else before
them (a login script's greeting) is logged and skipped. The script:

1. **Checks the platform.** `uname -s` must be `Linux`; `uname -m` picks the build: `x86_64`, or
   `aarch64`/`arm64`. Anything else (armv7l, riscv64, a BSD, macOS) ends with "GitVolt's agent runs
   on 64-bit Linux (x86_64 or arm64); this machine is <uname -sm>" ("Linux and Windows" once the app
   has a Windows agent).
2. **Picks the folder,** as the user chose: `/tmp/gitvolt-<uid>` (`id -u`), `$XDG_RUNTIME_DIR/gitvolt`
   (`/tmp/gitvolt-<uid>` without one), `~/.cache/gitvolt-agent` (the `noexec` fallback, only with the
   user's OK) or a folder they named. It's created with `umask 077` and `mkdir`, then checked: a
   directory, not a link, owned by this user, mode 0700 (`[ -L ]`, `[ -d ]` and `ls -ldn`'s mode and
   uid). One that fails (another user made `/tmp/gitvolt-1000` first) is refused, never chmod'ed or
   reused; the app then offers the fallback.
3. **Checks it runs programs:** a shebang-less one-line script in the agent's subfolder, run once:
   a `noexec` mount refuses it (126) before anything is uploaded.
4. **Looks for this version:** `<folder>/agent-<version>-<key>/gitvolt-agent`, the key 16 hex digits
   of the `.xz` asset's SHA-256 this build carries (a local build's: `agent-dev-<its digest>`).
   Present and `--version` answers `gitvolt-agent <version>`: go to 6.
5. **Asks for the binary.** It prints `NEED <arch> <formats>`, the ones it can unpack, best first,
   among `xz` (busybox has it, most distributions' container images don't), `gzip`, and `raw`; the
   app answers `<format> <size> <sha256>` and that many bytes: the release's asset for the remote's
   architecture (12.5 MB raw, 3.8 MB xz, 5.2 MB gzip today; see [Size](#size)), or a local build
   raw. The script writes them to a temp name in the subfolder (`head -c`), checks the size, and the
   SHA-256 if `sha256sum` exists (ssh already checks integrity; this catches a truncated write),
   unpacks them, `chmod 700`, then `mv`s it into place (atomic, so two apps connecting at once don't
   see half a file), and asks it `--version`. The app writes nothing more until the agent's hello,
   so `head` can't read past the upload.
6. **Runs it:** prints `READY`, then `exec <folder>/…/gitvolt-agent --stdio --root <folder>`, with
   `--remove-on-exit` when the user doesn't keep the agent. From here the connection is the pipe.
   The agent's first frame is a hello with its version, the protocol version and its platform.

Failures, each with its own message and no partial state left behind:

| Failure | How it shows | What the app offers |
|---|---|---|
| `noexec` temp folder | step 3's probe exits 126 | "The remote's /tmp/gitvolt-1000 doesn't allow running programs." Use `~/.cache/gitvolt-agent/` (asked once per host, remembered locally), or a folder they name |
| No space | a write fails, and `df` says under 20 MB is free | "Not enough space in <folder> (needs about 17 MB)" |
| Unsupported arch or OS | step 1 | the message above |
| No agent for the arch | a build without pins (from source), or a local agent of the other arch | the download's or the local agent's own message |
| No `sh` (distroless containers) | exit 126 or 127 before the bootstrap spoke | "This container has no shell (sh), which GitVolt's agent needs"; `docker cp` of the agent, then `docker exec -i <c> /path --stdio`, as a later option |
| The ssh login shell can't run `sh` | the same, over ssh | "The login shell on the remote couldn't run sh, which GitVolt starts its agent with" |
| No `uname`, `head`, `id`, `ls`… | the script's first check | "The remote has no head, which GitVolt needs to start its agent" |
| Version mismatch | hello's protocol version | a different version's folder is a different path, so an old agent is never run; a stale one is just unused |
| An old agent left behind | | the agent removes sibling `agent-*` folders on start whose lock isn't held (each agent holds `flock` on its folder while it runs) and that are older than a day |
| ssh fails (auth, DNS) | ssh's exit status 255 and its stderr | ssh's own message, shown as is |
| Host key unknown or changed | `StrictHostKeyChecking=yes` on the command: exit 255, "Host key verification failed" | "Connect once with ssh in a terminal" (`BootError::HostKey`); never accepted for the user |
| Passphrase or password prompts | `SSH_ASKPASS` | GitVolt's credential prompt, as for `git fetch` today |

`$XDG_RUNTIME_DIR` has a catch: systemd-logind removes it when the user's last session ends, and
an ssh connection is often the only session. Kept agents then don't survive a disconnect there,
only in `/tmp`. The "keep the agent" option should prefer `/tmp/gitvolt-<uid>/` when it's on (see
[Open questions](#open-questions)).

The agent's own state follows the same rule. Its data dir (the journal, temp index files,
`remote-tags/`) is a subfolder of its folder, not `~/.local/share`; its settings come from the app
(the hello's answer carries what the core reads from the settings store: Prune and Push follow
tags, the profile's emails that say which branches are yours, `me.rs`, and its extra git config). Log lines go to stderr, which ssh carries back; the app writes
them to its own log with the host's name.

### Windows machines

The same one ssh connection, the same words (`NEED`, `READY`, `FAIL`), the same checks; PowerShell in
`sh`'s place (`bootstrap.ps1`). What a spike against Windows 11's OpenSSH 9.5 found (December 2026), and
what follows from it:

- **Which system it is, from the first command, without a round trip for Linux.** sshd there hands the
  line to cmd (its default), Windows PowerShell, PowerShell 7 or Git Bash, as the machine is set up.
  One line suits them all (`login_line`): `true '<cmd's>' \'' ; <PowerShell's> #'; sh -c
  '<bootstrap.sh>' sh '<loader>'`. A Unix login shell ignores `true`'s arguments (`\'` is a quote of its own,
  so all of PowerShell's part is in one) and runs `sh`, last. There's no `exec`: a restricted shell (rbash)
  refuses it, and 2.1.0's plain `sh -c` worked there. cmd has no single
  quotes: it runs what's after the `&` inside them and skips the rest as a `rem`. PowerShell finds no
  `true`, reads the backslash as itself, runs its part, and the rest is a comment, so an `sh` on that PATH (Git's,
  Scoop's) never gets the script with its quotes lost. As a login shell on Linux it hands the whole line to
  `sh`. Git Bash's `sh` runs the script, whose `uname` says MINGW, and which starts PowerShell itself.
- **The script goes through stdin.** cmd's line holds 8,191 characters, and `bootstrap.sh` is already in
  it. So the line only has a loader (`LOADER`, 0.6 KB, three times): it says `GITVOLT-BOOT WINDOWS`, and
  the app answers with `bootstrap.ps1`'s size and bytes.
- **stdin is read raw, and not by .NET's console stream.** That one waits on the pipe's handle before it
  reads, and OpenSSH for Windows gives its programs overlapped pipes, whose handle is signalled only by a
  finished read: most reads hung for good. A pipe stream over the same handle (`AnonymousPipeClientStream`;
  the handle comes from the console stream's private `_handle`, there's no public way in PowerShell 5)
  had none in 600 round trips. A .NET without that field is told (`FAIL dotnet`). `-InputFormat None` keeps PowerShell's own host off stdin.
- **Whatever runs there must keep reading stdin.** sshd writes a program's stdin and reads its stdout on one
  thread, and the write waits: a program blocked on its stdout while input waits is a deadlock, and it
  outlives the connection. The agent reads without waiting on its writes (`serve_until`, the outbox); the
  bootstrap reads all the app sent before it says anything, a failed upload's rest included.
- **PowerShell stays, as the agent's parent.** Windows has no `exec`. sshd ends everything it started
  when the shell ends, so PowerShell waits (some 90 MB while connected), its own stdin and stdout the
  agent's. That solves removal too: a running program can't remove its own file, so PowerShell does once
  the agent ended, on a dropped link as well (sshd closes stdin, and lets them finish). If both were
  killed, the next agent's start removes it (`.remove`).
- **The folder** is `%LOCALAPPDATA%\Temp\gitvolt-agent` (both choices of the form: there's no
  `$XDG_RUNTIME_DIR`), with an ACL of its own: the user, the administrators and the system. The
  temp folder's can't be relied on: the machine tested let another local group write there. One that exists must be a
  folder, not a link or a junction, owned by the user or the administrators (who own what an
  administrator's ssh session makes), with no one else let in; it's refused otherwise, never repaired, by
  the bootstrap and again by the agent. A folder the user names must also be in one whose ACL lets no
  other account delete or replace things (`FAIL parent`); a drive's root, where others may only add, passes.
- **The checked folder stays the one used.** The checks go by path, and an account that may delete in the temp folder
  could swap the folder right after. So the bootstrap first opens the folder itself without sharing deletion, a link
  not followed, and only then checks it; it keeps that handle until the agent ended. Once `.lock` is open it checks
  the folder and the agent's subfolder again. NTFS refuses to rename any folder above an open file (tested, POSIX
  renames too), but that alone isn't enough: a junction that led to `.lock` can still be replaced. .NET opens only
  files, so the handle comes from its private `Win32Native.SafeCreateFile` (`FAIL dotnet` without it); an `Add-Type`
  would compile through files in the temp folder.
- **Locks** are open handles: the bootstrap and the agent hold `.lock` open without sharing deletion,
  and whoever removes a subfolder opens it for itself alone first. No `flock`, no marks.
- **A second agent of the same connection** asks the first to stop through a named event
  (`Global\gitvolt-agent-<session>-<pid>-<nonce>`), which only that agent has. Every account can make events there,
  so the nonce is random and told only by the session's note in the agent's folder, the event's ACL is the
  user's alone, and one of that name already there is refused.
- **Format:** gzip or raw; .NET unpacks gzip, and nothing there unpacks xz. Its SHA-256 is always checked
  as it arrives. A kept agent isn't hashed again at each start, there or on Linux: hashing 12 MB takes some 10 ms, but there's
  nothing to compare with. The app's pins are of the packed files, and a digest kept beside the agent could be
  replaced by whoever could replace the agent.
- **What didn't get in the way:** the execution policy (it governs script files, not `-Command`), SmartScreen (the
  file has no Mark of the Web), Defender's real-time protection. What may: AppLocker or App Control, which
  limits PowerShell's language (`FAIL language`) or blocks the agent (`FAIL blocked`, with Windows' own
  words). GitVolt changes none of these.
- **Measured** on a local network: about 1 s to `READY` with the gzipped agent (4.9 MB, 11.5 MB unpacked)
  sent, about 0.5 s with it there, most of that ssh and PowerShell starting; a small native program's
  round trip is 0.5 ms.

| Failure | How it shows | What the app says |
|---|---|---|
| The app's agent has no Windows build | the loader answered | "Windows machines aren't supported as remotes yet: the remote must be Linux" |
| PowerShell didn't start | cmd's or PowerShell's words about `true`, and no loader | "This is a Windows machine, and Windows PowerShell … didn't run there" |
| A .NET without the private parts used | `FAIL dotnet <part>` | "Windows PowerShell on this machine isn't one GitVolt knows how to start its agent with", and the part |
| A named folder others can replace | `FAIL parent` | "Other accounts on the remote can replace what's in <parent>", and to name another |
| Constrained language mode | the loader's `FAIL language` | that a policy there limits PowerShell |
| The agent blocked | `Process.Start`'s error: 5, 225, 226, 1260, 4551 | "Windows on the remote didn't let GitVolt's agent run from <folder>", and why |

**Paths** there are Windows', whatever the app runs on, so a remote tab's path never goes through
`std::path`, which reads by the rules of the machine it runs on: `os_path.rs` goes by how the path is
written (a tab's label, `../x` in the worktree menu, the title's worktree, a pasted path). `~/x` is joined to the home
folder the agent names, with that machine's separator. The folder browser goes up from `C:\` to the
machine's drives (`listFolders` of `/`).

**Agent 0.1.0** serves Linux as before: the pipe's `PROTOCOL` is unchanged, and it never sees any of
this.

### The environment on the remote

- **The login shell's environment.** The core captures the login shell's environment once
  (`shellenv`), so `PATH` additions and `SSH_AUTH_SOCK` apply when GitVolt starts from a launcher.
  `ssh host cmd` runs a non-login, non-interactive shell, so the agent does the same capture on the
  remote. `ssh -A`'s forwarded `SSH_AUTH_SOCK` must win over a login profile's own.
- **Askpass runs on the remote.** git there runs the agent binary as `GIT_ASKPASS`/`SSH_ASKPASS`;
  it asks the agent over a Unix socket in the agent's folder (same checks as today: 0600,
  `SO_PEERCRED`, a session token), the agent sends `authWaiting` up the pipe, and the answer comes
  back as `authAnswer`. Nothing changes in the UI.
- **Profiles' extra git config** (`-c include.path=<local file>`) names a local file. The agent gets
  its contents and writes it in its folder for the session, or remote tabs go without it (open
  question).
- **Containers:** `docker exec` runs as the image's user, often root, and a bind-mounted repository
  is then owned by another uid: git's `safe.directory` refuses it ("dubious ownership"), and GitVolt
  doesn't set `safe.directory`. The form gets a "User" field (`docker exec -u`); the message names it.

## Security

SECURITY.md's model holds; remote mode adds these points.

- **The agent runs as the user who connected,** with that user's rights, as `git` in an ssh shell
  does. It's the same code as the app's core, built without the forge client, the keyring, HTTP or
  the openers. It opens no listening port and makes no network connection of its own: its only
  channel is the stdin and stdout ssh or `docker exec` gave it, so whoever can talk to it already
  has a shell as that user. git's own network (fetch, push) is git's, as today.
- **The binary comes from the agent's own GitHub release** (`agent/v<version>`), downloaded once per
  agent version and architecture over https from the release download URL (only GitHub's asset
  hosts may serve its redirect), and kept only if its SHA-256 is the one this app's build carries for
  it (`packaging/agent.json`, embedded in a packaged build). It's cached in the app's data dir (0700)
  and never run, or even unpacked, on the local machine. On the remote it's written into a folder
  only the user can read and checked by size (and SHA-256 where the remote has `sha256sum`) before
  it runs. A folder another user created is refused, not repaired. A build from source carries no
  pins and downloads nothing; `GITVOLT_AGENT_BINARY` names a local build to send instead.
- **Tokens never cross the pipe.** Forge requests run locally; the agent never sees a forge token.
  Credentials git asks for on the remote go through askpass to the app's prompt and back, as they
  do locally, and the agent doesn't keep them.
- **Repository content parsing stays local.** PDFs, Mermaid diagrams and videos are parsed by the
  app's existing workers, on bytes from `blobBytes`; images, fonts, sounds and Markdown in the app's
  process as today. The agent parses no preview format, so it needs no worker, and the threshold's
  "Load" button means a big file isn't even fetched without a click. The agent does what the core
  does today on a local repository: git, gix, the watcher, the text diff.
- **Repository config runs where the repository is.** `core.fsmonitor`, hooks and the rest run on
  the remote, as in an ssh shell there. Opening a remote repository is as safe as running
  `git status` in it over ssh: no more, no less.
- **PRIVACY.md** gets a section: GitVolt connects to the hosts and containers you name, through your
  own `ssh`/`docker`/`podman`; it sends them its agent and your requests, and nothing else leaves
  for anywhere new.
- **The app doesn't trust the agent.** Whoever controls the machine controls what its agent says (a
  security review in December 2026 went through what a hostile one could do; SECURITY.md has the
  list). So the app takes only what it asked for, bounded: its reads are capped by what each message
  is, its events count only for what it opened through the agent and the ops it saw start there, a
  credential prompt is one of those ops' and names the machine, its one call into the app is
  answered only while the user's op runs, and the forge hears of a remote repository's project only
  once the user agreed to it on that machine ([The app's side](#the-apps-side)). A path opened from a
  remote tab opens on that machine.

## What remote mode disables

From the router's table and the native app's local features. "Agent" means the request runs
there unchanged.

| Request or feature | Remote mode |
|---|---|
| Repository reads and writes (`openRepo` … `pushTags`, about 130 routes) | agent |
| `scanRepos`, `scanFolders`, `suggestReposFolder`, `peekRepo`, `clone` (the destination), `worktreeAdd`, `suggestWorktreePath` | agent, on the remote's folders and home |
| `pickFolder` | replaced by the remote folder browser: a new `listFolders` read on the agent (folders only, one level, with a repository mark) |
| `openIn`, `openFolder`, `listOpeners`, `listOpenersFor` | VS Code-family editors get `code --remote ssh-remote+<host> <path>` (`vscode-remote://ssh-remote+<host><path>`; containers: `attached-container+<hex id>`). File managers, the system chooser and the default app are hidden. "Open a copy" (the open cache that old versions already use, `with_open_cache`) opens a read-only local copy of a file |
| `validateEditorTemplate`, custom editor templates | local editors only; hidden for remote tabs |
| Terminal editors (`Terminal=true` desktop entries, vim and the like) | hidden; `ssh -t <host> <editor> <path>` in a local terminal is a later option |
| `blobBytes`: images, PDFs, videos, audio, fonts | fetched by themselves up to the threshold (500 KB, Settings); over it, "Load (2.3 MB)" |
| Video previews (libmpv) | play from the fetched bytes, as an old version's video does today; never streamed from a remote path |
| `forge*` with a `repo` | local, with the agent's facts (above) |
| `avatar` | local; the repository's remotes from the agent |
| `saveExport` | local save dialog; the content comes from the agent |
| `signature` | agent: gpg/ssh verification uses the remote's keyring and `allowedSignersFile` (what `git log --show-signature` there would say) |
| `appInfo`, `diagnostics` | both: the app's, plus the agent's git version, platform and agent version |
| `commandLog`, `requestLog` | both, merged, each entry with its host |
| `fontFamilies`, settings, profiles, forge accounts, updates, logs, `openUrl`, `relaunchApp` | local, unchanged |
| Single instance, `launchRepo`, `takeOpenRequests` | local; a `gitvolt ssh://host/path` argument is a later option |
| Drag a folder onto the window to open it | local paths only |
| Spell check, themes, keyboard shortcuts | local, unchanged |

## What's built

The agent and its pipe, tested over a local pipe; the bootstrap, tested through a local `sh` and
through real sshd and `docker exec` in a container; the download, and the release workflow that
builds and pins the agents; the native app's side: a tab served by an agent; and the connection
form that opens one, with its connections' lifecycle ([The connection form](#the-connection-form)).

### The crates

- **`gitvolt-remote`**: what both ends share and the app's end. `frame` (the frames, zstd, the 64 KB
  chunks and their reassembly), `outbox` (each end's one writer: chunks round robin, an op's progress
  coalesced), `proto` (the hello, the welcome, the settings, controls, calls) and `client`
  (`AgentClient`). A crate of its own so the app links the client without the agent's serve loop,
  folder and askpass relay, and so it builds on every platform the app does; the agent is
  Linux and Windows in what ships. Its core dependency is without the `desktop` feature: it needs only
  `Request`, `AppEvent` and `GbError` (now `Deserialize` too, for errors coming back).
- **`gitvolt-agent`**: the binary (`src/main.rs`), the serve loop (`src/lib.rs`, `serve` over any
  `AsyncRead`/`AsyncWrite`) and the folder (`src/folder.rs`). It builds the core with
  `default-features = false`.
- **The core's `desktop` feature** (default on): the router's rows only the desktop serves carry
  `#[cfg(feature = "desktop")]` (the forge's 53, settings and profiles, openers, updates, fonts,
  logs, `pickFolder`, `saveExport`, `networkStatus`, `setProxyPassword`, `launchRepo`,
  `takeOpenRequests`: 83 of 217), and `fontdb` is optional. The `Request` enum stays whole, so
  either end reads any request; `routes!` also makes `Request::desktop_only` from those rows, and
  `Api::as_remote_agent` refuses them at run time too (`<method> isn't served by the remote agent:
  it runs in the app`), so a workspace build, where Cargo turns the feature on for every member,
  answers the same. The desktop's modules still compile without the feature (`lib.rs` allows their
  dead code there), and fat LTO leaves out what nothing reaches.

- **`gitvolt-remote::bootstrap`**: `Transport` (`Ssh`, `Docker`, `Podman`, and `Command` for tests
  and later transports such as `wsl.exe --exec`) builds the command; `script` the one-line
  bootstrap from `bootstrap.sh` and the app's values (version, each architecture's key, the folder,
  keep), all checked against a small character set before they go in; `AgentSource` is where the
  agent comes from: `AgentDownloads` or `LocalAgent`; `start` runs it and connects the client;
  `BootError` is the failure table.
- **`gitvolt-core::updates::agent`**: `AgentDownloads`, the release's agents (`AgentTarget`,
  `AgentFormat`, `asset_name`), downloaded through the update code's `UpdateSource` (the forge's
  `GitHubReleases`: the Network settings' proxy and trust, the release download URL and GitHub's
  asset hosts only, no token) from `releases/download/agent/v<version>/`, checked against
  `AgentPins` (`PINS_JSON`, packaging/agent.json, in a packaged build), cached in
  `<dir>/<agent version>/`, one download at a time.
- **The release** (`.github/workflows/agent-release.yml`, on `agent/v*` tags, docs/releasing.md):
  each architecture on its own runner (`ubuntu-24.04`, `ubuntu-24.04-arm`), `--profile agent --target
  <arch>-unknown-linux-musl` with Ubuntu's `musl-tools` for zstd's C, checked static and run
  (`--version` must say the tag's version), then `xz -9e` and `gzip -9`, published with `SHA256SUMS`
  as "GitVolt remote agent <version>". `just pin-agent <version>` writes `packaging/agent.json` from
  the published `SHA256SUMS` (each asset also checked against GitHub's own digest): the agent isn't
  built reproducibly across machines, so only the bytes published can be pinned. The app's release
  (`release.yml`) builds no agent: each app job checks that `packaging/agent.json` has real digests
  (placeholders fail a release) and that the binary carries them all (`scripts/check-agent-pins.sh`;
  the Windows job's own lines).

### The pipe as built

A frame is `u32` length, kind byte, `u32` id, payload, as the spike's. The kind byte's top bits
are flags: `0x80` compressed, `0x40` more frames of this message follow.

| Kind | Direction | Id | Payload |
|---|---|---|---|
| `Hello` | agent → app, first | 0 | `{protocol, agentVersion, facts: {os, arch, gitVersion, folder, folderWritable, folderExec, pid}}` |
| `Welcome` | app → agent, the answer | 0 | `{protocol, settings: {prune, pushFollowTags, meEmails}}` |
| `Request` | app → agent | the app's | a `Request` as JSON |
| `Json`, `Bytes`, `Error` | agent → app | the request's | its reply, `blobBytes`' bytes as they are, or its `GbError` |
| `Control` | app → agent | 0 | `{control: "showWorktree" \| "settings", params}`, no reply |
| `Event` | agent → app | 0; an `opStarted`'s, the request its op runs for (0: none) | an `AppEvent` |
| `Call` | agent → app | the agent's | `{call: "forgeSshUrl", params: {url}}` |
| `CallJson`, `CallError` | app → agent | the call's | its answer, or a `GbError` |

- **Compression and chunks.** A message over 1 KB is zstd-compressed (level 3) whole when that
  makes it smaller, then cut in 64 KB frames. Each end has one writer and one queue (`Outbox`); it
  writes one frame of the message at its head and puts the rest at the back, so a small reply waits
  behind at most one chunk of a big one. A message is reassembled by its kind and id; over 1 GiB,
  assembled or decompressed, the pipe is refused. The app's end bounds what it reads by what it is
  (`client.rs`): a `Bytes` reply to a request waiting up to the core's cap on a file read whole
  (`MAX_FORCED_BYTES`, 64 MB), a `Json` reply 128 MB, anything else (an event, a call, an error, the
  hello) 256 KB, zstd's output stopped at the same bound; a reply no request waits for is dropped,
  frame by frame, before it's put together; at most 64 messages begun at once, 256 MB together. A
  message past its bound, or past what the messages begun may hold, is dropped and its frames still
  to come skipped (`Inbox::push_or_drop`): the request waiting for it fails ("The remote agent's
  answer was too large to read"), a call is answered with an error, an event is gone, and the pipe
  goes on; only a malformed stream (a bad frame, too many messages begun) ends it. Requests whose
  reply may be bytes (`call`: a preview's `blobBytes`) wait three at once, the next its turn. The
  agent's stderr lines are cut at 4 KB and redacted before the log; 256 events wait for the app at
  most.
- **Events.** The agent subscribes to the core's bus once and sends each event as it comes. An
  `opProgress` replaces the same op's progress still queued (the newer one goes at the end, so it
  never overtakes what came before it): when the pipe falls behind, only the latest goes. An
  `opStarted`'s frame has the id of the app's request the op runs for: the agent runs each request
  under `ops::for_request(id)`, a task-local the core's `OpRegistry::begin` reads into
  `OpEntry::request`. An error or an event past 256 KB is cut to fit before it goes (an error's
  stderr to its head and tail, its message and an op's message or output line to their head, with
  "… (N more bytes)"), so a hook's megabyte of output arrives as the real error.
- **Hello.** The agent speaks first; the app answers with the welcome, and nothing else is read
  before it. A welcome of another protocol (`PROTOCOL`, 2) is answered with an `Error` of id 0
  saying both versions, then the agent closes the pipe and exits 2 with the same line on stderr.
  The client refuses a hello of another protocol the same way.
- **Controls** are applied in the order they come, before the next message is read: a request sent
  after `settings` sees them. Requests each run as their own task, so their replies come in the
  order they finish.
- **The reverse call.** The agent starts askpass on its own socket in its folder, with itself as
  `GIT_ASKPASS`; an HTTPS prompt's "Use SSH instead" asks the app `forgeSshUrl` (two seconds at
  most, as locally), and a `null` or an error falls back to the URL derived from the HTTPS one. The
  app answers only while an op of one of the user's requests runs there (below, "Ids"; the call comes
  just before the prompt it's for, so it can't wait for the prompt itself), one call at a time, three
  for each request: an agent can't make the forge answer for whatever project it names, whenever it
  likes.
- **A second agent of the same connection.** A link that drops without the remote noticing (sshd keeps
  the session until its TCP keepalive gives up, hours) leaves the agent running, its stdin open. The app
  names each connection (`--session <hex>`, the same across its reconnects and the app's restarts: kept
  by connection key in the data folder's `remote-sessions.json`); the new agent finds the old one's pid
  in `<folder>/session-<hex>.pid` and, if that's this user's `gitvolt-agent` and its command line says
  `--session <hex>` (a pid since reused is someone else's), sends it SIGTERM, which ends it as a closed
  stdin does (`serve_until`). The bootstrap's lock fd (`--boot-lock`) is closed once the agent holds its
  own lock, read through the fd rather than `/proc`; one that isn't that lock is marked close-on-exec,
  so git and the login shell never inherit it. The ssh command's
  `ServerAliveInterval=15`, `ServerAliveCountMax=4` notice a dead link on the app's side within a
  minute.
- **Shutdown.** When stdin closes, the agent cancels every running op (no one can answer its
  prompts), unwatches, releases its holds, gives the requests still running five seconds, sends
  what's queued and exits 0. In the client, a closed pipe ends every request waiting with a
  `Network` error, "The connection to the remote agent closed", whose `stderr` is the agent's last
  50 lines.
- **A crash.** The agent's panic hook writes one line, `gitvolt-agent: internal error: <message>
  (<file>:<line>)`, redacted; with the `agent` profile's `panic = "abort"` it's the last thing on
  stderr. The client makes it the disconnect's message ("The remote agent stopped on an internal
  error: …").

### The app's side

- **Wire forms.** `Request` is `Serialize`, as it's read (`{method, params}`); a field holding a secret
  (an account's token, the proxy password, an opener's activation token) is skipped, so a secret never
  leaves as JSON, and those requests are the desktop's anyway. The graph's payload and delta types are
  `Deserialize`, and a `graph` reply with `since` (`GraphReply`) becomes the `GraphAnswer` a local read
  gives (`From<GraphReply>`). The delta property test reads each delta and payload back from JSON before
  applying it.
- **`Backends`** (`crates/gitvolt-gpui/src/backend.rs`) is what the views ask, in the `Api`'s place:
  `dispatch`, `call`, `show_worktree`, `subscribe`, and `reads::Core`. With no connection, every request
  goes to the core here as before, not even serialized. With one, a request whose `params.repo` is a
  remote repository goes to its agent as JSON, with the agent's id; `cancelOp`, `authAnswer` and
  `authUseSsh` go by their id's connection; `unwatchAll`, `releaseAll` and `releaseRepo` go to every
  backend; the desktop's requests (`Request::desktop_only`) and the rest stay here. `Backends::of(repo)`
  is a tab's `Backend`, `Local(Arc<Api>)` or `Remote(connection, agent id)`, each a `reads::Core`; a
  remote graph read is always the versioned one.
- **Ids.** The app numbers remote repositories from `REMOTE_REPOS` (2^19, inside a tab id's 20 core
  bits), one per connection and agent id, the same each time it's opened; an op's or a credential
  prompt's id carries its connection's number from bit 40 up, and an agent's own id past bit 40 is
  dropped (it would be another connection's). An agent's events come on a stream of their own
  (`remote_events`, merged with the core's in `GitVolt::listen`) with their repository, op and prompt ids
  rewritten; one about a repository the app didn't open through it is dropped, and the app's own
  (`openRequested`, `updateChanged`) never come from an agent. An op's events count once the app saw
  its `opStarted` there (`Seen`, 256 ops at most; when full, or when the app's events fell behind, the
  ops of no request still waiting are let go, as their end may have been missed), until its
  `opFinished`. A credential prompt shows only for an op of one of the user's requests: a write or a
  fetch the user asked for (`users`; not the background fetch) is sent with `dispatch_noting`, its id
  noted in `Seen::asked` until its reply comes (`Asking`); an `opStarted` naming it counts as its op,
  four at most; an `authWaiting` for any other op, or once the request is answered, is dropped, so an
  agent can't pop a prompt of its own, though it can for the user's push as the push's git would. The
  agent's `interactive` flag is only shown. The prompt the app shows says which machine asks
  ("build-01 asks:", `Backends::prompt_host`). A reply naming an op (a push's, a pull's, the queue's)
  is rewritten too.
- **Connections.** `Backends::connect(key, label, connect)` runs the `Connector` (the bootstrap's `start`,
  or `spawn_connector(cmd)`'s `AgentClient::spawn`), or takes the connection already open to `key`: a
  machine's tabs share its agent, and two connects at once to it share one start. The key is
  `Transport::key` (`ssh://ada@build-01:2222`, `docker://web`, `podman://ada@web`): an SSH host and a
  container of the same name are two machines. `label` (`ada@build-01:2222`, `web`) is only shown. The welcome carries `AgentSettings` from
  the store here, sent again after a `saveSettings`, `saveProfile`, `switchProfile` or an account added or
  removed. The agent's `forgeSshUrl` call is answered with `Api::forge_ssh_url`.
- **The forge's facts** (`gitvolt_core::api::RepoFacts`, `api/facts.rs`): the forge's handlers read a
  repository only through it: its remotes, refs' tips for the badges, a merge base, an MR's files and the
  lines of those the forge sent no diff for, a stack's prefills, the local templates and a branch's first
  commit (`FactsAsk`). Here `LocalFacts` answers from the handle, as the handlers did; the agent serves
  `forgeFacts` (not a desktop request) from the same code; and the app plugs an `AgentFacts` in for each
  remote repository (`Api::set_repo_facts`). Its profile settings (`Profile::repos`) go by its
  connection's key and its path there (`backend::profile_key`, `ssh://ada@build-01/srv/shop`), the forge's
  and the tab's (`Tab::settings_key`) alike; ones kept under `host:path` move there when its tab opens.
  A last tab's close forgets the repository only if no tab opened it since (`remote_opens`); else it's
  watched again. The
  remotes aren't cached yet: each forge request asks for them.
- **The forge asks first.** A remote repository's remotes are its agent's word: one naming a private
  project on a host the user has an account on would have the forge look it up with the token, and send
  its MRs' refs, commits and review files back to the agent. So `RepoFacts::machine` names the connection
  (`AgentFacts`: its key), and the core's `forge_remotes_asked` takes the host and path off every remote
  whose project (`forge_project_key`: `host/path`, the host in lower case) isn't in
  `Profile::remote_forge_projects[<connection key>]`: no forge request can be about it. `forgeRepoProjects`
  lists such a remote with `confirm` (its host, path and the account's kind, no project), and the MR
  section asks in its place: "Use your GitLab account for group/project on build-01?", with "Use my
  account" (and `forge.useAccountRemote` in Ctrl+P). The answer goes into the profile for that machine,
  then the forge is asked; another machine, or another transport to one of the same name, asks again.
- **`GitVolt::open_remote_tab(label, connect, path)`** (`app/lifecycle.rs`) connects, opens the repository,
  tells the agent the worktree shown, asks it to watch, and adds the tab after the active one. The tab
  isn't a recent and isn't saved: it's given a connector, not how the machine is reached (`GitVolt::reached`),
  which only the form knows.
- **What a remote tab disables** (`Tab::remote`): the openers. Its Open in lists say "Not on this
  machine", with why ("This repository is on another machine: its files can't be opened here"); its Open
  in file manager rows are disabled with it; the diff header's Open in button doesn't show; and the actions
  (a file or folder in an editor, the file manager, the default app) say it in a toast. Videos already
  play from the fetched bytes.
- **Previews past the limit.** A raw side (an image, a PDF, a video, a sound, a font) larger than
  Settings › Diffs and editors › "Largest preview loaded by itself" (`remotePreviewKb`, 500 KB) isn't
  fetched: the diff says "Large file on another machine — load it?" over "Load (600.0 KB)", which reads it
  whole, and a Markdown image past it says so in its place.

### The connection form

- **The Remote section** of the Open screen (`crates/gitvolt-gpui/src/open/remote.rs`, its `view` and
  `actions`), under Clone: SSH | Docker | Podman; the SSH host (an ssh-config alias or `user@host:port`,
  with `~/.ssh/config`'s `Host` names, patterns left out, as chips under it; `Include`s aren't followed),
  or the container and its user (`docker ps` / `podman ps`'s names, when the CLI answers within 5 s);
  the repository's path, absolute, with Browse…; the agent's folder, `/tmp/gitvolt-<uid>` ("kept across
  logouts, until the remote restarts") or `$XDG_RUNTIME_DIR` ("in memory, cleared when you log out"); and
  "Keep the agent there after disconnecting". Every control is a Tab stop; Enter in a field connects.
  "Open remote repository…" (`file.openRemote`, in Ctrl+P, the menu's File group and the tab bar's menu)
  opens an Open tab with the keyboard in the host, or while remote repositories are off, on "Download
  and enable".
- **The opt-in** (`open/remote/optin.rs`, `settings/remote.rs`): off, `remote_section` draws the
  explanation instead of the form, and `start_remote` connects nothing (a saved connection's row
  included; Recent connections stay saved). "Download and enable" runs `AgentDownloads::fetch`
  (both architectures' `.xz`, whether or not the feature is on yet), its progress in the button's
  row with Cancel in the button's place, so nothing moves; a failure says why in the box (offline or
  a TLS or proxy failure points at Settings › Network; a build from source says it has no agents and
  names `GITVOLT_AGENT_BINARY`), and the feature stays off. A local build (`GITVOLT_AGENT_BINARY`, in
  a build from source) needs no download: the button just turns it on. The setting is told to the
  downloads on each change (`settings_changed`, `sync_remote_enabled`) and at startup; off, `get`
  refuses what isn't kept already and `refresh` only removes older versions' folders. A remote
  without `xz` still gets its `.gz` agent when it first connects, with the feature on.
- **Connect** runs `Backends::connector(spec, progress, failed)`: the bootstrap's `command`, askpass's
  environment added for ssh (`Api::connect_prompts`: an interactive op of its own, registered only while
  the agent starts, so ssh's passphrase and password prompts come to the credential prompt), then
  `start_command_with`. Its `BootStep`s show in place ("Downloading GitVolt's agent for x86_64 machines
  (once per version)…", "Sending GitVolt's agent to the remote (3.8 MB, …)…", "Starting GitVolt's
  agent…"), with Cancel; each `BootError` is worded with what to do. The repository opens in the Open
  tab's place, and the profile keeps the connection (`Profile::remote_connections`: transport, target,
  user, path, folder, keep; never a secret), listed under "Recent connections" with Forget.
- **Host keys:** the ssh command says `StrictHostKeyChecking=yes` (after the caller's options, so a
  test's own wins), and a refused key is `BootError::HostKey`, "connect once with ssh in a terminal".
  Chosen over passing the question to askpass: the credential prompt is one line, often a password
  field, and accepting a key there is a single "yes" without the fingerprint and warnings a terminal
  shows in full. It overrides an ssh config's `accept-new` for GitVolt's connections.
- **`noexec`:** `BootError::NoExec` asks in place: "Use ~/.cache/gitvolt-agent", or a folder named in a
  field, then the same start again there; the answer is the saved connection's `folder`, so the machine
  isn't asked again.
- **The folder browser:** Browse… connects (or uses the connection open) and asks `listFolders`
  (`gitvolt_core::scan::list_folders`, a core request the agent serves): one level, `~` the home folder,
  hidden folders left out, a repository (a `.git`, or a bare one) marked, by name, at most 1,000 of a
  folder's first 20,000 entries. Any folder the user can read, as a local folder dialog. "Use this
  folder" fills the path.
- **The path** is absolute, or `~/…`: the app asks the agent where home is (`listFolders` of `~`, which
  agent 0.1.0 serves) and opens the absolute path, so both spellings are one repository. A Windows path
  (`C:\…`, `C:/…`, `\\server\share\…`, `~\…`) is taken for an SSH host once the app's agent has a Windows build
  (`Backends::windows_remotes`); until then it, and a Windows host (`BootError::Windows`), say that Windows
  isn't supported as a remote yet. The explanation and the SSH host's label follow the same switch, and the
  web UI's `REMOTE_WINDOWS` with it (a test compares it with the pins).
- **Connections** (`backend.rs`): a `Connector` is an `Fn` now, kept to start the agent again. A dropped
  pipe (`AgentClient::disconnected`) makes the connection `Reconnecting`: up to five tries, 1, 2, 4, 8 and
  16 s apart, each reopening its repositories under the same app ids (the agent's may differ:
  `Backend::Remote` and `AgentFacts` hold the app's id and ask the connection for the agent's), showing
  the worktrees shown and starting the watchers again, then telling each tab to read again
  (`refsUpdated`, `repoChanged`). Only the repositories a tab still shows reopen (the last tab on one
  closing forgets it, `forget_remote`), each on its own: one that vanished meanwhile leaves its tabs
  saying it's gone and the others open. A try by itself never prompts (`connect_prompts(false)`: askpass
  refuses, and the op's `auth_denied` says one was needed): one that would have asked for a password or a
  passphrase ends the tries at once, `Lost` with "connecting again needs your password or your key's
  passphrase", and Reconnect, the user's, may ask. After the tries it's `Lost`, with why (a crash's is the
  agent's last line), until Reconnect. A remote tab's banner says which, with Reconnect and Close connection. Close
  connection (also in the tab's menu) closes the machine's tabs, closes the pipe and waits up to 5 s for
  the agent to exit (removing itself unless kept); a machine whose last tab closes, and an Open tab's
  browser closed, let go of their connection the same way. Several tabs on one machine share one
  connection.
- **Tabs:** a server icon before a remote tab's name; its tooltip and the title say `host:path` and
  `host:name`.
- **After a restart** (`open/remote/waiting.rs`): a remote tab is saved in its place, with its alias, its tab group
  and how its machine is reached (`TabState::remote`, a `RemoteConnection` whose path is the worktree shown: never
  a secret). A start, or its profile's tabs coming up, puts it back in the strip at once and **contacts nothing**:
  no ssh, no docker, no DNS, no prompt, whether it's the active tab, clicked or in the background. It's an Open
  tab (`Tab::reconnect`) with a page of its own: the repository's name, `host:path`, "Not connected", **Connect**
  (the keyboard's on it, so Enter connects; an Enter still held from elsewhere doesn't) and "Edit connection…",
  the Remote box's form, filled in. The start's steps, Cancel, a failure and the `noexec` question show on the
  page. In the strip its name and server icon are a shade under the others', no dot, and a spinner stands in the
  ×'s place while it connects.
  - *Connect opens the machine's other waiting tabs too* (the same transport, target and user: the connection's
    key), each in its place, in the background: the user just allowed that machine, and they share the connection,
    so nothing asks twice. One that fails says so in its own tab. One whose connection is being edited is left.
  - *It's never a local path.* The saved tab is an Open one with no `path`; how it's reached is only in `remote`.
    A version before the field shows an Open tab in its place, in its group, and forgets the connection once it
    saves its tabs (Recent connections still has it); with `path` set it would have opened whatever repository
    this machine has there. A path opened doesn't take a waiting tab's place, as it does a blank Open tab's.
  - *Turned off* in the settings, the tab stays and shows the opt-in's explanation with "Download and enable".
  - *A profile switch* ends the connections of the profile left, and starts in progress; its tabs wait when it
    comes back. A saved group reopened still connects by itself: reopening it is the user's click.
  - Closed by itself, a remote tab isn't on the closed stack: `ClosedTab` has a path and nothing else.
- **The web UI** can't start ssh or docker: its Open screen's Remote section shows the opt-in's
  explanation, shortened (what it is, and three of its five points, in the same words; a test keeps
  them so), then "Open remote repository…" disabled with "Desktop app only…", and its
  `file.openRemote` opens the Open screen.
- **At startup** (`main.rs`'s `agent_source`): `AgentDownloads` over `GitHubReleases::github()` in
  `<data>/remote-agent`, made once (`Backends::set_agent_source`, and `set_agents` for the opt-in and
  Settings), told whether remote repositories are on, and `refresh()`ed in the background; in a
  build without pins (from source, or a package built before `just pin-agent`), `LocalAgent::from_env()`
  when `GITVOLT_AGENT_BINARY` is set. A release ignores the variable, saying so on stderr: it sends only an
  agent whose SHA-256 it carries.
- **Paths from a remote tab** (`Backends::open_beside`, `peek_beside`): a worktree's tab (Open in a new tab,
  a worktree just added, the checkout toast's link) and a submodule's open through the originating tab's
  connection (`OpenAs::from`), and a tab is "already showing" a path only on the same connection. The
  other requests that take a path and no repository stay the app's on purpose: the Open screen's
  (`openRepo` of a folder, `scanFolders`, `suggestReposFolder`, `clone`'s destination, `pickFolder`), the
  openers (disabled in a remote tab), a launch's or a dropped folder's path, and the profile's saved tabs with a
  path (a remote one has none). A remote tab's worktree dialog has no Browse… (this machine's folder
  dialog); `listFolders` goes to the connection by name.

### What the next steps get

**The native app's `Backend`** (from `reads::Core`): `gitvolt_remote::AgentClient`.

- `AgentClient::spawn(&mut cmd, settings, calls)` starts the command (the bootstrap's `ssh …`) with
  piped stdio, keeps its stderr (each line also goes to the app's log, target
  `gitvolt_remote::agent`) and returns the client and the `Child`; `connect(reader, writer, …)` does
  the same over any pipe. Both wait up to 30 s for the hello and send the welcome.
- `hello()`: the agent's version and the remote's facts.
- `call(&request)` and `dispatch(&request)`, as `Api::call` and `Api::dispatch`: any `Serialize`
  that writes `{"method", "params"}`. `Request` is `Serialize` now, its secret
  fields skipped ([The app's side](#the-apps-side)).
- `control(&Control::ShowWorktree { repo, worktree })`, `set_settings(AgentSettings::of(&settings,
  &profile))` whenever Settings › Git or the profile's accounts change.
- `subscribe()`: the agent's `AppEvent`s; the `Backend` rewrites their `repo` to the app's id.
- `close()`, and `disconnected()`, which resolves with why the pipe ended: "Reconnecting…" starts
  there.
- The `CallHandler` answers `Call::ForgeSshUrl { url }` with `ForgeHub::ssh_clone_url` (what
  `Api::start_askpass` wires locally); `refuse_calls()` answers nothing.
- The graph: `graph` with `since`, whose JSON is `GraphReply`; it becomes a `GraphAnswer` (`From<GraphReply>`,
  done).

**The connection form:** built ([The connection form](#the-connection-form)).

**The bootstrap and download,** for the connect:

- `AgentDownloads::new(Arc::new(GitHubReleases::github()), updates::agent::GITHUB_WEB,
  AgentPins::parse(PINS_JSON).ok() (packaged builds only), <data dir>/remote-agent)`, or
  `LocalAgent::from_env()` first when `GITVOLT_AGENT_BINARY` is set; `refresh()` once at startup (it
  asks the network only when another agent version's folder exists).
- `bootstrap::start(&Transport::ssh("ada@devbox:2222")?, &BootOptions { folder, keep }, &source,
  settings, calls)` gives a `Remote { client, child, booted }`; `start_command` takes the command
  from `transport.command(&script(…))` with the askpass environment added (`SSH_ASKPASS`,
  `SSH_ASKPASS_REQUIRE=force`), which the app wires as it does for git.
- `BootError::NoExec { folder }` is the prompt for the fallback: connect again with
  `AgentFolder::Cache` (or `Named`) once the user agrees, remembered per host. `Ssh { message }`
  is ssh's own words; the rest are worded for the UI already (`Display`, `Into<GbError>`).

The script's last step is `exec <folder>/agent-<version>-<key>/gitvolt-agent --stdio --root <folder>`
(`--remove-on-exit` added when the agent isn't kept).

- `--root` must be a directory of this user's, not a link, mode 0700; otherwise the agent exits 2
  with "<folder> isn't this user's private folder" on stderr, before any frame. The script's own
  checks come first; this is the agent not trusting them. A folder under a link (a `$HOME` that is
  one) still finds its own subfolder: the comparison is on the real path.
- `--remove-on-exit` removes the agent's own subfolder when it ends, unless another agent runs from
  it (it takes the `.lock` exclusively first) or a bootstrap is starting from it; the folder's `data/`
  stays. The bootstrap holds a shared `flock` on `<subfolder>/.lock` from before it checks the binary
  until the agent holds its own (`--boot-lock 9`: the agent closes that fd once its lock is taken), and
  leaves `.boot-<pid>` meanwhile (the agent, which has its pid, removes it): a remote without `flock`
  is covered by the mark alone, which narrows the race rather than closing it. An agent started this
  way leaves `.remove` in its subfolder: killed before it could remove itself, the next agent there
  removes the subfolder, however recent.
- A folder with an ACL (`ls -ldn` shows `drwx------+`) is refused, "has an ACL" (`BootError::HasAcl`):
  an ACL may let other users in whatever the mode says, and `getfacl` may not be there to tell a
  harmless one, so it's treated as a folder that isn't private; `setfacl -b` removes it.
- `--session <hex>` names the app's connection ([The pipe as built](#the-pipe-as-built)).
- Data in `<folder>/data/` (the journal, temp index files, remote tags), the askpass socket in
  `<folder>/`: nothing outside it.
- Each agent holds a shared `flock` on `<its subfolder>/.lock` and sets its time on start; it
  removes the other `agent-*` subfolders whose lock it can take and whose `.lock` (or, without one,
  the subfolder) is a day old. The script needs no cleanup of its own.
- `--version` prints `gitvolt-agent <version>`, the agent's own (its `Cargo.toml`'s, the
  `agent/v<version>` release line, not the app's): the script's "is this the expected version" check.
- `--no-login-shell` skips the login shell's environment (on by default: `ssh host cmd` runs a
  non-login shell). A forwarded `SSH_AUTH_SOCK` winning over a profile's own isn't done yet.
- Exit codes: 0 when the app closed the pipe, 2 refused (folder, protocol, welcome), 64 a usage
  error; a crash is an abort (signal 6) with its line on stderr. `GITVOLT_AGENT_LOG` sets the log
  filter (`warn` by default).
- `hello.facts.folderExec` says whether the folder is mounted `noexec`, for a folder the user named.

**The release.** Built, above. zstd is C (`zstd-sys`), so each architecture builds on a runner of
its own with Ubuntu's `musl-gcc` rather than cross-compiling (`cargo zigbuild` would need zig
downloaded and pinned). `just licenses` checks the agent's crates against the allow-list too.

### Tests

- `gitvolt-remote`'s unit tests: frames, compression, chunks and their reassembly interleaved,
  refused lengths and kinds; the outbox's round robin, coalescing, waiting and a gone reader; the
  client refusing another protocol, and failing what's in flight when the pipe closes. A hostile
  agent: replies to no request dropped unread, an event that's a zstd bomb or too big in chunks dropped
  with the pipe going on, an error too big failing its request only, bytes replies taking turns and too
  much at once failing one, a flood of messages begun ending the pipe, a long stderr line cut and
  redacted; a message's bound, compressed or not, and a dropped message's frames skipped.
- `gitvolt-agent`'s folder tests: a folder that isn't private refused, its own subfolder found,
  stale agents removed and running or recent ones kept; `--remove-on-exit` leaving a folder a
  bootstrap starts from (its mark, or its lock); an unkept agent that was killed removed at the next
  start; a session's note, never signalling a program that isn't an agent, or another session's
  agent; the boot lock closed, or another fd made close-on-exec, without `/proc`.
- `crates/gitvolt-agent/tests/pipe.rs`: the built agent as a child process over its stdio, on the
  core's fictional fixtures. Opening a repository, the graph whole then as a delta after a commit
  made through the agent, the WIP list, a diff, staging, the commit and its undo; the watcher's
  `repoChanged` after a file change; an HTTPS prompt (a local always-401 server) whose
  "Use SSH instead" calls back into the app, the fetch's `opStarted` naming its request, the fetch
  waiting on it while a later request is answered first; a pre-commit hook's megabyte of output on
  one line coming cut, head and tail, as the error, the op's output and its end, the connection going on; an 8 MB `blobBytes` in 128 chunks with a small reply among its first; settings
  sent again reaching the core (`--prune`, then `--no-prune`); a desktop request refused by name;
  another protocol refused with exit 2; stdin closed, exit 0. They live in the agent's package, not
  the harness's: only a package's own tests get its binary built for them (`CARGO_BIN_EXE_*`), and
  they need nothing of the harness but the core's fixtures.
- The core: a remote repository's forge project asked about nothing, and its MRs never sent, until
  agreed to on that machine (`a_remote_repositorys_forge_project_waits_for_the_users_yes`); a jump host's
  host-key question refused for a connect, a passphrase still asked; damaged pin lines no pins;
  `Request::desktop_only` and `as_remote_agent`'s refusal
  (`api::tests::dispatch::a_remote_agents_core_refuses_the_desktops_requests`); requests read back from
  their JSON, without a secret; the forge's requests on a repository read through facts that ask
  another core's `forgeFacts` (`forge_requests_read_a_remote_repository_through_its_facts`).
- The bootstrap (`gitvolt-remote`'s `bootstrap/tests.rs`): ssh targets and the three commands; the
  script as one line without quotes, backslashes or `!`, and values that would break out of it
  refused; SSH hosts a shell or `%` tokens would read refused; connection keys telling transports,
  users and ports apart; then the script itself under the system's `sh` (dash), bash and busybox's ash with a
  fake agent: the upload in xz, gzip and raw, then reused, kept or `--remove-on-exit`; another
  version re-sent; the runtime and cache folders; a fake `uname` (armv7l, Darwin, arm64); a folder
  that isn't private, a link, a missing parent, one with an ACL; the session and the boot lock passed to
  the agent; a damaged upload leaving nothing (but the lock file); a remote that
  ends without a word (no `sh`, a failed exit); shellcheck on `bootstrap.sh`. The ssh line as a whole goes through
  each login shell there is, rbash and forced commands that pass it on included, and PowerShell on Linux where it's
  installed (it wasn't yet where this ran; PowerShell 7 on Windows was seen to hand its line on the same way).
- `crates/gitvolt-agent/tests/bootstrap.rs`: the built agent through the bootstrap over a local
  `sh`, a fictional repository opened through it, kept, then removed on exit.
- `crates/gitvolt-agent/tests/bootstrap_windows.rs` (on Windows): the line ssh hands sshd, given to cmd,
  Windows PowerShell, and PowerShell 7 and Git Bash when they're there, in the arguments OpenSSH for
  Windows gives them: the upload, a repository, kept and removed; gzip, a damaged upload, folders that
  aren't private (the agent's own subfolder too, and a named one's parent), the folder of a running agent held in
  place, a program that doesn't start, two connections sharing an agent, a session taken over.
  agent-release.yml runs it with the agent about to be packed (`GITVOLT_TEST_AGENT`). `tests/pipe.rs` runs on
  Windows too. In `gitvolt-remote`, on Windows: the folder swapped for a junction right after its check, and a
  .NET without the private parts.
- `crates/gitvolt-agent/tests/container.rs` (`just test-remote-containers`, Docker, ignored by
  default): an Ubuntu 26.04 container running sshd, reached through the system's `ssh` with a key
  made for the test and through `docker exec -u`; the agent uploaded, a repository opened, the next
  connection starting it at once, removed on exit; a `noexec` tmpfs, a full one (8 MB) and root's
  folder refused, nothing left behind.
- The download: `gitvolt-core`'s `updates::agent::tests` (cached, re-fetched when changed, a
  mismatch deleted, a missing asset, a build without pins asking nothing, an update's refresh) and
  `gitvolt-forge`'s `updates::tests::the_remote_agent_downloads_from_the_release_and_is_checked_against_its_pin`
  (a local HTTP server: a match, a mismatch, a 404).
- The app (`backend::tests`): over a fake agent on a pipe, a remote repository's requests going to it in
  its ids and the rest staying, ops out and back, events in the app's ids; a hostile agent's prompts
  for an op it made up (even "interactive"), one naming no request, a background fetch's or a read's,
  past a request's four ops, and once the request is answered, dropped, op ids past its bits dropped,
  a real prompt naming its machine; ops whose end never came let go for the user's next one;
  `forgeSshUrl` refused unsolicited, for the agent's own or a background op, past three per request
  (an op ending and another starting doesn't refill them) and for a URL that isn't https, without
  holding the next call; a close racing an open of the same repository keeping it; a connection's
  session the same after a restart; a remote repository's settings key, and the old ones moved; two connects at once sharing a start, an SSH host and a container of
  the same name two connections; a reconnect reopening only what tabs show, one gone leaving the other;
  `unwatchAll` answered past a stalled agent; and, on Unix, the built agent
  as a child (`backend::tests::agent`, which builds it for its own profile): a remote tab opening a
  fictional repository and showing its graph, a commit's files, a diff, a big image held until "Load", a
  stage and a commit there and the next graph a newer version, the watcher's `repoChanged` in the app's
  id, the forge here reading its remotes, and the openers saying why not while the local tab beside it
  doesn't.
- The form (`open::remote::tests`): `~/.ssh/config`'s hosts from a fictional file, the fields each
  transport checks and the options and saved entry they make, the steps' and failures' words, the
  profile's connections kept once, newest first, and forgotten; then, in GPUI with a fake machine
  (`set_connector_factory`): each transport's fields and a suggestion taken; Connect showing only its own
  start's steps, opening the repository in the Open tab's place and remembering it, a second repository
  sharing the connection; a failed start's words; the `noexec` question, a relative folder refused, the
  cache folder connecting and remembered; Browse… listing, going into a folder and filling the path; a
  dropped pipe reconnecting with the same tab, failed tries ending lost with the banner's words and
  Reconnect working again (only the user's starts may prompt), a reconnect that needs a password waiting
  for Reconnect, Close connection closing the tabs and the connection, and Forget; a worktree's and a
  submodule's tab from a remote tab opening on its machine; the forge question answered for the machine,
  once; the `file.openRemote` command. Its `waiting` tests: a remote tab saved and back in its place with its alias
  and group, nothing secret in the profile; no start however it's shown, clicked or edited, then one Connect
  opening the machine's others and no other machine's; a failure, a cancel, a tab closed and a profile switched
  while it connects; turned off; an edited connection; the `noexec` answer kept for the machine's tabs; and a path
  opened, the menu, the title and a saved group not taking it for a local one. `backend::tests::agent` builds the agent with a connector that's an `Fn` now.
  The opt-in, against a fake release (`open::remote::tests::Release`): off by default, the explanation and no
  form, a saved connection connecting nothing; Download and enable downloading both agents, then the setting on
  and the form; a failed download's words (Settings › Network for an offline one) leaving it off; a build from
  source naming `GITVOLT_AGENT_BINARY`; the command's keyboard on Download and enable; the web UI's copy of the
  words; `settings::remote`'s Remove downloaded agents arming, then deleting them and turning it off. Core's
  `updates::agent::tests`: off, nothing downloads (a connection's `get`, `refresh` after an update), `fetch`
  downloads both with progress, `remove_all`.
- `open::remote::live` (ignored by default): the form's real path to a real machine, from Linux, macOS or
  Windows as the client: ssh with the test's own key, `known_hosts` and no config or agent (a test connector
  puts its options before the bootstrap's), the agent from `GITVOLT_AGENT_BINARY`. A host key ssh doesn't know
  fails with "connect once in a terminal"; known, the agent is uploaded and the repository opens in the Open
  tab's place with its commit; a change's diff comes as the remote has it (LF), and is staged and committed
  there; the agent killed, then the sshd serving the connection, each reconnecting to the same tab; Close
  connection removes the agent that wasn't kept; a key's passphrase comes through askpass as a secret prompt of
  an interactive op, and the answer connects; then `docker exec` when there's a container. Its machine is
  `open::remote::container`'s (`just test-remote-containers`, Docker): the sshd container above with `/tmp`
  mounted `noexec`, so the form's cache folder is asked for and used; or one the environment names
  (`GITVOLT_REMOTE_TEST_HOST`, `_HOST_KEY`, `_KEY`, optionally `_CONTAINER` and `_ASKPASS`), which is how it
  ran on Windows 11 with OpenSSH for Windows 9.5 (2026-12-18). On Windows it must run outside an OpenSSH
  server's session: `ssh.exe` started inside one never completes a read or write on a pipe (a terminal's own
  `ssh … cat` hangs there too), and the win-check slots are such a session, so the run went through WMI.
  A Windows machine as the remote has its own (`the_form_works_against_a_windows_machine`,
  `GITVOLT_REMOTE_TEST_WINDOWS_HOST`), reached with the user's own ssh setup and changing nothing there but
  a repository and the agent's folder: a `~\` path, the graph, the drives, a diff, stage and commit, the
  agent killed, closed with removal. It ran from Linux against Windows 11's OpenSSH 9.5, with cmd as sshd's
  shell and with Windows PowerShell 5.1 as its `DefaultShell` (2026-12-22).
- The bootstrap's own: the steps told in order (the download only when the source hasn't the agent, the
  upload only when the remote hasn't it), a host key ssh refuses as `HostKey`, and the ssh command's
  `StrictHostKeyChecking=yes` after the caller's options. The core: `listFolders` on a fictional home (a
  bare repository and a working copy marked, hidden folders and files left out, `~` and `~/x`, a relative
  path and a missing one refused).

## The spike

### What it is

A throwaway `crates/gitvolt-agent`, since replaced by the real one ([What's built](#whats-built)):

- **`gitvolt-agent --stdio`** (`src/main.rs`): `Api::new` with nothing plugged in (no forge,
  openers, updates or askpass), reading frames from stdin, running each request as its own tokio
  task, writing replies and the event bus's events to stdout. About 100 lines.
- **`examples/rtt_bench.rs`:** generates a fictional repository with `git fast-import` (20,000
  commits, a two-commit topic merged every 40 commits, 2,000 files of 40 lines, 100 branches, 40
  annotated tags; 20 files changed, 4 of them staged, 10 untracked), spawns the agent, and replays
  the native app's startup with the app's own order and concurrency:
  - `open_as`: `openRepo`, `showWorktree`, `watchRepo`, one after the other;
  - then at once: `holdRepo`; the reload (`graph` with the 2,000-commit limit, then `sidebar`);
    `repoInfo`; `journalState`; the WIP panel (`fileList` unstaged, `fileList` staged,
    `stagingState`, `commitIdentity`, one after the other);
  - a click on the top commit (`commitDetails`, `commitMessage`, `fileList`, one after the other, as
    `details/commit.rs` awaits them), its neighbours read ahead (`read_near`), and a click on its
    first file (`diffContents`).
  A relay in the bench delays each frame by half the RTT each way (frames keep their order and
  overlap, as on a real link), with an optional bandwidth cap that queues frames behind each other.
  Five runs per setting, each with a fresh agent; medians. The dev machine (Ryzen 7 7840U, 16
  threads), the agent a release build, the OS's page cache warm.

### Numbers

Unlimited bandwidth (ms):

| RTT | open | graph shown | WIP lists | click → commit's files | click → diff | all done |
|---|---|---|---|---|---|---|
| 0 | 21 | 67 | 33 | 5 | 1 | 78 |
| 20 | 81 | 162 | 174 | 67 | 21 | 309 |
| 50 | 171 | 317 | 385 | 158 | 51 | 700 |
| 100 | 323 | 566 | 737 | 307 | 101 | 1353 |

With a bandwidth cap (ms):

| Link | open | graph shown | WIP lists | click → files | click → diff | all done |
|---|---|---|---|---|---|---|
| 20 ms, 100 Mbit/s | 83 | 234 | 227 | 67 | 21 | 370 |
| 50 ms, 100 Mbit/s | 172 | 383 | 429 | 158 | 52 | 745 |
| 20 ms, 10 Mbit/s | 81 | 815 | 811 | 68 | 25 | 963 |
| 50 ms, 10 Mbit/s | 172 | 969 | 1012 | 158 | 55 | 1328 |
| 100 ms, 10 Mbit/s | 323 | 1219 | 1313 | 310 | 105 | 1931 |

The machine is shared with other build jobs (load average 3 to 5 during these runs). An earlier
series under heavier load had the agent's own time two to three times longer and the same round
trips; the conclusions below hold for both.

One startup is 20 requests: 1.9 KB up, 808 KB down. The graph is almost all of it:

| Reply | JSON | zstd -3 | zstd -19 | gzip -6 (ssh's `Compression`) |
|---|---|---|---|---|
| `graph`, 2,000 rows, whole | 808,056 B | 86,565 B | 72,237 B | 93,910 B |
| `graph` after a commit, as a delta (`since`) | 2,730 B | 948 B | 900 B | 917 B |
| `sidebar` (100 branches, 40 tags) | 5,456 B | 1,239 B | | 1,327 B |
| `fileList`, WIP unstaged (26 files) | 5,979 B | 751 B | | 806 B |
| `diffContents`, a 40-line file | 4,580 B | | | |
| `commitDetails` | about 300 B | | | |

The agent's own time (RTT 0) for the slow ones: `graph` 33 ms, `openRepo` 10 ms, `watchRepo`
10 ms, the first `fileList` (WIP, runs `git status`) 7 ms, a commit's `fileList` 4 ms. Everything
else answers in under 3 ms. The size-profile build (below) is a little slower: `graph` 44 ms
against 35 in the same pair of runs, the whole startup 91 ms against 81.

### What they say

- **Round trips, not bytes, dominate on a normal link.** Time to graph is the agent's own time
  plus 5 round trips: `openRepo`, `showWorktree` and `watchRepo` one after the other, then `graph`
  then `sidebar`. The WIP lists are 7 (the same 3, then 4 in a row). A commit click is 3 (details,
  message, file list, each awaited before the next). At 100 ms that's 500 ms of the graph's 566
  and 300 of the click's 307.
- **The chatty spots,** all in the app, not the core:
  - `open_as`: `showWorktree` needs no reply and `watchRepo` needs none before the tab can read, so
    open can be 1 round trip, not 3.
  - The reload awaits `graph` before asking for `sidebar`; they're independent.
  - The WIP panel's four reads (`wip/staging.rs`) are awaited one by one; they're independent.
  - The commit panel's three reads (`details/commit.rs`, and `read_near`'s) are awaited one by one;
    they're independent.
  - `diffContents` then `blobBytes` for a binary side: 2 round trips, unavoidable without a
    combined read, and fine (the threshold applies to the second).
  Asking those at once (`join` instead of one `await` after another) takes time to graph to 2 round
  trips and a click to 1: at 100 ms RTT, about 270 ms to graph instead of 566 and about 110 ms to a
  commit's files instead of 307. The change is the app's alone and harmless locally; it's the
  first step of the plan. An `openTab` request (`openRepo` and the tab's first reads in one) would
  save one more round trip, about 100 ms at 100 ms RTT, for a request shaped like the UI; it waits
  for measurements on real links.
- **On a slow link the graph's bytes dominate, and block the rest.** 808 KB at 10 Mbit/s is 650 ms
  on the wire; the WIP lists, asked at the same time, wait behind it (811 ms at 20 ms RTT against
  174 unlimited). zstd takes the graph to 87 KB (70 ms at 10 Mbit/s), and chunking keeps the small
  replies from waiting. Both are in the pipe's design above.
- **Refreshes must be deltas.** The native app reads the whole graph on every reload (`graph_payload`,
  no `since`): 808 KB after every watcher event. The versioned read sent 2.7 KB after a commit. The
  remote `Backend` uses `since` always.
- **Startup of the agent itself** isn't in these numbers: the bootstrap's ssh connection (a new
  ssh connection is typically 3–4 round trips plus authentication, less with ControlMaster), and
  on first use the upload (3.8 MB with xz today, 3 s at 10 Mbit/s; see [Size](#size)).

## Size

Measured on the spike's agent, which links only what runs remotely: `Api::new` with no forge
connector, token store, openers, folder picker, avatars or updates plugged in, so with fat LTO
nothing reachable only through those is linked (no HTTP or TLS: the core never had any; zbus, the
keyring and `gitvolt-forge` aren't in the tree). The musl targets aren't installed on the dev
machine, so these are `x86_64-unknown-linux-gnu` builds, dynamically linked to glibc; a static musl
build adds musl's libc (an estimate: 0.1–0.2 MB) and should take a faster allocator than musl's,
for gix's many small allocations (mimalloc, about 0.1 MB). Sizes in MB (10^6 bytes), stripped
(`strip`, what `strip = true` gives), compressed at `xz -9e` and `zstd -19`.

| Build | Raw | xz | zstd |
|---|---|---|---|
| The app's release profile (opt-level 3, no LTO, unwind) | 27.73 | 6.83 | |
| **Size profile: opt-level `"z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`** | **12.50** | **3.81** | **4.10** |
| Same, opt-level `"s"` | 14.04 | 4.18 | 4.50 |
| Same, `panic = "unwind"` | 15.36 | 4.79 | 5.19 |
| `"z"`, linked by mold with `--icf=all` | 12.30 | 3.78 | 4.07 |
| That, non-PIE (`-C relocation-model=static`), `-C force-unwind-tables=no` | 11.80 | 3.66 | 3.94 |
| `"z"` + ICF, the 75 desktop-only routes' handlers stubbed out (measurement only) | 11.80 | 3.63 | |
| `"z"`, each route's future boxed in the router (measurement only) | 12.63 | 3.85 | |
| **The agent as built** (the `agent` profile: `"z"`, fat LTO, abort; the core without `desktop`) | **12.49** | **3.84** | **4.13** |

The agent as built weighs what the spike's did. The `desktop` feature took 0.16 MB off
`gitvolt_core`'s symbols (4.43 to 4.27 MB) and `fontdb` (0.05 MB) out; what the spike lacked put it
back: zstd's C library 0.33 MB, the log to stderr (`tracing-subscriber`'s formatter and filter)
0.09 MB, the agent and its pipe about 0.1 MB. The rest of [Making it smaller](#making-it-smaller)
is still to do: `Request` decoded by method and the write pipeline over `dyn` are the big ones (with
LTO, gating the desktop's modules as well as their routes would save little: nothing reaches them).

For scale: the desktop binary is 110 MB, and the 2.0.7 installers are 32 MB (rpm, Arch) to 46 MB
(deb). Both agents in every installer would add about 7.6 MB compressed today; that's why the agent
is a download instead ([What was decided](#what-was-decided)), about 3.8 MB for the one a remote needs.

### What's in it

No `cargo bloat` on the dev machine; these are `nm` symbol sizes of the size-profile build,
grouped by the crate in each symbol's path. Symbols cover 9.3 MB of the 12.5; the rest is unwind
tables (1.47 MB, kept by std even with `abort`), dynamic relocations (0.92 MB) and other sections.
With LTO, a dependency's generic code inlined into the core counts as the core's.

| Crate | Size | |
|---|---|---|
| `gitvolt_core` | 4.43 MB | the write pipeline, one copy per write intent (`write::pipeline::steps::<I>`, 52 `WriteIntent` impls): 1.14 MB; the router's `call_inner` future: 0.92 MB; `Request`'s `Deserialize`: 0.72 MB (serde's adjacently tagged enum, once over serde_json and once over its buffered `Content`, for when `params` comes before `method`); the journal 0.25, stash 0.18, forge 0.12 |
| std, core, alloc | 1.62 MB | formatting, collections, I/O, the backtrace printer (gimli, addr2line, rustc-demangle: 0.06) |
| gix's crates | 0.92 MB | 40 crates, none over 0.25 MB (`gix` itself), `gix-merge` 0.08 |
| regex | 0.48 MB | `regex-automata` 0.29, `aho-corasick` 0.10, `regex-syntax` 0.08 |
| tokio | 0.38 MB | |
| serde_json, serde | 0.32 MB | |
| encoding_rs | 0.18 MB | the diff's non-UTF-8 encodings (Big5's tables alone 37 KB) |
| hashbrown, jiff (gix-date's), `gitvolt_graph` | 0.13 MB each | |
| fonts (`fontdb`, `roxmltree`, `fontconfig-parser`, `ttf-parser`) | 0.05 MB | reached through `Api::new`'s default font source |
| tracing, zlib-rs, sha1dc, crc32fast | 0.04–0.07 MB each | |

### Making it smaller

What the core pulls in unconditionally that the agent doesn't need, and what else would shrink it.
"Measured" rows come from the builds above; the others are estimates from the symbol sizes.

| Change | Saves (raw) | Notes |
|---|---|---|
| A `desktop` cargo feature on the core (default on), off for the agent: the forge, openers, updates, fonts, settings and logs routes and their `Request` variants out | 0.50 MB measured for the handlers, about 0.75 MB with their variants' decoding; 0.15–0.2 MB xz | The `routes!` macro already takes a `#[cfg]` per row (`TestWrite`'s). Gates `forge/` (but the types the agent's facts need), `openers/`, `updates/`, `fonts.rs` (and `fontdb`), the settings and profile routes (the store stays, in memory), `logging.rs`' files (`tracing-appender`), the `zbus` and `objc2`/`windows` blocks |
| `Request` decoded without serde's adjacent tagging: the frame carries the method, and the router generates `match method { "openRepo" => from_slice::<params>(…), … }` | about 0.4–0.5 MB | Drops serde's buffered `Content` copy (0.40 MB) and most of the other. The desktop app builds `Request`s directly and never decodes one, so this only touches the agent and the harness |
| The write pipeline over `dyn WriteIntent` (boxed futures) instead of a copy per intent | about 0.6–0.8 MB | The biggest single item, and a refactor of the core's most careful code; also shrinks the desktop binary and its build. Boxing each route's future instead made it 0.13 MB *bigger* (measured): the size is the handlers' code, not the state machine's layout |
| regex: the core's 9 patterns (redaction, co-authors, progress, the request log) on `regex-lite`, or `regex` without `unicode` and `perf`; gix without `revparse-regex` | about 0.3–0.4 MB | gix's `extras` default turns `revparse-regex` on; `default-features = false` plus what the core turns out to need (it rev-parses, takes merge-bases and merges trees, diffs trees and reads blobs; compiling without the defaults tells the rest) |
| gix's other default features off (`worktree-archive`, `worktree-stream`, `blame`, `notes`, `credentials`, `interrupt`, …) | 0.1–0.2 MB | LTO already drops what nothing calls; what's left is what opening a repository wires up |
| mold `--icf=all`, non-PIE static musl | 0.7 MB measured (0.15 MB xz) | Free; static musl is non-PIE with `-C relocation-model=static` |
| tokio's multi-thread runtime → current-thread plus the blocking pool | 0.05–0.1 MB | Not worth the change |
| serde_json → a smaller JSON crate, or a binary format | little | serde_json is 0.19 MB; the cost is the derives' expansions (counted in the core), which any serde format keeps. A format the app can't read as JSON would also lose the request log's and the harness's readability |
| encoding_rs out (the app decodes) | 0.18 MB | Not proposed: the agent computes the text diff, which needs the text |
| std built for size (`-Z build-std`, `panic_immediate_abort`, `optimize_for_size`) | 0.5–1 MB | Nightly only; not proposed |
| `panic = "abort"` instead of unwind | 2.9 MB measured (1.0 MB xz) | Already in the size profile; the trade is in [Open questions](#open-questions) |

All of the stable-toolchain rows together come to about 9.5–10 MB raw and 2.9–3.1 MB with xz per
architecture, the size of the download. The agent *is* the core's git logic (about
130 routes, the write pipeline, the journal, the watcher), so a much smaller agent would need a
much smaller core, not a different build. The release publishes each agent already xz'd, since
that's what the app downloads and then uploads to the remote.

## Plan

Each step ships on its own; nothing is user-visible before the SSH UI (the third).

1. **Spike (this).** Agent over stdio, RTT bench, size. Done; not merged.
2. **Agent and transport, no UI.**
   - The app's chatty spots joined (above): a small change to `wip/staging.rs`,
     `details/commit.rs` and `app/lifecycle.rs`, measured locally and through the bench. Done
     (`crates/gitvolt-gpui/src/reads.rs`, with delta graph reads): with 50 ms added to each request
     in process, 410 ms to the graph became 300 and 210 ms to a commit's files 83; a reload after a
     commit is 2.9 KB of delta, not 765 KB (`reads::tests::round_trips_measured`).
   - `crates/gitvolt-agent` and `crates/gitvolt-remote`: the agent (framing with compression and
     chunking, events with coalescing, the reverse call, the hello and protocol version, the folder
     lock and stale-agent cleanup, askpass on its own socket, logs to stderr) and the app's client.
     Done ([What's built](#whats-built)).
   - The core's `desktop` feature for the agent build: done for the routes and `fontdb`. Still to
     do: `Request` decoding by method, the regex and gix features, ICF and non-PIE linking ([Size](#size)); the write pipeline's `dyn` refactor
     separately, measured. The `RepoFacts` split for the forge handlers: done.
   - In the native app, the `Backend` trait with `Local` and `Remote` (from `reads::Core`), id mapping.
     Done ([The app's side](#the-apps-side)), with the `RepoFacts` split, the preview limit and the
     openers disabled. Still to do: the forge's remotes cached until a `repoChanged` says the config
     changed; `appInfo`, `diagnostics` and the logs from both ends; the `vscode-remote` opener; a fork's
     default trunk from the forge's data (the agent has no forge, so a remote graph tells a fork only by
     its `upstream` remote).
   - The release workflow builds and publishes the two agents (static musl, xz'd and gzipped) with
     their SHA-256s, which the app carries; the app downloads, checks and caches the one a remote
     needs, and refreshes it with app updates; the bootstrap uploads and starts it. Done, but for
     wiring them into the app (with the `Backend`).
   - Tests: the agent over a local pipe (`crates/gitvolt-agent/tests/pipe.rs`, not the harness:
     [Tests](#tests)), frame and chunking unit tests: done. Still to do: running the requests the
     existing API tests run through the agent and comparing answers with the in-process `Api` (as
     `just demo-golden` compares the demo's). The bench stays as a manual check, not a test.
   - `just licenses` covers the agent's tree (a subset of the core's).
3. **SSH in the UI.**
   - The Open/Add repository screen's remote form, the remote folder browser (`listFolders`),
     recents and tabs as `host:path`, "Reconnecting…", every bootstrap failure in the table above
     shown, the noexec fallback with its question: done ([The connection form](#the-connection-form)),
     with closing and forgetting a connection. Still to do: a forwarded `SSH_AUTH_SOCK` winning over a
     login profile's own; the release's Linux job checking the binary carries the agents' pins.
   - Settings: the preview threshold (500 KB), keep or remove the agent on disconnect.
   - Remote mode's disabled and adapted features (the inventory), the forge's facts from the
     agent, the `vscode-remote` opener.
   - Tests: GPUI `TestAppContext` tests with a fake `Backend` for the UI. The bootstrap's are done
     ([Tests](#tests)); the container test could run in CI on a Linux runner with Docker.
   - PRIVACY.md and SECURITY.md sections; the GPUI decisions doc's "Better than the web UI" entry.
4. **Containers.** `docker exec -i` and `podman exec -i`, a container picker (`docker ps`), the
   user field: done, in the same form. Still to do: the distroless fallback (`docker cp`), Dev
   Containers' conventions where cheap.
   Tests: the bootstrap against a real container where Docker or Podman is available.
5. **Polish.** `openTab` batching if real links show it's worth it, `ssh -t` terminal editors,
   profile git config on the remote, a `gitvolt ssh://host/path` launch argument, measuring on real
   high-latency links. (Reconnect keeping the tab's state: done.)

## Open questions

- **Keep-agent and `$XDG_RUNTIME_DIR`.** Decided: the user picks the folder. logind removes
  `$XDG_RUNTIME_DIR` at the last session's end, so the setting says that keeping the agent between
  connects works across logouts only in `/tmp/gitvolt-<uid>/`.
- **The undo journal's lifetime.** Decided: temp only. Undo history and crash recovery last as long
  as the agent's folder (a reboot, or a logout in `$XDG_RUNTIME_DIR`, ends them), and a remote tab's
  undo panel says so.
- **`panic = "abort"` or unwind.** The core turns a request's panic into an error
  (`catch_panics`); with `abort` a panic kills the agent and every tab on that host reconnects.
  Unwind costs 2.9 MB raw and 1.0 MB with xz per architecture ([Size](#size)). Proposal: `abort`,
  since a panic is a bug either way, with the reconnect showing the panic's message from the
  agent's stderr.
- **Profile git config** on the remote. Decided: not sent at first; remote tabs use the remote's own
  git config. At most, a later step could add an authorship override. That needs its own decision,
  since AGENTS.md says writes never override the user's git identity (`-c user.*`).
- **Settings the core reads** (Prune, Push follow tags, the profile's emails). Decided: the app
  sends them in the hello, and again when they change.
- **One agent per host or per window.** Several tabs on one host share one connection and one
  agent (one watcher set, one write queue per repository, as locally). Two GitVolt windows (two
  config dirs) would start two agents; that's fine, as two local instances are today.
- **macOS hosts** as remotes: out of scope (decided; Windows was too, until
  [agent 0.2.0](#windows-machines)); WSL counts as
  Linux through `wsl.exe -d <distro> --exec`, which is a cheap later transport like `docker exec`.
