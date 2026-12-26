# Security

## Supported versions

Only the latest release gets security fixes.

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's private vulnerability reporting on
this repository (**Security › Report a vulnerability** on `GitVoltApp/gitvolt`). Don't open a
public issue for a security problem.

A useful report says which build you ran, what an attacker needs (a crafted repository, a
remote, a forge account, local access…), and the steps to reproduce it.

## Security model

GitVolt is a desktop app: a Rust core that runs `git` and talks to forges, and a native UI drawn
with GPUI (`crates/gitvolt-gpui`). It has no server and no accounts of its own. What follows
describes the current code; each point names where to look.

### No webview

1.x ran its UI in a sandboxed Chromium. 2.0 has no webview and no HTML or JavaScript engine: the
UI is Rust, drawn by GPUI, so there is no page for a document to run a script in, and nothing to
reach the core through but the app's own code.

GitVolt has no sandbox of its own. It runs with your user's rights, as `git` in a terminal does.
What keeps a repository's content in its place is how each format is read, below.

### Repository content

A repository's files, and MR/PR descriptions and comments, are untrusted. Paths in this section
and the next three are under `crates/gitvolt-gpui/` unless they say otherwise.

**Read in the app's own process.** All of these are Rust, but for Oniguruma:

- Markdown and its front matter (`pulldown-cmark`, `yaml-rust2`, `toml`; below);
- images in the diff, File View and rendered Markdown: PNG, JPEG, GIF, WebP, BMP and ICO (the
  `image` crate), and SVG (resvg, through GPUI's SVG renderer; below);
- sounds: WAV, FLAC, MP3 and Ogg Vorbis (Symphonia, through `rodio`; `src/audio.rs`);
- fonts: TTF, OTF and WOFF, drawn from the file's own outlines (`ttf-parser`), never added to
  the app's fonts, so a repository's font can't change the app's text (`src/media/font.rs`);
- a video's header, for its length, picture size and codec (`src/media/sniff.rs`); CSV and TSV
  (`src/delimited.rs`); the hex view;
- syntax highlighting: the bundled TextMate grammars run on Oniguruma (`onig`), a C library.

**Read in a process of its own.** A PDF, a Mermaid diagram and a video are each read by this same
binary started as a worker (`--render-worker`, `--video-worker`), one worker to a document. Their
parsers take a repository's bytes and can't be bounded from inside, so a crafted file that
loops, allocates without end or crashes costs only its worker, and the view says it couldn't be
drawn (`src/worker.rs`).

- **PDFs** are drawn by `hayro`. The worker sends back each page as pixels (at most 16
  megapixels a page): a document's links, forms and scripts are never acted on.
- **Mermaid** diagrams are drawn by `mermaid-rs-renderer` from at most 50,000 UTF-16 units of
  source (mermaid.js's limit: a longer one is drawn as a box saying so); the app draws the SVG it
  sends back (at most 32 MB) as a picture. A label can't add markup to it (a test in
  `src/md/mermaid.rs`).
- **Videos** play through libmpv, mpv's library, when the system has it (`src/media/mpv.rs`,
  `src/media/mpv/`). GitVolt ships none: it is the one your package manager, Homebrew or mpv's
  Windows build installed, loaded at run time by name (on macOS also from `/opt/homebrew/lib`
  and `/usr/local/lib`; on Windows also from each folder on `PATH`). Only a video's worker loads
  it; the app process never does.
  - mpv gets the video's bytes from memory (`mpv_stream_cb_add_ro`), never a path. Its config,
    scripts, `ytdl`, input bindings, playlists, references, ordered chapters and files beside
    the video (subtitles, audio, cover art) are off, and FFmpeg may open no URL but that stream
    (`protocol_whitelist`).
  - What the worker says is checked: no message larger than 4 KB, and a message that isn't one
    ends the worker (`src/media/mpv/wire.rs`). Frames come back through memory both processes
    map, two slots of at most 3840×2160, and the app checks what the worker says of a frame
    against its slot before it copies it (`src/media/mpv/frames.rs`). On Linux that memory is
    a sealed `memfd`, which the worker can't shrink under the app's reads.
  - A worker that dies, or doesn't answer in time (20 s to load the video, 10 s for a command,
    and while it plays 10 s between two messages), is killed, and the pane offers the system's
    player.

**What holds a worker.**

- Its memory: a 3 GB address space on Linux; on Windows a job object of its own caps the memory
  it commits. macOS takes the limit but doesn't enforce it: there a worker is bounded by its
  timeouts alone.
