# Privacy

GitVolt has no accounts, servers or cloud service of its own. It talks only to your git remotes,
to the GitHub, GitLab and Forgejo accounts you add, to Gravatar and GitHub's avatar host, and to GitHub for its own updates and its remote agent. This page lists every network request
the app makes, what each one sends, and how to turn it off. It also lists what GitVolt keeps on
your computer and how to delete it.

## Network requests

All requests come from the Rust core. In `crates/gitvolt-forge` they use the `ureq` HTTP client
(no cookies, `User-Agent: GitVolt/<version>`), and git remotes are reached by the `git` command
line. The UI (`crates/gitvolt-gpui`) makes no network requests of its own: it has no HTTP client
(GPUI's is left as its null client), and every image it shows is handed over by the core.

**Through a proxy.** Settings › Network (per profile) decides whether those `ureq` requests go
through a proxy: the one your environment names (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, and
`NO_PROXY` for the hosts it skips; the default, as before), none, or one you enter. With a proxy,
each request goes to the proxy, which connects to the host for it: the proxy sees which hosts
GitVolt talks to and when, but not what the HTTPS requests carry (they're tunnelled, end to end).
A manual proxy with a password gets it with each connection. git's own requests (fetch, push,
clone) follow git's proxy config instead, which this setting doesn't change.

### Git remotes

**Background fetch.**

- When: while a repository's tab is shown, GitVolt runs
  `git fetch --all --prune --no-prune-tags --no-write-fetch-head`. It fetches once when the tab
  opens, if the last fetch is older than the interval, and then on every interval: every minute
  by default.
- After it, GitVolt runs `git ls-remote --tags <remote>` for each remote it fetched, to show which
  tags each remote has (git keeps no copy of a remote's tags). This contacts the same remotes in
  the same way, one more round trip each.
- It skips ticks while the window is minimized. Hidden tabs never fetch.
- It never prompts. A fetch that needs credentials is skipped.
- Sends: what `git fetch` sends to each of the repository's remotes, including any credentials
  that your git configuration, credential helper or ssh agent supplies.
- Turn off: Settings › Fetch and push › **Background fetch interval: Off**. "Prune deleted remote branches
  on fetch" chooses between `--prune` and `--no-prune`.

**Fetch, pull, push, clone and the rest.**

- When: only when you start one: Fetch, Pull, Push (including tags, deleting a remote branch and
  stack pushes), Clone, adding a remote, checking out an MR/PR from a fork, a stack retarget,
  Submodules: Update (`git submodule update --init --recursive`, which clones or fetches each
  submodule from the URL its `.gitmodules` names), adding a submodule (`git submodule add`, which
  clones the URL you enter), and in a repository that uses Git LFS, LFS:
  Pull, LFS: Fetch and a file's Download (`git lfs`, which asks the remote's LFS server for the
  files, with the same credentials).
- Sends: what the git command sends. A push uploads your commits. A Fetch or Pull is followed by
  `git ls-remote --tags` to each remote it fetched, as for the background fetch; it never asks
  for credentials, so without a credential helper or ssh agent the tags' remote state stays
  unknown.
- Turn off: don't start them.
- Reads never fetch from a remote. They run with `GIT_NO_LAZY_FETCH=1`, so a partial clone
  doesn't download missing objects while GitVolt reads it.
- Signature checks run your own `gpg` or `ssh-keygen` through git, with your configuration.
  GitVolt doesn't ask them to fetch keys, but a gpg set up to retrieve keys automatically will.

### Forge APIs (GitHub, GitLab and Forgejo)

GitVolt only calls a forge API for an account you add in Settings › Accounts. Without one, it
makes no forge requests (apart from images you choose to load, below).

- **Where:**
  - GitHub: `https://api.github.com`.
  - GitLab: `https://<your host>/api/v4`.
  - Forgejo: `https://<your host>/api/v1`.
- **Sends:**
  - your token, in the `Authorization` header and only to that account's host;
  - the project paths of your repositories' remotes on that host, and branch names, to find
    their MRs/PRs. With several accounts on a host, a repository's requests go with the account
    Settings › Repository › Forge account picks (the host's first otherwise); "Use SSH instead"
    on a credential prompt may ask with each of them in turn;
  - for the graph's Pipeline status column, the ids of commits on screen that a branch on that host
    has (branch tips by default), to the forge of the repository's MRs/PRs. Never a commit you
    haven't pushed;
  - what you ask for: MR/PR reads, comments, approvals, edits, new MRs/PRs, merges, retargets,
    and the people or labels you search for.
- **When:**
  - for the shown tab's repository, when the tab opens and after GitVolt writes something to the
    forge;
  - when the window gets the focus back, at most once every 10 seconds;
  - on the background fetch timer, never more often than once a minute, and only while the
    window has the focus. The timer runs faster while a visible MR/PR's or commit's pipeline is
    running;
  - for the graph's pipelines, once the commits on screen change and the scrolling stops, and only
    for those not known yet or due again.
  - Conditional requests (ETags) make an unchanged poll cheap, and GitVolt follows the forges'
    rate-limit and poll-interval headers.
- **Turn off:**
  - Remove an account (Settings › Accounts) to stop its requests. A host with several accounts
    gets requests until its last one is removed.
  - Setting the background fetch interval to Off stops the timed polls. Polls when a tab opens or
    the window gets the focus still happen.
  - Settings › Graph › Pipeline status › Off (or hiding the column) stops the requests for the
    graph's pipelines.

**Which forge a host runs.** When you enter a host in Settings › Accounts › Add account that its
name doesn't place (not github.com, gitlab.com, codeberg.org or a name with gitlab, forgejo or
gitea in it), that no Hosts setting covers, and whose forge you haven't picked, GitVolt asks that
host once which forge it runs: `GET https://<host>/api/v1/version` (Forgejo, Gitea), then, if it
answered but not as one, `GET https://<host>/api/v4/version` (GitLab). It asks when you leave the
Host field or click Create token or Add account, never while you type, so a half-typed name isn't
asked. No token, no cookie, and no redirect is followed; only the host you entered is asked.

### Update check (GitHub Releases)

Setting: Settings › General › Updates › **Check for updates automatically** (on by default).
Only GitVolt's packages check: a build from source (`target/`) has no update source and asks no
one (`crates/gitvolt-gpui/src/updates.rs`).

- **When:** 10 seconds after startup, then once a day while GitVolt runs, and whenever you click
  Help › **Check for updates** (or the button in About), even with the setting off.
- **Sends:** `GET https://api.github.com/repos/GitVoltApp/gitvolt/releases?per_page=30`, with no
  token (not even a GitHub account's you added), no cookie and nothing about you or your
  repositories. GitHub sees your IP address and `User-Agent: GitVolt/<version>`. A repeated check
  is conditional (an ETag), so an unchanged list is a cheap 304.
- **Download:** only when you click the update. GitVolt downloads that release's package for
  your install (`.deb`, `.rpm`, Arch package, Windows setup `.exe` or `.msi`, macOS `.dmg`) and its
  `SHA256SUMS` from `github.com/GitVoltApp/gitvolt/releases/download/…`, following GitHub's
  redirect to its asset storage (`objects.githubusercontent.com` or
  `release-assets.githubusercontent.com`), over https and without a token. No other host is followed.
- **Include pre-releases** (off by default) only changes which releases are offered.
- **Turn off:** uncheck the setting. GitVolt then asks GitHub only when you click Check for
  updates.

### Remote agent (GitHub Releases)

Working on a repository over SSH or in a container (the desktop app's Open repository › Remote)
needs GitVolt's agent on that machine (an experimental feature). GitVolt downloads it from the
agent's own release in GitVolt's repository, `agent/v<version>`
(`crates/gitvolt-core/src/updates/agent.rs`).

- **When:** only once you've turned remote repositories on. They're off until you press "Download
  and enable" (the Open screen's Remote box) or turn on Settings › Remote repositories: that
  downloads the Linux agents for both architectures (x86_64 and arm64) at once. After that, the first
  time you connect to a machine that needs the `.gz` one (every Windows machine does), and after an update that pins a newer
  agent version, for what the previous one had fetched. Off, GitVolt downloads no agent, not even
  after an update. Never on its own otherwise.
- **Turn off:** Settings › Remote repositories, or **Remove downloaded agents** there, which also
  deletes them.
- **Sends:** `GET https://github.com/GitVoltApp/gitvolt/releases/download/agent/v<version>/gitvolt-agent-<version>-linux-<arch>.xz`
  (or `.gz`, for a machine without `xz`; `-windows-<arch>.gz` for a Windows one), the agent version your GitVolt pins, following GitHub's
  redirect to its asset storage as the update download does, over https, without a token, through Settings ›
  Network's proxy. GitHub sees your IP address, `User-Agent: GitVolt/<version>`, and which
  system and architecture you connect to.
- **Kept** only if its SHA-256 is the one this GitVolt was built with (each release build carries
  the pinned agent's, `packaging/agent.json`); otherwise it's deleted. GitVolt never runs it on
  your computer: it sends it to the machine you connect to, through your own `ssh`, `docker` or
  `podman`, with nothing else.
- A build from source has no agent to download and asks no one; there, and only there,
  `GITVOLT_AGENT_BINARY` names a local build to send instead.
- **The machines themselves:** GitVolt connects only to the hosts and containers you name, through
  your own `ssh`, `docker exec` or `podman exec`; it sends them the agent and your requests about
  the repository there, and nothing else goes anywhere new. After a restart your tabs there are back,
  not connected: GitVolt contacts no machine, and looks no host name up, until you press Connect,
  which opens your other tabs on the same machine too. To suggest hosts and containers, the
  Remote form reads the `Host` lines of your `~/.ssh/config` (never written) and runs
  `docker ps` / `podman ps` on your computer. What you connected to (the host or container, the
  path and the agent's options, never a password or key) is kept in the profile, under Recent
  connections until you forget it, and with its tab and its saved group while there's one.
- **The forge, for a repository there:** its remotes are what that machine says, so GitVolt asks a
  forge about one with your account only once you've agreed to that project on that machine (the
  MR section asks; your answer is kept in the profile, `remoteForgeProjects`). Until then no forge
  request names it, and no forge data about it goes to that machine. "Use SSH instead" on a
  credential prompt there asks the forge only while an operation you started there runs.

### Avatars

Avatars are looked up in this order: the forge that hosts the repository, then Gravatar, then the
repository's own forge project again, then, for a GitHub noreply address with a user id, GitHub's
public avatar host. If none of these finds one, GitVolt shows the author's initials. Results are cached on disk under the SHA-256 hash of the email: an avatar
that was found for 7 days, a "no avatar" for 1 day.

**From your forge accounts.** Setting: Settings › Graph › Avatars › **From your forge
accounts** (on by default).

- **Which forge:** a commit author's email or name goes only to the forge that hosts the
  repository you are viewing: an account whose host is the host of one of the repository's
  remotes. Your other forge accounts are never asked. A repository with no remote on a host where
  you have an account gets no forge lookup; Gravatar and initials are used instead.
- **GitLab:** GitVolt calls `GET /avatar?email=<the author's email>` on that GitLab account. The
  email is sent in plain text, with your token.
- **GitHub:** GitHub's noreply addresses are looked up on `avatars.githubusercontent.com` by the
  user id or login in the address, without the token. For any other email, when the repository's
  forge project is on GitHub, GitVolt asks
  `GET /repos/<owner>/<repo>/commits?author=<email>&per_page=1`. That sends the email to GitHub
  with your token. GitVolt then fetches the picture from the avatar host without the token. It
  skips this lookup when the rate-limit budget runs low.
- **Forgejo:** its API can't look an email up, so no email is sent. A commit author whose email
  is the public email of a user GitVolt has already seen gets that user's picture, fetched from
  the Forgejo host without the token.
- **By name:** if nothing else found an avatar, GitVolt may look the author's name up on the
  repository's forge account. On GitLab that is a user search (`GET /users?search=<name>`). On
  GitHub and Forgejo it uses only people GitVolt has already seen, so no request is made.
- **Pictures the forge links:** project owners and MR/PR participants. These are fetched from
  that forge's own hosts, or from Gravatar when the forge links there and the Gravatar setting is
  on. No email is sent for them.
- **Turn off:** uncheck the setting. GitVolt then makes no avatar request to your forges.

**From Gravatar.** Setting: Settings › Graph › Avatars › **From Gravatar** (on by default).

- GitVolt requests `https://gravatar.com/avatar/<SHA-256 of the trimmed, lowercased
  email>?s=80&d=404`. The email itself is never sent, and GitHub noreply addresses are never
  looked up.
- A hash isn't anonymous. Anyone who already knows an email can compute the same hash, and
  Gravatar sees your IP address with each request.
- After a network error, GitVolt makes no Gravatar request for 3 minutes.
- **Turn off:** uncheck the setting. GitVolt then makes no request to Gravatar, including for
  Gravatar links a forge returns.

**GitHub noreply addresses, without an account.** Settings: both **From your forge accounts**
and **From Gravatar** (on by default).

- **When:** a commit author's email is `<id>+<login>@users.noreply.github.com` (GitHub's "Keep
  my email addresses private") and no step above found an avatar, even if you have no GitHub
  account in GitVolt.
- **What is sent:** GitVolt requests `https://avatars.githubusercontent.com/u/<id>?s=80&v=4`.
  Only the numeric user id goes out, in the URL path; never the email or the login, and never a
  token or cookie, even when you have a GitHub account. GitHub sees your IP address.
- The older `<login>@users.noreply.github.com` form has no id, so it gets no request here; only
  a GitHub account on the repository's forge looks it up (above).
- The answer is cached like a Gravatar one. After a network error, GitVolt makes no request to
  this host for 3 minutes.
- **Turn off:** uncheck either setting.

### Images and videos in rendered Markdown

These are the images in MR/PR descriptions and comments, and in Markdown files and diffs. A video
(an image link to an `.mp4`, `.m4v`, `.mov`, `.webm` or `.ogv` file, which GitLab shows as a
video) follows the same rules, up to 100 MB, and is never cached on disk. It plays from the bytes
the core fetched (see Videos, below).

- **The forge's own hosts:** when the repository has a forge account, the core fetches the image
  automatically.
  - GitLab: images on your GitLab host, fetched with your token. Uploads are read through its
    API, or, on a GitLab older than 17.4 (which has no uploads API), from the upload's own
    address on the same host.
  - Forgejo: none. Images on a Forgejo host load on a click, like any other host's.
  - GitHub: images on `github.com`, `user-images.githubusercontent.com`,
    `private-user-images.githubusercontent.com`, `raw.githubusercontent.com` and
    `avatars.githubusercontent.com`. These are fetched without the token, which only ever goes to
    `api.github.com`.
- **Any other host:** nothing is fetched until you click **Load image from `<host>`** (or **Load video from**). The core
  then fetches that image over https, without any token. The choice lasts for that image until
  GitVolt restarts.
- **No request:**
  - relative images in a Markdown file are read from the repository;
  - inline `data:` images (PNG, GIF, JPEG, WebP) are shown as they are.
- Found images are cached on disk (see below).
- **Open with default app**, offered for a video the app can't play: the core fetches the video
  again, saves it in `~/.cache/gitvolt/open/` and opens it with your default video player.

### HTML files

GitVolt doesn't render an HTML file: File View and Diff View show its source, with nothing
fetched. **Open old in browser** and **Open new in browser** open that side in your default
browser; a stored version goes as a read-only copy in `~/.cache/gitvolt/open/`, with the files it
uses by relative URL beside it, read from the repository. The browser then loads the rest (see
Open in browser, below).

### SVG files

An SVG in the diff, File View or a Markdown file is drawn in the app from its own text alone, as a
browser draws an SVG shown as an image: an `<image>` in it may only be a `data:` URI. Nothing is
fetched over the network and no file is read, so a path to a file on your computer or a
`\\host\share` path draws nothing (see [SECURITY.md](SECURITY.md)).

### Links

Clicking a link (`http`, `https` or `mailto`) opens it in your default browser. GitVolt itself
makes no request for it.

### Open in browser

**Open in browser** on an HTML file (**Open in default app** on any other file) hands the file to
your system's default app for it. The browser then loads whatever the page refers to (images,
scripts, fonts, trackers) from wherever it points, outside GitVolt and its rules. GitVolt makes
no request for it.

### Videos

A video in the diff or File View, and a video in rendered Markdown, plays through libmpv, mpv's
library, when your system has it installed. GitVolt ships none and never downloads one: without
it, the pane says how to install it (your distribution's package, `brew install mpv`, or mpv's
own Windows download, a link that opens in your browser; `crates/gitvolt-gpui/src/media/install.rs`).

libmpv reads only the bytes GitVolt hands it, in a process of its own: its config, scripts,
`ytdl` (which would fetch online videos), playlists and references are off, and FFmpeg may open
no URL (`protocol_whitelist`; `crates/gitvolt-gpui/src/media/mpv.rs`). On Linux that process is
also barred from opening TCP connections, where the kernel has Landlock's network rules (6.7
on). It does talk to your sound server, as any player does.

### Spell check

Spell check is offline. GitVolt ships an English (US) dictionary, built into the binary
(`crates/gitvolt-gpui/assets/dictionaries/`), and checks text against it in the app: nothing is
downloaded and no text is sent anywhere. The words you add are kept in `custom-dictionary.txt`
(below).

### What isn't there

GitVolt has no telemetry, analytics or crash reporting. The update check (above) is the only
request GitVolt makes on its own that isn't about your repositories or accounts (the remote
agent's download follows your "Download and enable", a connection you start, or an update while
remote repositories are on).

- The Rust code has no HTTP client besides the forge, Gravatar and update code above. The UI
  has none: GPUI's is left as its null client, which refuses every request.
- No crash reporter is built in. Crashes (Rust panics) and errors go only to the local log
  files.
- The packages' AppStream metadata names a screenshot on `raw.githubusercontent.com`. Software
  centres (GNOME Software, Discover) may download it to show GitVolt's page; that's the software
  centre's request, not GitVolt's.

## Data on your computer

Paths are the XDG defaults. `$XDG_CONFIG_HOME`, `$XDG_CACHE_HOME` and `$XDG_DATA_HOME` move them.
On macOS the config and data folders are `~/Library/Application Support/GitVolt` and the cache
`~/Library/Caches/GitVolt`, and the keyring is the login Keychain; on Windows the config is
`%APPDATA%\gitvolt`, the data and cache `%LOCALAPPDATA%\gitvolt`, and the keyring the Credential
Manager. A build from source (`target/`) keeps its own `gitvolt-gpui` folders and keyring service.

| Where | What |
|---|---|
| `~/.config/gitvolt/settings.json` | App settings, the window's last position, and the GitVolt version that last ran (for What's new). |
| `~/.config/gitvolt/profiles/<id>/profile.json` | Each profile: open tabs and recent repositories (their paths), repository folders, editor choice, extra git config path, per-repository settings, and the forge accounts (host, user name, where the token is kept, never the token). |
| System keyring, items with `service` = `gitvolt` | Forge tokens, one per profile and host; on macOS one item (`:tokens.<n>`) holds them all, beside the per-account items earlier versions left. |
| `~/.local/share/gitvolt/forge-tokens` | Forge tokens, only when no keyring was available. |
| `~/.local/share/gitvolt/forge-cache/` | The last MR/PR lists and project data per account, so a restart shows them at once. Removing an account deletes its host's folder. |
| `~/.local/share/gitvolt/journal/`, `rewrites/`, `tmp/` | The undo journal per worktree, the notes Push uses after a rewrite, and temporary index files. |
| `~/.local/share/gitvolt/remote-tags/` | Per repository, the tag names and commit ids each remote listed at the last fetch, so the graph's tag chips show where each tag is after a restart. |
| `~/.cache/gitvolt/logs/` | Log files: daily, the newest 7 kept, at most 50 MB in all, redacted. They contain repository paths, git commands and error messages, and a crash's message and where in the code it happened. |
| `~/.cache/gitvolt/avatars/`, `forge-avatars/` | Avatar and Markdown image caches, named by SHA-256 hashes. |
| `~/.cache/gitvolt/updates/` | The downloaded update package, while it waits to be installed (0700). Each download replaces the last. |
| `~/.local/share/gitvolt/remote-agent/<agent version>/` | The remote agent, as downloaded when you turned remote repositories on, for each architecture (0700). An update that pins a newer agent replaces the folder with that version's; Settings › Remote repositories › Remove downloaded agents deletes it. |
| `~/.cache/gitvolt/open/` | Old file versions written for "Open in…", an HTML page's copy with the files it uses, and videos opened with the default app. Copies more than a week old are deleted at startup. |
| `~/.cache/gitvolt/layout.json` | UI preferences (the zoom, density, the details and WIP splits, the Open screen's order, the file list's and the diff's choices) and unsent new-MR/PR drafts. |
| `~/.local/share/gitvolt/drafts.json` | Unsent commit messages, one per worktree, and a merge's message set aside. |
| `~/.config/gitvolt/custom-dictionary.txt`, `dictionary-imports.txt` | The words you add to the spell-check dictionary, and which of 1.x's word lists were already copied in. |
| `~/.config/gitvolt/local-storage-imported` | That 1.x's drafts and UI preferences were copied in (below), so it happens once. |
| `~/.cache/com.gitvolt.desktop/cef/` | Left by 1.x: its Chromium profile (its UI preferences and drafts, its spell-check words, `cef.log`). 2.0 reads it and never writes to it: once, at its first start, it copies 1.x's unsent commit and new-MR/PR drafts and the UI preferences 2.0 also has (the zoom, density, the diff's and file list's choices, the splits and orders) into `drafts.json` and `layout.json`, without replacing anything already there; and it copies the words you added to the dictionary. Once 2.0 has run, delete it. |
| `$XDG_RUNTIME_DIR/gitvolt-*` | The askpass and single-instance sockets. Removed when GitVolt exits. |
| Inside your repositories | Undo snapshots are stored as unreferenced commits in the repository's object store. `git gc` removes them in time. |

The font pickers (Settings › Appearance and Diffs and editors) read the names of the installed
fonts from the system's font folders. The list stays in memory for the session: it isn't written
anywhere or sent anywhere. Only the font you pick is saved, in `settings.json`.

GitVolt was called GitBolt before 0.7.0. GitVolt doesn't read what GitBolt left: its folders (the
same paths with `gitbolt` and `dev.gitbolt.desktop`) and its keyring items (`gitbolt`) stay until
you remove them, with the commands below under those names.

