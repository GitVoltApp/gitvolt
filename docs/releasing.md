# Releasing GitVolt

A release is a tag. `just release <version>` prepares the release commit and tag locally;
pushing them starts [.github/workflows/release.yml](../.github/workflows/release.yml), which
builds the `.deb`, the Arch package, the `.rpm`, the two Windows installers and the macOS
`.dmg`, checks them, and uploads them to a **draft** GitHub release. You review the draft and publish it. Nothing is published
automatically.

The packages carry the desktop app, `crates/gitvolt-gpui`. 1.x was a Chromium-based app; 2.0's
packages keep its names, so a package manager, or 1.x's own updater, upgrades it in place
([Upgrading from 1.x](#upgrading-from-1x)).

## Two release lines

- **The app:** `v<version>` tags (`v2.1.0`), `packaging/app.json`'s version, `just release`,
  [release.yml](../.github/workflows/release.yml): the steps below.
- **The remote agent** (`crates/gitvolt-agent`, which the app sends to the machines it opens repositories
  on): `agent/v<version>` tags (`agent/v0.1.0`), the agent crate's own version, and
  [agent-release.yml](../.github/workflows/agent-release.yml). See [The remote agent's
  releases](#the-remote-agents-releases). The app pins one published agent version
  (`packaging/agent.json`), and its release refuses to build until it's pinned.

Only `v<version>` tags are app releases: the app's update check, the website's downloads
(`site-release.yml`, `scripts/site-release.py`) and `just release`'s "newer than every tag" ignore the
agent's. When both change, the order is: **agent tag → its release published → `just pin-agent` →
commit → app release.**

## The remote agent's releases

1. **Set the agent's version** in `crates/gitvolt-agent/Cargo.toml` (and `Cargo.lock`'s entry, which
   any cargo command updates), commit it to main, and tag that commit:

   ```sh
   git tag -a agent/v0.1.0 -m "GitVolt remote agent 0.1.0"
   git push origin agent/v0.1.0
   ```

2. **agent-release.yml** checks the tag against the crate's version (a mismatch fails first), builds
   `gitvolt-agent` with the `agent` profile for `x86_64-` and `aarch64-unknown-linux-musl`, each on a
   runner of its architecture (`ubuntu-24.04`, `ubuntu-24.04-arm`, cached as `release-agent-<arch>`),
   its C (zstd) compiled by Ubuntu's `musl-tools`, and for `x86_64-` and `aarch64-pc-windows-msvc`
   (`windows-2025`, `windows-11-arm`), the C runtime linked in, which the Windows bootstrap's tests then start through
   each shell there (`crates/gitvolt-agent/tests/bootstrap_windows.rs`); checks that each is static and that `--version`
   says the tag's version, then `xz -9e` (Linux's) and `gzip -9` them, writes `SHA256SUMS`, attests them (as
   [Build provenance](#build-provenance)), and **publishes** the release "GitVolt remote agent 0.1.0":
   no draft to review, since the app uses none of it until it's pinned. Below 1.0 (or with a
   pre-release version) it's a pre-release, and it's never marked the repository's latest release. Run
   workflow with a tag releases that tag; without one it's a dry run of the branch (the agents kept as a
   workflow artifact, 7 days). A re-run for an unpublished draft finishes it; a published one is left alone.
3. **Pin it in the app:** `just pin-agent 0.1.0` reads the published release's `SHA256SUMS` with `gh`,
   checks each asset against the digest GitHub computed for it, and writes `packaging/agent.json`
   (`scripts/agent-pins.py`): the version and its assets' SHA-256s (four for Linux, two for Windows; 0.1.0 has
   Linux's alone, and the app then offers no Windows remotes). The first pin with Windows agents also needs
   `REMOTE_WINDOWS = true` in `ui/src/open/remoteExperimental.ts`, which a test compares. The pins come from the bytes
   actually published, never from a local build (the agent isn't built reproducibly across machines).
   Commit it.
4. **Release the app** as below. Its builds embed `packaging/agent.json` (a packaged build only: a build
   from source downloads no agent, and honours `GITVOLT_AGENT_BINARY` instead), and each checks that
   the binary carries their digests (`scripts/check-agent-pins.sh`; the Windows job's own lines).
   Placeholder digests (the file's state until the first `just pin-agent`) fail the release, and
   `just release` before it; a dry run only warns. `just release` also refuses while the pinned version isn't
   `crates/gitvolt-agent`'s own: the app would ship without what CHANGELOG.md may already say it has (2.1.0 pins
   0.1.0, which has no Windows agents). `GITVOLT_OLDER_AGENT=1 just release …` releases it so on purpose, once the
   changelog promises nothing of the new agent.

An app release that keeps the same agent version needs none of this. One that pins a new agent version
makes installed apps fetch it after they update (only while remote repositories are on).

## Before you start

- **main must be green.** The release workflow builds and checks the packages, but it doesn't run
  the test suite, and CI (`ci.yml`) checks only the Rust formatting and the web UI's types. Run
  `just lint` and `just test` on the commit you're releasing; `just e2e` (the web UI's smoke
  suite) when `ui/` changed since the last release, since the website's demo is built from it;
  for a change that only macOS or Windows can show, the `macOS and Windows` workflow too
  ([docs/dev-setup.md](dev-setup.md#macos)); and `just visual`, the native app's pixel goldens (Linux, a container:
  CONTRIBUTING.md), which `just test` leaves out.
- **CHANGELOG.md's `## [Unreleased]` section lists the release's changes.** Its contents become
  the release notes. `just release` refuses an empty section. The dated sections are also the
  packages' AppStream release history (`scripts/package-meta.py`), and the newest one's tag pins
  the metainfo's screenshot URL, so push the tag with the release.

## Steps

1. **Prepare the release** on an up-to-date main, with no uncommitted changes:

   ```sh
   just release 0.1.0-alpha.1
   ```

   It sets the version in `packaging/app.json` (what the packages are named after), the workspace
   `Cargo.toml` and `Cargo.lock`, and `ui/package.json` and its lockfile (`scripts/set-version.py`). Then it turns `## [Unreleased]` into
   `## [0.1.0-alpha.1] - <today>` under a fresh, empty `## [Unreleased]`, commits
   "Release 0.1.0-alpha.1" and creates the annotated tag `v0.1.0-alpha.1`. It never pushes.

   It refuses to run when you're not on main, when tracked files have uncommitted changes, when
   main is behind `origin/main`, when the version is invalid, already tagged, or not newer
   than every `v*` tag, or when the remote agent isn't pinned, or not at its crate's version
   (`packaging/agent.json`: see [The remote agent's releases](#the-remote-agents-releases)). If a step fails
   partway, it restores the files it edited. It leaves the agent's own version alone.
   To undo a release you haven't pushed: `git tag -d v0.1.0-alpha.1 && git reset --hard HEAD~1`.

2. **Push the commit and the tag together** (the command `just release` prints):

   ```sh
   git push origin main v0.1.0-alpha.1
   ```

   GitVolt's Push does the same with **Push tags with branches** on (the default), since the
   tag is annotated. The build then runs on main's push, warm (see
   [Which run builds](#which-run-builds)). Pushed apart, it still releases: see there.

3. **Wait for the workflow:** Actions → Release (see [Build time and cost](#build-time-and-cost)).
   It fails fast when the tag doesn't match `packaging/app.json`'s version or CHANGELOG.md has no
   section for it.

4. **Review the draft** under Releases. It's titled "GitVolt 0.1.0-alpha.1" and has the
   changelog section as its notes, plus the `.deb`, the `.pkg.tar.zst`, the `.rpm`, the Windows
   `-setup.exe` and `.msi`, the macOS `.dmg`, and `SHA256SUMS` (the remote agent is in its own
   release). A
   version with a pre-release part (`-alpha.1`, `-rc.2`) is marked pre-release. Edit the notes
   if needed, and install the packages from the draft to try them.

5. **Publish** the draft. GitHub marks a published release as the latest unless it's a
   pre-release.

6. **The website's downloads update by themselves.** Publishing starts the Site downloads
   workflow: it writes `site/data/release.json` for the release, commits it to main as
   "Site: downloads for 0.1.0" and deploys the website. A pre-release is offered only while
   there's no other release. Pull main (`git pull --rebase`) before you next push
   it. See [docs/website.md](website.md#downloads).

## Asset names are an API

Installed GitVolts find their update by these names (`crates/gitvolt-core/src/updates/release.rs`),
in the releases of `GitVoltApp/gitvolt` only. GitBolt 0.6.1, the app under its old name, also takes
these names, from `GitVoltApp/gitvolt` (or `GitBoltApp/gitbolt` while that one doesn't exist), and
installs GitVolt. So keep the names exactly as they are, and keep `SHA256SUMS` in every release: an update
whose package `SHA256SUMS` doesn't list is never installed. The website's downloads
(`scripts/site-release.py`) find the packages by these names too.

| Install | Asset |
|---|---|
| `.deb` | `GitVolt_<version>_amd64.deb` |
| Arch | `GitVolt-<pkgver>-1-x86_64.pkg.tar.zst` (`<pkgver>`: the version without the pre-release's `-`) |
| `.rpm` (Fedora, openSUSE) | `GitVolt-<version>-1.x86_64.rpm` (the version as in the `.deb`'s name: `GitVolt-0.1.0-alpha.1-1.x86_64.rpm`, although the package's Version is `0.1.0~alpha.1`) |
| Windows (NSIS) | `GitVolt_<version>_x64-setup.exe` |
| Windows (MSI) | `GitVolt_<version>_x64.msi` |
| macOS | `GitVolt_<version>_aarch64.dmg` (Apple Silicon; an Intel Mac takes `GitVolt_<version>_x64.dmg`, which no release has yet). The image holds `GitVolt.app` at its top level |
| Remote agent (downloaded by the app, never by hand), in the `agent/v<version>` release | `gitvolt-agent-<version>-linux-x86_64.xz` and `-linux-aarch64.xz`, the same `.gz`, and `-windows-x86_64.gz` and `-windows-aarch64.gz` (`crates/gitvolt-core/src/updates/agent.rs`), from `releases/download/agent/v<version>/`. The app checks each against the SHA-256 its own build carries (`packaging/agent.json`), not `SHA256SUMS` |
| all | `SHA256SUMS` (`sha256sum` output listing each package, or each agent) |

The tag stays `v<version>`, and the release's body (the CHANGELOG section) is what the update
dialog shows. Drafts are never offered; a release marked pre-release (or with a pre-release
version) is offered only to users who include pre-releases, or who run a pre-release.

Each package says how it was installed in an `install-kind` file beside the binary, which the
app reads at run time (one build goes into several packages of a platform, so the binary itself
can't know):

- the `.deb` ships `/usr/share/GitVolt/install-kind` = `deb` (`scripts/package-deb.sh`), and
  `scripts/package-arch.sh` rewrites it to `arch`, `scripts/package-rpm.sh` to `rpm`;
- the NSIS installer writes `install-kind` = `nsis` beside `GitVolt.exe`, and the MSI installs
  `packaging/windows/install-kind-msi` (`msi`) there; `scripts/package-windows.ps1` checks the
  MSI has it;
- the `.dmg`'s GitVolt.app has `Contents/Resources/install-kind` = `dmg` (the bundle's place for
  its files: `packaging/macos/install-kind-dmg`, copied by `scripts/package-macos.sh`, which checks
  it). An update mounts the new `.dmg` and copies its `GitVolt.app` over the running bundle, so the
  image must keep holding `GitVolt.app` at its top level.

Only a packaged build (`GITVOLT_PACKAGED=1`, which `just package`, `just package-windows` and
`just package-macos` set) asks GitHub for updates; a build from source has no update source and no
`install-kind`. The package recipes also bake the stamped version in (`GITVOLT_BUILD_VERSION`),
which the status bar and the update check use.

## Upgrading from 1.x

1.x was the same core in a Chromium-based shell (Tauri on CEF). 2.0's packages keep everything an
installed 1.x knows them by, so 1.x's own update installs 2.0 over itself, and so does a package
manager:

- **The same packages:** `gitvolt` (deb, RPM, Arch), the MSI's UpgradeCode, the NSIS installer's
  folder and uninstall entry, `GitVolt.app` with the bundle id `com.gitvolt.desktop` and the same
  designated requirement ([macOS signing](#macos-signing)); the same asset names (above), the
  same `install-kind` files.
- **The same files where 1.x had them:** `/usr/share/GitVolt/gitvolt` with `/usr/bin/gitvolt`,
  `GitVolt.desktop`, the `com.gitvolt.desktop` icons and metainfo, `/usr/share/doc/gitvolt`;
  `GitVolt.exe` in the install folder; `GitVolt.app/Contents/MacOS/GitVolt`.
- **The same user data:** the packaged binary is GitVolt itself: its config, data and cache
  folders (`~/.config/gitvolt` and so on; `GitVolt` on macOS), the keyring service `gitvolt`, the
  single-instance lock, the window class `gitvolt` (the desktop entry's `StartupWMClass`) and
  GitHub's releases for updates. So 1.x's settings, profiles, accounts and tokens are 2.0's.

The old files go with the upgrade: dpkg, rpm and pacman remove what 2.0 no longer installs
(Chromium, CEF, its sandbox helper); the NSIS installer runs 1.x's uninstaller first, as every
update does; the MSI's major upgrade removes 1.x; the `.dmg` update swaps the whole bundle. Left
behind, in the user's cache folder: 1.x's Chromium profile (`com.gitvolt.desktop/cef/`), which
nothing reads any more. On macOS the Keychain asks at the first launch after the upgrade for each
forge account's token, which 1.x kept in an item of its own, as the new build copies them into its
one item; an in-app update after that asks nothing ([macOS signing](#macos-signing)).

How the upgrade is checked:

| What | Where | Script |
|---|---|---|
| 1.8.1's `.deb`, RPM and Arch package from its release, then 2.0's over them, in Ubuntu, Fedora and Arch containers | `just test-upgrade [deb\|rpm\|arch]`, locally (Docker) | `scripts/test-upgrade.sh`, `scripts/launch-check.sh` |
| The app updating itself to a fictional release from a fake GitHub (a `.deb`, Ubuntu container) | `just test-update`, locally (Docker) | `scripts/test-update.sh`, `scripts/fake-releases.py` |
| 1.8.1's `.dmg`, then 2.0's over it, then 2.0's in-app update, which hands two accounts' tokens over | the release workflow's `macos-upgrade` job, on a dry run | `scripts/test-macos-upgrade.sh` |
| The MSI and the NSIS installer over 1.8.1's | by hand, on Windows | |

`test-macos-upgrade.sh` runs on a throwaway runner only (it installs apps in `/Applications`,
edits `/etc/hosts` and listens on port 443): 1.8.1 moves a fictional token into the login keychain,
then 2.0 must start under the hardened runtime, read 1.8.1's settings and update itself from a fake
GitHub. The keychain asking before it gives 2.0 1.8.1's item is expected (a `.dmg` installed by hand)
and reported. The update goes to this build re-signed with the release certificate as 9.9.9 (the job
imports it, as the `macos` job does), with two fictional accounts whose tokens 2.0 may read: 2.0 must
copy them into its one item, hand both to 9.9.9 (its log), and 9.9.9 must save them as its own item
(its cdhash in the partition list) and read them at launch; any Keychain prompt in that step fails
the job. The screenshots, logs and the items' access control are in the job's `macos-upgrade`
artifact.

## The move from GitBoltApp/gitbolt

The project was called GitBolt until 0.7.0, and its repository was `GitBoltApp/gitbolt`. On
2026-10-14 it was transferred to `GitVoltApp/gitvolt` and renamed in one call, so GitHub redirects
the old addresses. 0.6.1 bridged the two names (it checks `GitVoltApp/gitvolt` first, takes
`GitVolt_*` packages and updates into GitVolt); 0.6.0 and earlier only know `GitBoltApp/gitbolt`
and the GitBolt asset names, so they can't follow (the README says so). GitVolt itself checks
`GitVoltApp/gitvolt` only and takes only `GitVolt_*` packages.

- **Never delete or rename the `GitBoltApp` organization, nor create a `gitbolt` repository in
  it.** It would take over the old address: an install still on 0.6.0 (or on 0.6.1, if
  `GitVoltApp/gitvolt` were missing) would check it and its updates would be captured, and
  GitHub's redirect for old links would end. The old Pages address
  redirects through the `GitBoltApp/gitboltapp.github.io` repository for the same reason.
- **Since 1.0.0, GitVolt doesn't take over a GitBolt install.** Its packages don't replace
  GitBolt's, and its first start doesn't move GitBolt's folders or keyring items (0.7.x did): a
  GitBolt user installs GitVolt fresh. What stays: the metainfo `<replaces>` `dev.gitbolt.desktop`,
  the MSI's UpgradeCode, every package named `gitvolt`, and every `GitVolt_*.dmg` containing
  `GitVolt.app`.

## Versions

A release version is [SemVer](https://semver.org) without build metadata: `X.Y.Z` or
`X.Y.Z-<pre-release>`. The pre-release is a lowercase word (`alpha`, `beta`, `rc`), then
optional dot-separated lowercase words or numbers: `0.1.0-alpha.1`, `0.2.0-rc.2`. Identifiers
that mix letters and digits, like `alpha10`, are refused, because SemVer and pacman would sort
them differently. The rules are in `scripts/version.py`.

Each package manager gets a version that sorts the same way as SemVer, with pre-releases
before the release:

| SemVer (tag `v…`) | `.deb` and `.rpm` Version | Arch `pkgver` | Files |
|---|---|---|---|
| `0.1.0-alpha.1` | `0.1.0~alpha.1` | `0.1.0alpha.1` | `GitVolt_0.1.0-alpha.1_amd64.deb`, `GitVolt-0.1.0alpha.1-1-x86_64.pkg.tar.zst`, `GitVolt-0.1.0-alpha.1-1.x86_64.rpm` |
| `0.1.0-rc.2` | `0.1.0~rc.2` | `0.1.0rc.2` | `GitVolt_0.1.0-rc.2_amd64.deb`, `GitVolt-0.1.0rc.2-1-x86_64.pkg.tar.zst`, `GitVolt-0.1.0-rc.2-1.x86_64.rpm` |
| `0.1.0` | `0.1.0` | `0.1.0` | `GitVolt_0.1.0_amd64.deb`, `GitVolt-0.1.0-1-x86_64.pkg.tar.zst`, `GitVolt-0.1.0-1.x86_64.rpm` |
| local build of `0.1.0` | `0.1.0+202610051325.ab4dbf9e` | `0.1.0.202610051325.ab4dbf9e` | stamped, as before |

- Debian's `~` sorts before anything, so `0.1.0~alpha.1` is older than `0.1.0`
  (`scripts/version.py deb`, which `package-deb.sh` uses).
- rpm sorts `~` before anything too, and treats `+` as a separator, so the RPM takes the `.deb`'s
  Version as is (Release `1`; `scripts/rpm-pkg.py`). Its file name keeps the SemVer form, as
  the `.deb`'s does.
- pacman's `vercmp` treats a leftover part that starts with a letter as older, but one that
  starts with a `.` as newer: `0.1.0.alpha.1` would sort *after* `0.1.0`, so the word follows the
  number directly (`scripts/arch-pkg.py`).
- `scripts/test-version-order.sh` (part of `just test-scripts`) checks the whole order with
  `dpkg --compare-versions`, and with `vercmp` and rpm's `rpm.vercmp` when they're installed. Run
  it with `GITVOLT_TEST_DOCKER=1` to use them in `archlinux:latest` and `fedora:latest`
  containers.

Windows wants numeric versions: the MSI's `ProductVersion` and the files' `FILEVERSION` are
`X.Y.Z.0` for every build of `X.Y.Z`, its pre-releases and local builds included. Windows Installer
compares only the first three fields, so the MSI allows same-version upgrades
(`AllowSameVersionUpgrades`): any build of `0.1.0` replaces whichever `0.1.0` build is installed,
pre-release or not, and an older `X.Y.Z` is refused. The full version stays in the file names
(`GitVolt_0.1.0-alpha.1_x64-setup.exe`, `GitVolt_0.1.0-alpha.1_x64.msi`), in the files' version
strings (Properties > Details) and in the NSIS installer's entry in Settings > Apps; the MSI's
entry shows `0.1.0.0`.

Local `just package` builds stay stamped (`<version>+<UTC time>.<commit>`), so each one installs
over the last. `GITVOLT_RELEASE_VERSION=<version> just package` builds the plain version the way
the workflow does; it must equal `packaging/app.json`'s version (`scripts/package-version.sh`).

Local builds compress fast (zstd 3); see [dev-setup.md](dev-setup.md#packaging-just-package).
The workflow sets `GITVOLT_PACKAGE_COMPRESSION=release` (`GITVOLT_RELEASE_VERSION` alone implies
it too): the `.deb` in gzip 6, the Arch package and the RPM in zstd -19, as they have always
shipped.

## What the workflow does

After **Plan** (see [Which run builds](#which-run-builds)), the Linux, Windows and macOS builds run side
by side, then the release job. None builds the remote agent ([its own
workflow](#the-remote-agents-releases)): each checks that the app carries the agent's pins. Each build job has read-only
access to the repository, caches its Rust build and cargo-about under its own key (`release-linux`,
`release-windows`, `release-macos`), saved from main only, and installs the web UI's packages (`npm ci`
in `ui/`), which the assets' notices are read from.

1. **Build and check the packages** (`linux`, `ubuntu-24.04`):
   - checks the tag against `packaging/app.json`'s version, the remote agent's pins
     (`scripts/check-agent-pins.sh`: placeholders fail a release), and extracts the release notes from
     CHANGELOG.md (`scripts/changelog.py notes <version> CHANGELOG.md`);
   - installs the toolchain: the system packages (what the app links: `libasound2-dev`,
     `libfontconfig-dev`, `libfreetype-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`,
     `libxcb1-dev`, `pkg-config`; and for packaging `dpkg-dev`, `zstd`, `python3`, `jq`,
     `binutils`, `appstream` and `desktop-file-utils`), stable Rust, Node 22, `just` and
     cargo-about 0.9.2;
   - runs `just package` with `GITVOLT_RELEASE_VERSION` and `GITVOLT_PACKAGE_COMPRESSION=release`
     set. That generates the third-party license notices (`scripts/licenses.sh`, failing on a
     license outside `about.toml`'s allow-list; see [licensing.md](licensing.md)), builds the app
     as GitVolt (`GITVOLT_PACKAGED`), and runs `package-deb.sh`, `check-deb.sh`, then
     `package-arch.sh` and `package-rpm.sh` side by side;
   - runs `just check-arch-pkg` (Docker), which installs the Arch package in `archlinux:latest`
     and checks it, its notices and a headless start included, then `just check-rpm-pkg`, which
     does the same for the RPM in `fedora:latest` with dnf;
   - writes `SHA256SUMS`, and keeps the packages, the checksums and the notes as a workflow
     artifact for 3 days.
2. **Build the Windows installers** (`windows`, `windows-latest`): stable Rust, Node 22, `just` and
   cargo-about 0.9.2; runs `just package-windows` with `GITVOLT_RELEASE_VERSION` set (see
   [Windows installers](#windows-installers)), and keeps both installers and their checksums as a
   workflow artifact. NSIS, WiX and rcedit are cached too.
3. **Build the macOS disk image** (`macos`, `macos-15`, Apple Silicon): stable Rust, Node 22, `just`
   and cargo-about; imports the signing certificate into a throwaway keychain (see
   [macOS signing](#macos-signing)), runs `just package-macos` with `GITVOLT_RELEASE_VERSION` set
   (see [macOS disk image](#macos-disk-image)), deletes the keychain, and keeps the `.dmg` and its
   checksum as a workflow artifact.
4. **Install the disk image over 1.8.1** (`macos-upgrade`, dry runs only): the `.dmg` over 1.8.1's
   on a fresh Mac, then its in-app update ([Upgrading from 1.x](#upgrading-from-1x)). A release
   doesn't wait for it.
5. **Draft the GitHub release** (`release`, `contents: write`, only with a tag): verifies the
   build jobs' checksums and merges them into one `SHA256SUMS`, adds build provenance attestations for
   every package (see below), and creates the draft release,
   or updates it on a re-run.

The packages' `Depends` come from the build machine's libraries (dpkg-shlibdeps), so packages
built on the 24.04 runner install on Ubuntu 24.04 and later. The RPM's `Requires` come from the
same libraries (glibc 2.39's symbol versions): Fedora 40 and later. A local `just package` on a newer
distribution can require newer library versions; publish the workflow's packages, not local ones.

## Which run builds

Only runs on main save caches: a tag's run can restore caches saved on main, but not another
tag's. So a release builds on main, and each release warms the next one, as long as GitHub keeps
the caches (it evicts them after 7 days unused; the next release then builds cold). One build
per release, decided by the workflow's first job, **Plan**:

- **A push to main that changes `Cargo.lock`** (a release's version bump does): if the pushed
  commit carries a `v<version>` tag, this run releases it (an `agent/v*` tag isn't one). Otherwise it does nothing (a few seconds).
- **A pushed `v*` tag:** waits for main's run on the same commit. If that one releases the tag,
  this run stops. If not (the tag was pushed after its commit, or main's push didn't run), it
  builds and drafts the release itself, from cold caches. Nothing is lost either way.
- **Run workflow** (Actions → Release → Run workflow, on main) with a **tag**: releases that tag
  (its commit, warm). The way to redo or rescue a release by hand.

## Windows installers

`just package-windows` (on Windows; `scripts/package-windows.ps1`) builds once and packages twice,
into `target\release\bundle\windows\`:

- **`GitVolt_<version>_x64-setup.exe`** (NSIS): installs for the current user, no administrator
  rights, into `%LOCALAPPDATA%\Programs\GitVolt`. Silent: `/S`, and `/D=<folder>` (last,
  unquoted) for another folder. Settings > Apps lists it; its uninstaller is
  `uninstall.exe` (`/S` for silent). Installing a newer one over it runs the old uninstaller first.
- **`GitVolt_<version>_x64.msi`** (WiX v5): installs for all users into `Program Files\GitVolt`
  (administrator rights), for managed deployment: `msiexec /i GitVolt_<version>_x64.msi /qn`.

Both add a Start menu shortcut and "Open in GitVolt" on folders in File Explorer, and leave the
user's settings and data (`%APPDATA%\gitvolt`, `%LOCALAPPDATA%\gitvolt`) on uninstall.

The MSI keeps GitBolt's UpgradeCode (the app's name before 0.7.0): never change it. The NSIS
installer leaves a GitBolt install alone.

The installed folder holds `GitVolt.exe` (the app, with GitVolt's icon and version information;
GPUI's own manifest, per-monitor DPI awareness, kept), `install-kind` and the license notices in
`licenses\`.

The packaging tools are pinned and downloaded on first use into `target\windows-tools` (checked
against their SHA-256; WiX through `dotnet tool install`): NSIS 3.11, WiX 5.0.2 and rcedit 2.0.0.
The MSI also goes through Windows Installer's ICE checks.

### Signing

The installers aren't signed yet, so SmartScreen warns about them ("Windows protected your PC" >
More info > Run anyway). The hook is in place: `GITVOLT_SIGN_COMMAND`, a command that signs the
file path appended to it in place (for example `signtool sign /fd sha256 /tr <timestamp URL> /td
sha256 /f <certificate>`). With it set, `package-windows.ps1` signs, in order:

1. `GitVolt.exe`;
2. the NSIS uninstaller (while the installer is built, through NSIS's `!uninstfinalize`), then the
   installer;
3. the MSI.

In the workflow, set it in the "Build the installers" step of the Windows job, from a secret.

## macOS disk image

`just package-macos` (on a Mac; `scripts/package-macos.sh`) builds the release binary as GitVolt
(`GITVOLT_PACKAGED`), then `GitVolt.app` by hand, with no bundler, and
`target/release/bundle/dmg/GitVolt_<version>_aarch64.dmg` (`hdiutil`), which holds `GitVolt.app` and
a link to `/Applications`. The app is one Mach-O, `Contents/MacOS/GitVolt`, with no helpers or
frameworks; `Contents/Info.plist` (from `packaging/macos/Info.plist.in`) declares folders as a
document type (Open With) and macOS 12 as the minimum; `Contents/Resources` has the icon, the
`install-kind` marker and the license notices. The script then checks the signature (see below),
the marker, the notices, the document type, the version and the binary's architecture, in the
bundle and again in the mounted image.

### macOS signing

The release's app is signed with **GitVolt's own self-signed code-signing certificate**, so that
macOS recognises each new version as the same app:

| | |
|---|---|
| Subject | CN "GitVolt Self-Signed Code Signing", O GitVolt |
| Key | RSA 3072; extended key usage code signing (critical) |
| Valid until | 2046 |
| SHA-1 | `A5:88:1F:4C:AA:33:ED:87:6E:1F:79:49:0E:6A:B8:E3:ED:68:C3:9B` |

macOS remembers an app's Privacy & Security permissions (folder access such as Downloads) by the
app's *designated requirement*. For an ad-hoc signature, as up to 1.2.0, that is the build's hash
(`cdhash H"…"`), new with every build, so each update asked again (#11). Signed with the
certificate it is the same in every release:

```
identifier "com.gitvolt.desktop" and certificate root = H"a5881f4caa33ed876e1f79490e6ab8e3ed68c39b"
```

(codesign's default for a certificate outside Apple's: the identifier and the hash of the chain's
root, which for a self-signed certificate is the certificate itself.) The first signed release
still asked once, since 1.2.0's requirement was its cdhash; the ones after it don't. 2.0 is signed
with the same certificate and identifier as 1.x, so its requirement is 1.x's, and the upgrade
keeps the permissions.

**The Keychain and updates.** A login-keychain item (where GitVolt keeps forge tokens) has two
checks: its access list, which names apps by the designated requirement, so it matches every
release; and its *partition list*, which names the app that created it by its Team ID, for code
signed with an Apple Developer ID, and otherwise by its cdhash (`partition_id: cdhash:…`). A new
build has a new cdhash, so it fails the partition check and macOS asks for the login password;
**Always Allow** adds that build's cdhash only. So GitVolt keeps every token in one item, read at
launch, and an in-app update's old build hands the tokens to the new one, which saves them as its
own item (SECURITY.md, "Forge tokens"): the Keychain asks once per update at launch, and none
after an in-app update when the previous build was allowed. It still asks after a `.dmg` installed
by hand, and at the first start of a version with the one item, once per account it copies in. Checked on a
`macos-15` runner (October 2026, a one-off job): an item made by a tool signed with this
certificate is read without a prompt by a rebuild of it in a keychain without partitions, and
refused (`errSecAuthFailed` with interaction off) in the login keychain. Only a Team ID (Apple
Developer Program) gives a partition that survives updates.

**It isn't notarization.** The certificate isn't Apple's: no Developer ID, no Team ID, and the
`.dmg` isn't notarized. Gatekeeper still rejects a downloaded copy (`spctl --assess` says
"rejected"), so it needs the quarantine flag cleared once, on the downloaded `.dmg` before it's
opened (`xattr -d com.apple.quarantine GitVolt_<version>_aarch64.dmg`) or on the installed app
(`xattr -dr com.apple.quarantine /Applications/GitVolt.app`), or **Open Anyway** (README.md). An update downloaded by GitVolt itself carries no quarantine flag, so
it needs neither. Nothing trusts the certificate, and nothing needs to: codesign signs with an
untrusted identity by its hash (`security find-identity` lists it as `CSSMERR_TP_NOT_TRUSTED`,
"0 valid identities"), `codesign --verify --deep --strict` checks the signature against its own
designated requirement, which names the certificate's hash rather than a trusted anchor, and so
does Privacy & Security. So the certificate is never added to a trust store, not even on the
runner.

**How the release signs.** The certificate and its key are two repository secrets:
`MACOS_CERTIFICATE_P12` (the `.p12`, base64, with the friendly name "GitVolt Self-Signed Code
Signing" and the legacy encryption `security import` reads) and `MACOS_CERTIFICATE_PASSWORD`. The
macOS job's "Signing keychain" step (`scripts/macos-keychain.sh import`) puts them in a throwaway
keychain on the runner, unlocked and searched for the build, tries a signature, and sets
`GITVOLT_MACOS_SIGNING_IDENTITY` to the certificate's SHA-1; the job deletes the keychain after
the build, whatever happens. A run on `GitVoltApp/gitvolt` without the secrets fails there; a
fork's run builds ad-hoc.

`just package-macos` signs with `GITVOLT_MACOS_SIGNING_IDENTITY` when it's set (an identity in
the keychain search list, by SHA-1 or name), and ad-hoc otherwise (a local build, a fork). It signs
the bundle (one Mach-O, so one signature covers it) with the hardened runtime and
`packaging/macos/GitVolt.entitlements`, whose one entitlement turns off library validation: videos
play through the user's own libmpv (Homebrew's), which someone else signed, and the hardened
runtime would refuse to load it. With an identity it signs the `.dmg` too. The script then
checks, in the bundle and in the mounted `.dmg`: `codesign --verify --deep --strict`, the
hardened runtime, the library-validation entitlement, the identifier and, with an identity, that
the designated requirement is the identifier and the certificate's hash (never a cdhash). It
prints the signature (`Authority=GitVolt Self-Signed Code Signing`, `TeamIdentifier=not set`) and
the requirement.

**Where it's kept.** The `.p12` and its password are in the repository's secrets, which GitHub
never shows again, and in the maintainer's password manager, the only copy to restore them from.
Neither belongs in the repository, a log or an issue.

**Rotating it** (only if the key leaks or the certificate nears 2046): every user gets **one more
round of folder-permission prompts** after the first update signed with the new certificate, as
with the move from ad-hoc. To make a new one:

```sh
openssl req -x509 -newkey rsa:3072 -sha256 -days 7300 -noenc -keyout key.pem -out cert.pem \
  -subj "/CN=GitVolt Self-Signed Code Signing/O=GitVolt" \
  -addext "basicConstraints=critical,CA:FALSE" -addext "keyUsage=critical,digitalSignature" \
  -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -legacy -inkey key.pem -in cert.pem \
  -name "GitVolt Self-Signed Code Signing" -out gitvolt-codesign.p12
base64 < gitvolt-codesign.p12 | gh secret set MACOS_CERTIFICATE_P12 -R GitVoltApp/gitvolt
gh secret set MACOS_CERTIFICATE_PASSWORD -R GitVoltApp/gitvolt   # prompts for it
```

Keep the `.p12` and its password in the password manager, delete `key.pem`, and update the SHA-1
and the requirement above and in SECURITY.md (`openssl x509 -in cert.pem -noout -fingerprint
-sha1`).
A dry run of the release workflow shows the new `Authority` and requirement before a release.

**A Developer ID instead**, should the project ever join the Apple Developer Program: put that
certificate in the same two secrets, and add notarization (`xcrun notarytool submit --wait` and
`xcrun stapler staple` on the `.dmg`, in `scripts/package-macos.sh`). Its requirement is Apple's form (`anchor apple generic`
and the Team ID), so users would see one more round of prompts then too; after it, the Team ID
would also let the Keychain's **Always Allow** carry over, and the hand-off would no longer be needed.

**Versions.** `CFBundleShortVersionString` and `CFBundleVersion` are the package version as is
(`0.4.0-rc.1`, or a local build's stamp): macOS shows it in Finder and nothing compares it, since
the updater uses GitVolt's own version.

**Intel Macs.** Not built yet: the release has only the `aarch64` `.dmg`. An Intel build would
be a second, separate `GitVolt_<version>_x64.dmg` (the updater already picks its own
architecture's; `package-macos.sh` names it so when it runs on an Intel Mac). A universal app
would be two builds joined with `lipo`, doubling the download for everyone.

## Dry run

Actions → Release → **Run workflow**, on main, with the tag left empty. It builds and checks the
packages from the branch's version, as the plain version, and keeps them as a workflow artifact
(3 days). It creates no release and no tag. A missing CHANGELOG section is only a warning. It
also installs the `.dmg` over 1.8.1's on a fresh Mac (`macos-upgrade`), and warms the caches.

## Re-running and fixing

- **A transient failure** (a download, the Arch mirror in `check-arch-pkg`, Fedora's in
  `check-rpm-pkg`): use "Re-run failed
  jobs". Re-running only the release job reuses the run's build artifact (kept 3 days).
- **Re-running for the same tag** updates the draft's title, notes and pre-release flag, and
  replaces its assets (`gh release upload --clobber`). If the release is already published, the
  job fails and leaves it untouched.
- **A broken release that needs a code fix:** delete the draft, delete the tag
  (`git push origin :refs/tags/v0.1.0-alpha.1` and `git tag -d v0.1.0-alpha.1`), fix it on
  main, and release again. Once a version is published, don't reuse it: release the next one.

## Build provenance

The release job attests every package with `actions/attest-build-provenance`, so anyone can
check that a file came from this workflow:

```sh
gh attestation verify GitVolt_0.1.0-alpha.1_amd64.deb --repo GitVoltApp/gitvolt
```

Attestations need a public repository, or GitHub Enterprise Cloud for a private one. While the
repository is private, the step is skipped unless the repository variable `GITVOLT_ATTEST` is
`true` (set it only on a plan that supports them). `SHA256SUMS` is always uploaded.

## Build time and cost

Each build job's timeout is 120 minutes; the Rust release build is the longest step of each.
With main's caches warm, it rebuilds only GitVolt's own crates; cold (no release for 7 days, or a
tag's run whose commit main didn't build), it builds every dependency, Zed's GPUI among them. The
three build jobs run at the same time, so a release takes about as long as the slowest of them.

GitHub-hosted runners are free for a public repository. On a private one the runs count against
the account's included Actions minutes, Linux at a 1× rate, Windows 2× and macOS 10×. Caches (the
Rust target and registry, cargo-about, the Windows packaging tools) use the repository's 10 GB
cache allowance, not the storage quota, and are evicted after 7 days unused. The workflow
artifacts count against the Actions storage quota for their 3 days.