- No core dump (Unix), no crash dialog (Windows).
- A request past its time kills it: 20 s for a PDF page, 10 s for a diagram.
- What it answers is bounded by what the request can need, and a larger answer is refused by its
  length before anything is read and kills the worker: a PDF page's pixels at most one canvas
  (16 megapixels, about 68 MB with each side rounded up), whatever the zoom; an opened PDF's page
  sizes 8 MB; a diagram's SVG 32 MB (`src/worker.rs`). The view then says it couldn't be drawn.
- It exits when its pipe closes, and goes with the view that holds it.
- On Linux, either worker, as far as the kernel has it (`src/worker/confine.rs`): it is killed
  when the app goes (workers are started from one thread that lasts as long as the app, as the
  kernel ties this to the thread that started them), gains no privileges (`no_new_privs`), and
  Landlock lets it write no file but under `/dev` (sound and GPU devices), open no TCP
  connection and bind no port (kernel 6.7 on), and signal nothing outside itself (6.12 on). It
  still reads what you can, and reaches local sockets, the sound server's among them. On macOS
  and Windows a worker outlives the app only until it next reads its pipe, which then closes.

### Rendered Markdown

MR/PR descriptions and comments, and Markdown files in File View and Diff View, are rendered
natively from untrusted text (`crates/gitvolt-gpui/src/md/`).

- Markdown and raw HTML become one tree, and only what the web UI's schema
  (`ui/src/markdown/sanitize.ts`) lets through stays (`src/md/safe.rs`):
  - `script`, `style`, `iframe`, `object`, `embed`, `svg`, `math`, `noscript`, `template`,
    `textarea`, `select` and `title` are removed along with their contents;
  - any other element outside its list (a form, a frame set, a link to a stylesheet) is
    dropped and what it holds is kept, sanitized the same way;
  - only the attributes the views read stay, and `id` and `name` get a `user-content-` prefix;
  - links may only be `http`, `https`, `mailto` or relative. `data:` images are allowed only as
    base64 PNG, GIF, JPEG or WebP.
- The tree is drawn by GitVolt's own layout: it runs nothing and loads nothing by itself. Issue
  references, the front matter table and a rendered diff's marks are put on the tree by the
  app, not as attributes, so a document can't forge them.
- A file's front matter is parsed as plain data (YAML's core schema: no custom tags, a capped
  alias expansion; or TOML), and its values render as text. A block that doesn't parse shows as
  a code block (`src/md/frontmatter.rs`). Every loop over a document's text is bounded, and
  tests pin each one (`ast.rs`, `frontmatter.rs`, `safe.rs`, `layout.rs`).
- A link's click goes through the core, which opens only `http`, `https` and `mailto` links in
  your default browser: no user name or password in the URL, no whitespace, control or
  invisible format characters (`crates/gitvolt-core/src/links.rs`).
- The UI has no HTTP client: GPUI's is left as its null client, and every image comes through
  the core (`src/md/view/images.rs`). Images on the forge's own hosts load automatically. Images
  on any other host wait until you click "Load image from `<host>`", and are then fetched over
  https without any token. See [PRIVACY.md](PRIVACY.md).

### SVG files

An SVG in the diff, File View or a Markdown file, a font's samples and a Mermaid diagram's picture
are drawn by resvg in the app's process (`src/svg.rs`), as a browser draws an SVG shown as an
image: no scripts, and nothing outside the document. An `<image>` or `<feImage>` may only be a
`data:` URI (a nested SVG in one is held to the same); a file path, a `file:`, `http(s):` or
`\\host\share` reference draws nothing and is never opened (tests in `src/svg.rs`). GPUI's own
SVG renderer, whose usvg default reads file paths, draws only the app's bundled icons. Markdown's
own raw `<svg>` is removed (above).

### HTML files

GitVolt doesn't render an `.html` file: File View and Diff View show its source, with **Open old
in browser** and **Open new in browser**. A stored version is written as a read-only copy in the
cache's `open/` folder, with the files it uses by relative URL beside it: stylesheets, scripts,
images and media read from the same revision, at most 32 files and 8 MB, never a URL with a
scheme, a path from the root, or one above the repository (`src/page_export.rs`). The page then
runs in your browser, under its rules, not GitVolt's.

### Forge tokens

- GitHub, GitLab and Forgejo personal access tokens are kept in the system keyring
  (`crates/gitvolt-forge/src/tokens.rs`): the Secret Service on Linux (GNOME Keyring, KWallet,
  KeePassXC…) and the Credential Manager on Windows, through the `keyring` crate; the login
  Keychain on macOS, through Security.framework (`tokens/macos.rs`).
  On Linux and Windows each is an item with the service `gitvolt` and the account
  `<profile id>/<host>` for a host's first account, `<profile id>/<host>#<user id>` for another
  account on the same host, and removing an account deletes its own item only. A build from
  `target/` uses the service `gitvolt-gpui`, apart from the installed app's.