### Deleting it all

1. Remove each forge account in Settings › Accounts, and revoke its token on the forge. GitVolt
   doesn't revoke tokens.
2. Quit GitVolt, then run:

   ```sh
   rm -rf ~/.config/gitvolt ~/.cache/gitvolt ~/.local/share/gitvolt ~/.cache/com.gitvolt.desktop
   secret-tool clear service gitvolt
   ```

   `secret-tool` comes with libsecret, packaged as `libsecret-tools` on Debian and Ubuntu.

## The website

The website, [gitvolt.com](https://gitvolt.com/), is static
files on GitHub Pages, and its live demo runs in your browser. GitHub serves the files, so it sees
your IP address and browser as for any site it hosts (GitHub's
[privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)).
Beyond that:

- **Nothing from other sites.** The pages, the demo and their stylesheets load everything from the
  site itself, fonts included: nothing from another host. The deploy checks this
  (`ui/scripts/check-site.mjs`), including each page's Content-Security-Policy, and stops if a
  page would.
- **No cookies, analytics or tracking.**
- **The demo stays in the tab.** Its repositories download with the page and live in memory.
  Nothing you do in it leaves the tab, and it's gone when you reload or reset the demo.
- **Browser storage.** The demo's UI keeps preferences and unsent drafts in your browser's
  storage for the site. Clearing the site's data in your browser deletes them.
- **Downloads** link to the release's files on GitHub (github.com), which serves them.