- **macOS: one Keychain item for all of them** (every profile's), service `gitvolt`, account
  `:tokens.<n>` (`crates/gitvolt-forge/src/tokens/one_item.rs`), read once at launch. Each change
  (an account added, its token replaced, an account removed) saves the tokens as a new item and
  deletes the older one, so the running build is always the item's creator. Earlier versions'
  per-account items are copied into it the first time and otherwise left as they were, so a
  downgrade still finds them (as they were then: a token added or replaced since is only in the new
  item). Removing an account rewrites the item without its token, and deletes the account's own
  older item too.
- When no keyring is available, or it refuses the token, the token goes to a fallback file,
  `forge-tokens` in the data folder (`~/.local/share/gitvolt/forge-tokens`): mode 0600 in a 0700
  directory you own, written through a temporary file and a rename, never through a symbolic
  link. Settings › Accounts marks such an account "File — not secure". Once a keyring is
  available, GitVolt moves the token there the first time it uses the account after a restart,
  then deletes the file copy.
- Tokens never go into the settings or profile files: a profile records the host, the user and
  where the token is, not the token.
- A token is sent only in the `Authorization` header, and only to its own account's host. API
  requests follow no redirects. An image redirect is re-checked, and the token never goes to
  another origin (`crates/gitvolt-forge/src/http.rs`, `http/media.rs`).
- In memory a token is a `Secret` type that never prints or serializes its value
  (`crates/gitvolt-core/src/redact.rs`). As a second line of defence, every log line, git's
  errors and output, and the forge's network errors pass through a redaction filter in the same
  file. It removes URL credentials, token query parameters, `Authorization` headers and known
  GitHub and GitLab token formats.
- Removing an account (Settings › Accounts) deletes its token from the keyring and from the
  fallback file. It doesn't revoke the token on the forge.
- **What the Keychain still asks (macOS).** An item trusts the builds in its partition list by
  their cdhash (GitVolt has no Team ID: "Signing" below), so a new build is asked for the login
  password before it reads one, once per update at launch; none after an in-app update when the
  previous build was allowed, since that build hands the tokens over (next point). It asks after a
  `.dmg` installed by hand, an update from a build that wasn't allowed with **Always Allow**, or a
  downgrade. The first start of a version with the one item asks once for each account it copies
  in from its own item.
- **The in-app update's hand-off (macOS,** `crates/gitvolt-forge/src/tokens/handoff.rs`,
  `macos.rs`**).** Once the updater has copied the new bundle beside the running one, and before
  it swaps them (so the running build's code is still on disk, as the check of it needs), the
  running build, which read the tokens at launch: checks the new bundle's signature against
  GitVolt's designated requirement (the identifier `com.gitvolt.desktop` and GitVolt's own
  certificate, "Signing" below); starts its binary in a headless receiving mode
  (`--receive-forge-tokens`, which runs before the single-instance check and starts nothing of the
  app) with one end of a Unix socket pair as its input and output; checks that running process's
  code against the same requirement (by its pid, its own child not yet waited for:
  `SecCodeCopyGuestWithAttributes`, then `SecCodeCheckValidity`); and only then writes the tokens.
  The receiver checks the process at the socket's other end the same way, by its audit token
  (`LOCAL_PEERTOKEN`), before it saves anything, so nothing else can plant tokens. It reads at most
  1 MB and 4096 tokens, refuses anything malformed, and saves them as a new item, its own, which it
  reads at launch with no prompt. Once the swap is done the old build deletes its own item
  (deleting asks nothing); if the swap fails, the new build's goes instead. Both checks are on
  running code, not on the file, so a binary swapped after the bundle's check gets nothing.
  Keychain interaction is off on both sides throughout: when the old build can't read the tokens
  without a prompt, or either side fails a check, nothing is handed over and the new build asks
  once at launch. Nothing about it logs a token: the log says how many were handed over, or why
  not.

### TLS and proxies (Settings › Network)

These apply to GitVolt's own HTTPS (forge APIs, avatars, the update check and downloads,
`crates/gitvolt-forge/src/net.rs`), per profile. git's own network (push, pull, fetch, clone)
keeps git's config: the page shows `http.proxy`, `http.sslCAInfo` (and `http.sslBackend` on
Windows) read-only, a proxy URL's user name and password hidden, and changes none.

- **Certificates are always verified.** TLS is rustls. "Use the system's trusted certificates"
  (on by default) verifies with the OS trust store through `rustls-platform-verifier`: the Windows
  certificate store, the macOS Keychain, the Linux system CA bundle. Off, the Mozilla roots
  bundled with GitVolt (`webpki-roots`) verify. There's no setting that turns verification off.
- **Extra CA certificates.** A PEM file's certificates are trusted besides, either way (an internal
  CA). A file that can't be read, has no certificate or isn't valid PEM fails every request with
  that error, and the page shows it: it's never ignored, and never a reason to trust anything else.
- **Proxy credentials.** A manual proxy's password goes to the token store, as a forge token does
  (the keyring item `<profile id>/:proxy`, else the fallback file), never into the profile file:
  a password typed into the proxy URL is taken out of it first, and the core drops one from any
  URL a profile save brings. The password field never shows the saved one. It's sent only to the
  proxy, in `Proxy-Authorization`, and error messages and the log never show it. Deleting the
  profile deletes it. The environment's proxy (`HTTPS_PROXY` and the like) is used as given.
- **Bypass lists** take a host or IP address, `.domain` (or `*.domain`) for its subdomains, and `*`:
  forms ureq would match too widely (`10.`, `git*`, `*example.com`) are refused in the manual list
  and left out of `NO_PROXY`, so those hosts go through the proxy rather than around it.
- A changed setting, or another profile, reaches every client at its next request.

### Credential prompts

- `git` and `ssh` run the GitVolt binary itself as `GIT_ASKPASS` / `SSH_ASKPASS`
  (`crates/gitvolt-core/src/askpass.rs`). It forwards the prompt to the running app over a Unix
  socket created for this session in `$XDG_RUNTIME_DIR`, or in a private 0700 folder in the temp
  directory when that variable isn't set. The socket is mode 0600 and only accepts a peer with
  your user id (`SO_PEERCRED`). On Windows it is a named pipe private to your user, whose
  client's user is checked (`crates/gitvolt-core/src/platform/ipc.rs`). Each request must also
  carry a random 128-bit session token, which is compared in constant time.
- Only a network operation that you started can show a prompt. GitVolt's own background fetch
  is denied at once and never prompts. It also sets `GCM_INTERACTIVE=never`, so Git Credential
  Manager doesn't prompt either.
- Every git command runs with `GIT_TERMINAL_PROMPT=0`. Network commands run with no controlling
  terminal (a new session when GitVolt was started from one), so nothing can prompt on it.
- `ssh` gets `SSH_ASKPASS_REQUIRE=force`: passphrase, PIN and host key questions all come to
  GitVolt's dialog.
- GitVolt doesn't keep your answers. A git credential helper you configured may keep them, as it
  would in a terminal.
- Network commands also run with `-c protocol.ext.allow=never`, which disables git's `ext::`
  transport.

### Remote repositories (SSH, containers)

The desktop app opens a repository on another machine through GitVolt's agent there
(docs/decisions/remote-agent.md): your own `ssh`, `docker exec` or `podman exec` starts it, and its
stdin and stdout are the only channel. It runs with the rights of the user who connected (the
container's, or the user named for it), opens no port and makes no connection of its own.

- **Host keys are never accepted for you.** GitVolt's `ssh` command says
  `-o StrictHostKeyChecking=yes`, so a host whose key isn't in `known_hosts` yet, or whose key
  changed, fails with "connect once with ssh in a terminal". The terminal shows the fingerprint and
  ssh's warnings in full; GitVolt's one-line credential prompt would make accepting a key a single
  "yes". For GitVolt's connections this wins over an ssh config's `accept-new`.
- **ssh's prompts** (a key's passphrase, a password) come to GitVolt's credential prompt through
  askpass, as git's do, under an op of their own that lasts only while the agent starts: a prompt
  after that is denied. A host key's question is denied too, never shown: a jump host's (`ProxyJump`
  runs an ssh of its own, which the command's `StrictHostKeyChecking=yes` doesn't reach). A reconnect
  GitVolt starts by itself after the link drops never prompts: one that needs a password or a
  passphrase stops and waits for Reconnect.
- **The SSH host field** takes a host name, an ssh-config alias, an IP address and a user of
  letters, digits and `._-+` (`@` in a user): nothing a shell or ssh's own `%` tokens would read in a
  config's `ProxyCommand` (CVE-2023-51385).
- **The agent** is the one this build carries the SHA-256 of (PRIVACY.md, "Remote agent"), never
  run on your computer, and downloaded only once you've turned remote repositories on ("Download and
  enable", which says first what the feature does). On the remote it goes into a folder only that user can read, which the
  bootstrap creates or checks (a directory, not a link, owned by the user, mode 0700) and refuses
  otherwise, never repairing it; the agent checks it again. The download's SHA-256 is checked on your computer, and
  again on the remote as it arrives there (when it has `sha256sum`). An agent kept there isn't hashed again at each
  start: that folder is what protects it, which only you, there, and the machine's administrators can write to; it's
  started if it answers with its version. `~/.cache/gitvolt-agent/` is used only
  once you've said so, when the temp folder can't run programs.
- **A Windows machine** (over ssh, from agent 0.2.0) gets the same: the folder is
  `%LOCALAPPDATA%\Temp\gitvolt-agent`, made with an ACL of its own (you, the administrators and the
  system, nothing inherited), or refused if it's a link or a junction, owned by another account, or
  open to one, and held open, so no account can swap it for another, from before it's checked until the
  connection ends. A folder you name must also be in one where no other account may delete or replace things. The
  agent's SHA-256 is always checked when it arrives there, and as on Linux not again at each start. The bootstrap is
  a PowerShell script sent over the connection, run without a profile and never written to disk; the few values the app puts in it (the
  version, the keys, a folder) are letters, digits and a few signs, never a quote. GitVolt changes no
  execution policy, Defender setting or anything else there: a machine whose policy blocks the script or
  the agent says so.
- **Repository config and hooks run there,** as `git status` in an ssh shell on that machine would.
  Previews of the repository's files are parsed here, by the same workers as a local repository's.
- **The app doesn't trust the agent.** Whoever controls that machine controls what its agent says,
  so the app takes from it only what it asked for, and bounded:
  - what it reads is capped by what it is (a reply to a request waiting, up to the core's own cap on
    a file read whole for `blobBytes`; an event, a call or an error at 256 KB), compressed or not;
    one past its cap is dropped, and the request waiting for it fails saying so, while the
    connection goes on (the agent cuts a long error, a hook's megabyte of output, to fit first);
    replies no request waits for are dropped unread; messages begun are capped in number and bytes,
    a few previews load at once; its stderr lines are cut at 4 KB and redacted before the log;
  - its events count only for the repositories opened through it and the ops the app saw start
    there, with ids in its own range. A **credential prompt** shows only for an op the agent says
    runs for one of your requests the app sent it (a fetch you asked for, a push, a pull, a commit
    whose hook asks), while that request still waits for its reply, a few ops per request; and it
    says which machine asks ("build-01 asks:"), so it can't pass for one of the app's own. Within
    that the agent is believed: while your push runs there it can ask for a password as the push's
    own git would, and the prompt says it's that machine asking; it can't prompt when you haven't
    asked it for anything, or for GitVolt's own background fetch;
  - its one call into the app, "Use SSH instead"'s `forgeSshUrl`, is answered under the same
    condition, one at a time and three per request of yours: it can't make the forge answer for
    any project it names, whenever it likes;
  - **the forge**: a remote repository's remotes are its word, so before GitVolt asks a forge about
    one with your account, the MR section asks "Use your GitLab account for group/project on
    build-01?", once per machine (its transport, user, host and port) and project, kept in the
    profile. Until then no forge request is made for it, and nothing the forge knows of it (MRs,
    their commits, review files) goes back to the agent;
  - a path opened from a remote tab (a worktree's tab, a submodule) opens on that machine, never on
    this one's disk; that tab's worktree dialog has no Browse… (this machine's folders).
- **Connections are told apart** by transport, user, host and port, never by the name a tab shows:
  an SSH host and a container of the same name are different machines.
- **The agent's folder:** one with an ACL (`ls` shows `drwx------+`) is refused, saying so: it may
  let other users in whatever its mode says, and the remote may have nothing to read it with. While
  a connection starts the agent it holds a shared lock on the agent's subfolder (where the remote
  has `flock`) and leaves a mark, so an agent that ends without being kept never removes the folder
  from under it; an agent killed before removing itself is removed at the next start. A new
  agent of the same connection (the link dropped without the remote noticing, or the app was
  restarted meanwhile) stops the old one, only if that one's command line names the same connection (on Windows, through an
  event named by the connection and the agent's process, which only your account and the administrators may set).
- **`GITVOLT_AGENT_BINARY`** (a local build sent instead of the release's agent) is honoured only by
  a build without the agent's SHA-256s, a build from source; a release ignores it. The agent has its
  own release line (`agent/v<version>`); the app pins one published version in
  `packaging/agent.json`, written from that release's `SHA256SUMS` (`just pin-agent`), and the app's
  release workflow refuses placeholder pins and checks that each app binary carries its digests.

### Git hooks and repository config

GitVolt runs `git` the way you would in a terminal, so a repository's hooks and config apply.
That is a trust boundary.

- **Writes run hooks.** A commit runs `pre-commit`, `commit-msg` and the other commit hooks.
  Merge, rebase, checkout and push run theirs. GitVolt has no option to skip them.
- **Submodules: Update runs hooks inside the submodules.** `git submodule update` checks out each
  submodule, which runs that submodule's own `post-checkout` hook and reads its own config, and it
  clones from the URLs in `.gitmodules`, which the repository chooses. Update only repositories
  whose submodules you trust, as in a terminal. Initialise in the Submodules panel (and its
  double-click on a submodule not checked out yet) is the same Update, of that one submodule.
- **Opening a repository runs no commit hooks, but it does run git in it.** What runs:
  - Read commands: `git worktree list` and `git status` as soon as the tab opens, then, as you
    browse, `git log`, `git diff`, `git show`, `git blame` and the like. git reads the repository's own `.git/config` for each of them, so a command it
    names can run: `core.fsmonitor` runs on `git status`, as it does in a terminal and in every
    git client. Like a terminal's `git status`, these reads may rewrite `.git/index` with fresh
    stat info (never its entries); nothing else in the repository changes.
  - In the repositories of your groups (the Open repository screen's Groups view), the same `git status`, opened or
    not, to count their changes: as the view is shown, and when the window gets the focus back while it is. Put a
    repository in a group only if you'd run `git status` in it.
  - A background fetch, unless it's Off (Settings › Fetch and push › **Background fetch interval: Off**).
    When the tab opens, GitVolt runs `git fetch --all` at once if the last fetch is older than the
    interval (always, the first time), then once per interval. `git fetch` runs the
    `reference-transaction` hook when it updates refs, and then git's auto maintenance
    (`git maintenance run --auto`), which can run `pre-auto-gc`. After it, `git ls-remote --tags`
    asks each fetched remote for its tags, through the same transport, URL rewrites and
    credential helpers as the fetch; it runs no hook, and it never prompts.
  - Diffs run with `--no-ext-diff --no-textconv`, so external diff and textconv drivers don't
    run.
- **Ownership.** git's `safe.directory` check applies unchanged: a repository owned by another
  user doesn't open ("detected dubious ownership"), unless your own git configuration lists it in
  `safe.directory`. GitVolt never sets `safe.directory` itself, and its own reads (through `gix`)
  open such a repository with reduced trust only until git refuses it.
- To open a repository you don't trust without running its fetch hooks, set the background fetch
  interval to Off first. `git status` and the other reads still run, so its `core.fsmonitor` still
  applies: open it only if you'd also run `git status` in it.

### Open in default app

**Open in default app** (**Open in browser** for an HTML file, **Play in the system player** for a
video) hands a file to the program your system opens it with. GitVolt never uses it to run a
repository's file. Before anything starts, the core refuses a file the system would execute or
launch rather than open (`crates/gitvolt-core/src/openers/default_app.rs`):

- by its extension, on every OS: executables, scripts, installers and shortcuts (`.exe`, `.bat`,
  `.cmd`, `.ps1`, `.msi`, `.lnk`, `.url`, `.jar` and the like), and the launchers and scripts a
  Linux desktop or macOS may run (`.desktop`, `.sh`, `.command`, `.app`, `.AppImage`, `.webloc`,
  `.scpt` and the like);
- on Linux and macOS, a file with any execute permission;
- on Windows, a type the shell itself calls dangerous (`AssocIsDangerous`).

It checks both the name the file has in the repository and the file it resolves to, so a
symlink to an executable is refused too. An old version opens as a read-only copy (or as the
working-tree file, when that has the same bytes), checked by the name it's shown under. The menu shows the entry disabled for such a file, and
**Other…** or an editor still opens it.

### Updates

A packaged GitVolt can download and install its own updates from GitHub Releases
(`crates/gitvolt-core/src/updates/`, `crates/gitvolt-forge/src/updates.rs`,
`crates/gitvolt-gpui/src/updates.rs`). A build from `target/` has no update source and asks no
one.

- **Checksums.** A downloaded package is kept only if the same release's `SHA256SUMS` lists it
  with the same SHA-256 digest. A mismatch, a package `SHA256SUMS` doesn't list, or a release
  without `SHA256SUMS` deletes the download and says so; it is never run. Right before the
  install, the digest is checked again, so a file changed in the meantime is deleted too.
- **Where downloads come from.** The release list comes from `api.github.com` without any
  token, from `GitVoltApp/gitvolt` only. A package is fetched only from
  `github.com/GitVoltApp/gitvolt/releases/download/` (the owner and repo in any case, as
  GitHub takes them; no `.`, `..` or encoded `/`, `\` or `.` in the path), and a
  redirect is followed only to GitHub's asset storage (`objects.githubusercontent.com`,
  `release-assets.githubusercontent.com`), over https, through the same HTTP client (TLS, proxy,
  timeouts) as the forge API. The download goes to `~/.cache/gitvolt/updates/` (0700;
  `%LOCALAPPDATA%\gitvolt\updates` on Windows, `~/Library/Caches/GitVolt/updates` on macOS).
- **What `SHA256SUMS` proves.** It catches a corrupted or swapped download, but it comes from the
  same release, so it only proves the file is the one published there. **The Linux and Windows
  packages aren't code-signed**, and the macOS app's certificate is self-signed (below). For
  a stronger check, GitHub's build provenance attestations tie each package (`.deb`, Arch
  package, `.rpm`, setup `.exe`, `.msi` and `.dmg`) to the release workflow that built it
  (`.github/workflows/release.yml`); verify one by hand with the GitHub CLI, giving `--repo` the
  repository the release came from. That is `GitVoltApp/gitvolt`:

  ```sh
  gh attestation verify GitVolt_2.0.0_amd64.deb --repo GitVoltApp/gitvolt
  ```

  A package built before the move was signed as `GitBoltApp/gitbolt`: verify it with
  `--repo GitBoltApp/gitbolt`.

- **The install.** GitVolt runs `pkexec apt install -y /<path>/<package>.deb`,
  `pkexec dnf install -y /<path>/<package>.rpm` (on openSUSE `pkexec zypper --non-interactive
  install --allow-unsigned-rpm`, else `pkexec rpm -U`) or `pkexec pacman -U --noconfirm
  <package>` as an argument list (no shell), with the absolute path of the download it has just
  checked against `SHA256SUMS`, so your desktop's polkit prompt asks for the password; GitVolt
  never sees it and never uses `sudo` itself. If `pkexec` is missing or you cancel, it shows
  the `sudo` command to run yourself. On Windows it starts the installer (the NSIS setup, or
  `msiexec /i` for the MSI) and quits. On macOS it runs a fixed script as you (`/bin/sh -c`, the
  two paths as arguments, never spliced into it): it mounts the `.dmg` read-only and unbrowsed,
  copies its GitVolt.app with `ditto` beside the running one and swaps them by rename, putting
  the old one back if that fails, never asking for an administrator password. Where the app's
  folder isn't writable it shows the manual steps instead.
  GitVolt's downloads carry no quarantine flag (it isn't App Sandboxed and doesn't set
  `LSFileQuarantineEnabled`), so Gatekeeper doesn't check the copy again: `SHA256SUMS` is the
  check, as on the other platforms.
- **Which package.** Each package names how it was installed in an `install-kind` file beside the
  binary (`deb`, `arch`, `rpm`, `nsis` or `msi`), or in the bundle's `Contents/Resources` (`dmg`); a
  build from source has none and is only offered the release page.

### Signing

- **macOS.** `GitVolt.app` (and its `.dmg`) is signed with GitVolt's own self-signed certificate
  (SHA-1 `A5:88:1F:4C:AA:33:ED:87:6E:1F:79:49:0E:6A:B8:E3:ED:68:C3:9B`), a local build ad-hoc
  (`scripts/package-macos.sh`), and is never notarized, so Gatekeeper blocks a downloaded copy's
  first launch (README.md). Nothing trusts the certificate, so the signature doesn't prove who
  built the app; what it gives is a designated requirement that stays the same in every release
  (`identifier "com.gitvolt.desktop" and certificate root = H"a5881f4c…"`), so Privacy &
  Security's folder permissions carry over to updates. Check it with
  `codesign -d -r- /Applications/GitVolt.app`. A Keychain item's partition list names apps
  without a Team ID by their cdhash, so a new build is asked before it reads GitVolt's item, but
  for an in-app update, which hands it the tokens ("Forge tokens" above; docs/releasing.md, "macOS
  signing"). The key lives in the repository's Actions secrets and the maintainer's password
  manager, and reaches a build only in a throwaway keychain on the macOS runner. The install's
  check is the checksums above: the updater checks the new bundle's signature only before it hands
  over the forge tokens, and neither installs nor refuses an update by it.
- **The hardened runtime and its one entitlement.** The app runs under the hardened runtime
  with one entitlement, `com.apple.security.cs.disable-library-validation`
  (`packaging/macos/GitVolt.entitlements`). Videos play through your own libmpv (Homebrew's),
  which someone else signed, and library validation lets a binary without a Team ID load only
  Apple's libraries. What it costs: a process of GitVolt's may load a library nobody vouched
  for. The app process never loads libmpv; a video's worker, the same signed binary, loads it
  from the paths above. Whatever can replace the libmpv there gets its code run as GitVolt, with
  GitVolt's folder permissions and, once you've let it, its Keychain items.
- **Windows.** The installers and `GitVolt.exe` aren't signed yet, so SmartScreen warns
  ("Windows protected your PC"). `scripts/package-windows.ps1` signs them when
  `GITVOLT_SIGN_COMMAND` is set; the release doesn't set it.
- **Linux.** The `.deb`, `.rpm` and Arch packages aren't signed: `SHA256SUMS` and the build
  provenance attestations above are the check.

### Test-only code

- The end-to-end test harness (`crates/gitvolt-harness`) is a separate binary. It serves the API
  over a WebSocket on `127.0.0.1`, with `/test/*` routes. It accepts WebSocket upgrades only from
  `http://localhost` or `http://127.0.0.1` origins (any port), or none, and refuses writes
  outside fixture repositories. The packages don't include it: they contain the `gitvolt`
  binary (`GitVolt.exe`, `GitVolt.app`), its `install-kind` file and the license notices.
- Test-only API requests are compiled only with `gitvolt-core`'s `testing` feature, and only the
  harness turns it on. The packaged app is built from `crates/gitvolt-gpui` alone, which doesn't.
  A `cargo build --workspace` would unify the feature into `gitvolt-gpui` as well, so a release
  build of `gitvolt-gpui` with it on fails to compile (a constant assertion in
  `crates/gitvolt-gpui/src/main.rs`). Debug workspace builds, used for tests and lints, are
  unaffected.
- The app's test and measurement hooks are read from the environment only by development and
  preview builds; a packaged build (`GITVOLT_PACKAGED`, every release) ignores them, unless it
  was compiled with `GITVOLT_TEST_HOOKS=1`, which only the release workflow's dry-run disk image
  (for its upgrade check) and a local `just test-update` package are (`TEST_HOOKS` in
  `crates/gitvolt-gpui/src/main.rs`). They are: `GITVOLT_SCRIPT`, `GITVOLT_SHOW` and
  `GITVOLT_BENCH` (with `GITVOLT_BENCH_HOLD`, `GITVOLT_T0` and `GITVOLT_SHOT_CMD`), which drive
  the window from a file or a spec with no input device (`src/bench.rs`), never use the keyring
  or a real forge, and update only from a fake GitHub on this machine; `GITVOLT_TEST_FORGE`,
  which points the forge and the updater at a fake one (`http://127.0.0.1:<port>` only);
  `GITVOLT_DEBUG_PIPE=<fifo>`, which writes what's on screen to a file beside the fifo each time
  a line is written to it; `GITVOLT_FAKE_UPDATE`, `GITVOLT_NO_AVATARS` and
  `GITVOLT_NO_BACKGROUND_FETCH`. A packaged build still reads `GITVOLT_OPEN` (a path to open, as
  its argument), `GITVOLT_MULTI_INSTANCE` (no single-instance guard) and the askpass variables
  it sets for its own git commands. `GITVOLT_DEV_DIRS` is read by debug builds only.
- The web UI's test hooks (`window.__gb`) are compiled only into development and e2e builds of
  `ui/`.

### The website demo

The website's live demo is the web UI (`ui/`) in your browser, on fictional repositories that
live in the tab (see [PRIVACY.md](PRIVACY.md)). It has none of the app's powers: no git, no
file system, no forge account. Its Markdown is sanitized with `rehype-sanitize`
(`ui/src/markdown/sanitize.ts`), and every page carries a Content Security Policy from
`ui/csp.json` as a `<meta>` (`default-src 'self'`, `script-src 'self' 'wasm-unsafe-eval'`,
`object-src 'none'`, and no host or scheme source), which the deploy checks
(`ui/scripts/check-site.mjs`). The e2e build is served under the same policy, fails on any
violation (`ui/e2e/test.ts`), and `ui/e2e/csp.spec.ts` checks that a script injected into
rendered Markdown never runs.
