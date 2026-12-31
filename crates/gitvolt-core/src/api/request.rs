//! `Request`: every method the UI can call, as `{"method": …, "params": {…}}`.

use crate::diff::DiffSpec;
use crate::payload::BlobSource;
use crate::settings::{AppSettings, PinSetting, Profile};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

fn default_fork_page() -> u32 {
    1
}
fn default_fork_per_page() -> u32 {
    10
}

/// `Serialize` for the native app's remote tabs, whose requests go to an agent as JSON. Secrets never leave as JSON: the
/// fields holding one are skipped, and a request with one (an account's token, the proxy password, an opener's
/// activation token) is the desktop's alone, never sent.
#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "method", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Request {
    OpenRepo {
        path: String,
    },
    /// A frontend error or notice for the log file.
    LogFrontend {
        level: crate::logging::FrontendLevel,
        message: String,
        stack: Option<String>,
    },
    SetDebugLogging {
        debug: bool,
    },
    /// The log directory, or `null` where there is no file logging (the harness).
    LogsDir,
    /// Plain-text diagnostics for "Copy diagnostics" (secrets scrubbed).
    Diagnostics {
        ui: crate::diagnostics::UiDiagnostics,
    },
    /// Shows the log directory in the file manager.
    OpenLogsFolder,
    /// The graph snapshot. `pin` (the repo's pin setting): `auto` or absent is the default
    /// trunk, `off` no trunk, `ref` that ref.
    /// `rescan`: run status for every worktree instead of reusing the cached counts (tab
    /// activation). The counts are only reused while the repo is watched; an
    /// unwatched repo always re-reads status.
    Graph {
        repo: u32,
        limit: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        pin: Option<PinSetting>,
        #[serde(default)]
        #[ts(optional)]
        rescan: Option<bool>,
        /// The tab's active worktree: laid out as the open one. Absent: the
        /// handle's own (the main worktree).
        #[serde(default)]
        #[ts(optional)]
        active: Option<String>,
        /// A branch preset to apply (`gitvolt_graph::ViewSpec`); absent (All): the plain graph.
        #[serde(default)]
        #[ts(optional)]
        view: Option<gitvolt_graph::ViewSpec>,
        /// The graph version the UI holds (0: none yet). Given, the reply is a
        /// `gitvolt_graph::GraphReply`, only what changed since when the core still has that
        /// version; absent, a plain `GraphPayload`.
        #[serde(default)]
        #[ts(optional)]
        since: Option<u32>,
    },
    // --- branch presets ---
    /// The reveal panel's rows for a collapsed run or a folded merge (`key`, as `expanded` spells
    /// it) under `view`, opening `below` its row or above it: `RevealPayload | null`. Laid out
    /// as `graph` with the same `limit`, `pin` and `active` did, on its cached walk.
    GraphReveal {
        repo: u32,
        limit: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        pin: Option<PinSetting>,
        #[serde(default)]
        #[ts(optional)]
        active: Option<String>,
        view: gitvolt_graph::ViewSpec,
        key: String,
        below: bool,
    },
    /// The settings page's live summary of `view` over the repository's window: `PresetPreview`.
    BranchPresetPreview {
        repo: u32,
        limit: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        pin: Option<PinSetting>,
        view: gitvolt_graph::ViewSpec,
    },
    /// The `expanded` key that would make `sha`, a loaded commit `view` doesn't show as a row, a
    /// row: `string | null`.
    GraphHiddenOwner {
        repo: u32,
        limit: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        pin: Option<PinSetting>,
        #[serde(default)]
        #[ts(optional)]
        active: Option<String>,
        view: gitvolt_graph::ViewSpec,
        sha: String,
    },
    // --- end branch presets ---
    CommandLog,
    /// The request log (the Debug → Requests tab), oldest first.
    RequestLog,
    LaunchRepo,
    /// Takes (and clears) the paths later launches forwarded (the single-instance guard) that
    /// the UI hasn't opened yet: each one is returned once, by whichever call comes first.
    TakeOpenRequests,
    /// The full message of one commit (read-only, via gix): loaded lazily by the graph's
    /// full-message tooltip and the details panel, instead of shipping every body with the graph.
    CommitMessage {
        repo: u32,
        id: String,
    },
    /// The details panel's header: parents, author, committer, co-authors, signed.
    CommitDetails {
        repo: u32,
        id: String,
    },
    /// Every remote's parsed host and path, `origin` first (for forge links).
    Remotes {
        repo: u32,
    },
    /// What the forge's requests read of a repository (`FactsAsk` says what each answers): a remote agent answers the
    /// app's forge, which runs in the app.
    ForgeFacts {
        repo: u32,
        ask: super::FactsAsk,
    },
    /// The changed-file list for a commit, a compare, a worktree diff or WIP.
    FileList {
        repo: u32,
        spec: DiffSpec,
    },
    /// Both sides of one file diff, decoded for the viewer.
    /// `oldPath`: a rename's source path (an image format change reads its old side as an image).
    DiffContents {
        repo: u32,
        path: String,
        old: BlobSource,
        new: BlobSource,
        force: bool,
        #[serde(default)]
        #[ts(optional)]
        old_path: Option<String>,
    },
    /// Both sides of a binary file as hex dumps, each capped at `hex::HEX_CAP` bytes:
    /// `HexDumpPayload`.
    HexDump {
        repo: u32,
        path: String,
        old: BlobSource,
        new: BlobSource,
    },
    /// One side's bytes as they are, an LFS pointer's as its real file's, up to
    /// `MAX_FORCED_BYTES`: the sides `diffContents` marks `raw` (images, PDFs, media). The reply
    /// is the bytes themselves, not JSON (`Reply::Bytes`).
    BlobBytes {
        repo: u32,
        path: String,
        side: BlobSource,
    },
    /// Every file at a commit, sorted bytewise ("View all files"; the palette).
    TreeFiles {
        repo: u32,
        id: String,
    },
    /// The worktree's tracked files, sorted bytewise ("View all files" on the WIP row).
    WorktreeFiles {
        repo: u32,
        worktree: String,
    },
    /// What `path` is in the worktree, a file or a folder, tracked or not, from its metadata
    /// (Ctrl+V's go-to): `PathKind | null`.
    WorktreePathKind {
        repo: u32,
        worktree: String,
        path: String,
    },
    /// A repository a tab shows but hasn't opened (Ctrl+V's go-to, matching a forge URL): the
    /// remotes and checked-out branch of the worktree at `path`, from its config and HEAD; no
    /// handle is kept: `RepoPeek`.
    PeekRepo {
        path: String,
    },
    /// The root of the worktree `path` is in, for a path that's kept rather than shown (a group's repository): `string`.
    /// No handle is kept.
    WorktreeAt {
        path: String,
    },
    /// The commit's signature status, verified through the user's own gpg/ssh config (an
    /// OpenPGP signature by one gpg run) and cached per repository and commit id: a settled
    /// verdict for the process lifetime, an unknown or untrusted key briefly.
    Signature {
        repo: u32,
        id: String,
    },
    /// A cached avatar for an email, or `null` (the UI shows initials).
    /// `repo`: the tab asking. Only the accounts on its remotes' hosts are asked (first by email,
    /// `ForgeHub::avatar`); without `repo`, no forge is. Its forge target, if any, is asked last who
    /// the email's commits belong to (GitHub), then who has the commit author's `name`
    /// (`ForgeHub::author_avatar`). A GitHub noreply address skips Gravatar; one with a user id
    /// gets, last, GitHub's public picture for that id (`AvatarProvider::github_noreply_avatar`).
    Avatar {
        email: String,
        #[serde(default)]
        #[ts(optional)]
        repo: Option<u32>,
        #[serde(default)]
        #[ts(optional)]
        name: Option<String>,
    },
    /// A forge user's or project owner's picture by the `avatarUrl` the forge gave, or `null`:
    /// fetched only from an account's own host or its forge's avatar host (`ForgeHub::avatar_at`),
    /// disk-cached like the others. Off with the forge-avatars setting.
    ForgeAvatarImage {
        url: String,
    },
    /// An image a rendered Markdown body links: `ForgeImage`. Without
    /// `userAllowed`, only from the target project's forge hosts (else `ask`, no request); with it
    /// (the user clicked "Load image from <host>"), from anywhere over https, never with a token.
    ForgeImage {
        repo: u32,
        url: String,
        user_allowed: bool,
    },
    /// A video a rendered Markdown body embeds (GitLab renders `![clip](/uploads/…/clip.webm)` as
    /// a video): `ForgeImage` with a `video/*` type, by `forgeImage`'s rules, up to 100 MB.
    ForgeVideo {
        repo: u32,
        url: String,
        user_allowed: bool,
    },
    /// That video (fetched again), saved in the app's cache (`open_copy`: removed after a week)
    /// and opened with the system's default app, for a format the webview can't play; `null`.
    ForgeOpenVideo {
        repo: u32,
        url: String,
        user_allowed: bool,
    },
    /// Opens an `http(s)` link in the default browser; returns `null`.
    OpenUrl {
        url: String,
    },
    /// The installed font families, for the font pickers: `FontFamily[]`, sorted. Read once per
    /// session on first request (off the UI's path); `refresh` reads the font folders again, so
    /// a font installed meanwhile appears.
    FontFamilies {
        #[serde(default)]
        refresh: bool,
    },
    /// The detected external editors and the file manager, for "Open in…".
    ListOpeners,
    /// `ListOpeners` for one repository: the `custom` entry is listed only when that
    /// repository's effective editor (its own setting, else the profile's) is a Custom command.
    ListOpenersFor {
        repo: u32,
    },
    /// Checks a custom editor command template the way an open would build it (the shell-code
    /// guard, then the program lookup), so the settings can show a refusal inline. Returns `null`
    /// when the template would open, else the error.
    ValidateEditorTemplate {
        template: String,
    },
    /// Opens `path` (relative to `worktree`, one of this repo's worktrees) in the opener `id`d by
    /// `opener` (or `"other"`, the Open With chooser, or `"default-app"`, the file's default
    /// application, which a folder never opens in), at `line` when it supports one. `source` is
    /// the version shown: the working-tree file (`worktree`, or none), or a stored one (`object`,
    /// `atCommit`), which opens as a read-only copy. The file manager shows the
    /// working-tree folder (its nearest existing parent if it's gone). Returns `null`.
    OpenIn {
        repo: u32,
        worktree: String,
        path: String,
        line: Option<u32>,
        opener: String,
        #[serde(default)]
        source: Option<BlobSource>,
        /// A WIP file's stored version, opened (as a copy) when the working-tree file is gone.
        #[serde(default)]
        fallback: Option<BlobSource>,
        /// The token the native app got from the display server for the click (Wayland's
        /// xdg-activation), handed to the app it starts so that comes to the front. Never logged.
        #[serde(default)]
        #[ts(optional, as = "Option<String>")]
        #[serde(skip_serializing)]
        activation: Option<crate::redact::Secret>,
    },
    /// Opens a folder: `path` (relative to `worktree`, one of this repo's worktrees; absent for
    /// the worktree itself, a submodule's path for its checkout) in the opener `id`d by `opener`,
    /// the file manager or an editor whose `OpenerPayload::folders` is set. Returns `null`.
    OpenFolder {
        repo: u32,
        worktree: String,
        #[serde(default)]
        path: Option<String>,
        opener: String,
        /// The activation token, as `OpenIn`'s.
        #[serde(default)]
        #[ts(optional, as = "Option<String>")]
        #[serde(skip_serializing)]
        activation: Option<crate::redact::Secret>,
    },
    /// App settings, the active profile and the profile list: `StatePayload`.
    LoadState,
    /// Replaces the app settings (written debounced); returns `null`.
    SaveSettings {
        settings: AppSettings,
    },
    /// Replaces one existing profile (written debounced); returns `null`.
    SaveProfile {
        profile: Box<Profile>,
    },
    /// A new, empty profile: `ProfileMeta`.
    CreateProfile {
        name: String,
        color: String,
    },
    /// Makes `id` the active profile: the new `StatePayload`.
    SwitchProfile {
        id: String,
    },
    /// Deletes an inactive profile: the remaining `ProfileMeta[]`.
    DeleteProfile {
        id: String,
    },
    /// The user's answer to a credential prompt (`authWaiting`); `null` cancels it. Returns `null`.
    AuthAnswer {
        #[ts(type = "number")]
        prompt: u64,
        answer: Option<String>,
    },
    /// "Use SSH for <remote> instead" on a credential prompt that offers it (`authWaiting.ssh`):
    /// cancels the prompt, and its op ends as Cancelled with `ErrorDetail::UseSsh`. Returns `null`.
    AuthUseSsh {
        #[ts(type = "number")]
        prompt: u64,
    },
    /// Cancels a running network operation; unknown ids are ignored. Returns `null`.
    CancelOp {
        #[ts(type = "number")]
        op: u64,
    },
    /// `git fetch --all`: `FetchOutcome`. `background` = GitVolt-started (never prompts).
    Fetch {
        repo: u32,
        background: bool,
        #[serde(default)]
        #[ts(optional)]
        remote: Option<String>,
        /// With `remote`: only that MR/PR's head (`refs/merge-requests/<n>/head`,
        /// `refs/pull/<n>/head`), into `refs/gitvolt/compare/<remote>/mr/<n>` or `…/pr/<n>`, so its
        /// commits are in the graph (the MR view's Compare), and stay through a pruning fetch.
        #[serde(default)]
        #[ts(optional)]
        mr_head: Option<crate::forge::MrHead>,
    },
    /// Deletes the MR/PR heads Compare fetched (`refs/gitvolt/compare/*`) once that Compare ends,
    /// so their commits leave the graph: `null`. Not an op, not journaled; `refsUpdated` when one went.
    DropCompareRefs {
        repo: u32,
    },
    /// `git remote add <name> <url>`: `WriteResult<null>`. Not journaled.
    AddRemote {
        repo: u32,
        worktree: String,
        name: String,
        url: String,
    },
    /// `git remote remove <name>` (the Remote panel's right-click): `WriteResult<null>`. Journaled:
    /// Undo puts its config, its remote-tracking refs and the upstreams it took back.
    RemoveRemote {
        repo: u32,
        worktree: String,
        name: String,
    },
    /// `git remote set-url` to the SSH URL a credential prompt offered (`ErrorDetail::UseSsh`):
    /// `WriteResult<null>`. Not journaled; `switchRemoteBack` restores the URL it replaced.
    SwitchRemoteToSsh {
        repo: u32,
        worktree: String,
        remote: String,
        url: String,
    },
    /// Points `remote` back at the HTTPS URL `switchRemoteToSsh` replaced this session, while it
    /// still has that SSH URL: `WriteResult<null>`.
    SwitchRemoteBack {
        repo: u32,
        worktree: String,
        remote: String,
    },
    /// `git submodule status --recursive` in `worktree`: `SubmoduleInfo[]`.
    Submodules {
        repo: u32,
        worktree: String,
    },
    /// `git submodule update --init --recursive`, of the submodule at `path` only when given:
    /// `WriteResult<SubmoduleOutcome>`. A network command, as a push; not journaled.
    SubmoduleUpdate {
        repo: u32,
        worktree: String,
        #[serde(default)]
        #[ts(optional)]
        path: Option<String>,
        /// Leave commits on no branch behind: a failure with `SubmoduleOrphans` asked.
        #[serde(default)]
        #[ts(optional)]
        confirm: Option<bool>,
    },
    /// `git submodule sync --recursive`: `WriteResult<SubmoduleOutcome>`. Not journaled.
    SubmoduleSync {
        repo: u32,
        worktree: String,
    },
    /// `git submodule add [-b <branch>] -- <url> [<path>]` (the sidebar's Submodules +):
    /// `WriteResult<SubmoduleOutcome>`. A network command, under the write lock; not journaled.
    SubmoduleAdd {
        repo: u32,
        worktree: String,
        url: String,
        #[serde(default)]
        #[ts(optional)]
        path: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        branch: Option<String>,
    },
    /// `git rm -- <path>` of the submodule at `path`: its checkout, gitlink and `.gitmodules`
    /// entry, staged. `WriteResult<SubmoduleOutcome>`. Not journaled.
    SubmoduleRemove {
        repo: u32,
        worktree: String,
        path: String,
    },
    /// Clones `url` into the absolute `dest` and opens it: `RepoSummary`.
    Clone {
        url: String,
        dest: String,
    },
    /// Every remote with its redacted URL, and the main worktree of a linked one: `RepoInfoPayload`.
    RepoInfo {
        repo: u32,
    },
    /// Branches, remotes, worktrees, stashes, tags and submodules: `SidebarPayload`.
    Sidebar {
        repo: u32,
    },
    /// When a remote-tracking ref was last pushed (or else last fetched): `LastPushPayload | null`.
    LastPush {
        repo: u32,
        remote_ref: String,
    },
    /// GitVolt's and git's versions: `AppInfoPayload`.
    AppInfo,
    /// The system folder picker, starting in `start`: the picked folder, or `null` (cancelled,
    /// or no picker on this desktop: the UI falls back to a typed path).
    PickFolder {
        start: Option<String>,
    },
    /// Settings export: asks the folder picker (starting at the profile's repos folder), then
    /// writes `contents` to `<dir>/<suggestedName>` without overwriting. The written path, or
    /// `null` when nothing was picked. Not a repository write.
    SaveExport {
        suggested_name: String,
        contents: String,
    },
    /// The repositories in `root` (absolute), two levels deep, newest first: `ScannedRepo[]`.
    /// Cached per root; `refresh` rescans.
    ScanRepos {
        root: String,
        refresh: bool,
    },
    /// `ScanRepos` over several folders in parallel, merged and de-duplicated by path:
    /// `ScannedRepo[]`. Each folder is cached on its own; a folder that fails to scan is skipped.
    ScanFolders {
        roots: Vec<String>,
        refresh: bool,
    },
    /// The changes not committed yet in the repository at `path` (its root), which needn't be open: `WipCounts`. It waits
    /// its turn among the `git status` running.
    WipCounts {
        path: String,
    },
    /// `~/repos` when it exists, else `null`.
    SuggestReposFolder,
    /// A folder's subfolders, one level, those holding a repository marked: `FolderListing`. `~` (or nothing) is the
    /// home folder. The remote form's folder browser, on the remote agent's machine, which has no folder dialog.
    ListFolders {
        path: String,
    },
    /// Starts the file watcher for this repo (the active tab's); idempotent. `null`.
    WatchRepo {
        repo: u32,
    },
    /// Stops this repo's watcher; `null`.
    UnwatchRepo {
        repo: u32,
    },
    /// Stops every watcher (the UI's startup reset: none survive a reload); `null`.
    UnwatchAll,
    /// The window got the focus back: this repo's watcher checks the refs, HEADs and ignore rules
    /// (and the shown worktree's index) against what it last saw, and reports what an event was
    /// missed for as a `repoChanged`. File stats and small reads; git runs only for what moved. `null`
    /// once done, at once for a repo not watched.
    RecheckRepo {
        repo: u32,
    },
    /// Tab `holder` shows repository `repo` (and no other); `null`. A handle no tab holds goes
    /// (`repo_holds.rs`).
    HoldRepo {
        holder: String,
        repo: u32,
    },
    /// Tab `holder` closed: the last tab holding its repository lets go of it; `null`.
    ReleaseRepo {
        holder: String,
    },
    /// Every tab lets go (the UI's startup reset: a reload's tabs hold theirs again); `null`.
    ReleaseAll,
    /// The action queue: `QueueStatePayload`.
    QueueState {
        repo: u32,
    },
    /// A queued item's ×: `true` if it was still queued.
    QueueRemove {
        repo: u32,
        #[ts(type = "number")]
        id: u64,
    },
    /// Run the "not run" items after a stop, each re-resolving.
    QueueResume {
        repo: u32,
    },
    /// Drop the "not run" items.
    QueueClear {
        repo: u32,
    },
    /// Find: the loaded window's commits whose message contains `query`
    /// (case-insensitive), or, for 4+ hex characters, whose id starts with it: `string[]`.
    FindText {
        repo: u32,
        query: String,
    },
    /// The loaded window's commits that touched a path containing `query` (case-insensitive;
    /// `[]` under 2 characters). The first call per window builds the path index: `string[]`.
    FindPaths {
        repo: u32,
        query: String,
    },
    /// Whether `sha` is in the first 10,000 commits, and the window that would include it:
    /// `LocateResult`, with its full `id` (a short hash resolves; one that several commits start
    /// with is `ambiguous`). Not a commit: `notFound`.
    LocateCommit {
        repo: u32,
        sha: String,
    },
    /// "Search older history": commits outside the window whose message or paths match `query`,
    /// newest first: `HistoryHit[]`.
    SearchHistory {
        repo: u32,
        query: String,
    },
    // --- Undo / redo ---
    /// Undo the newest journal entry, `entry` being the one the toolbar showed:
    /// `WriteResult<UndoOutcome>`. `confirm`: "Undo anyway", each moved ref as the prompt showed it.
    Undo {
        repo: u32,
        worktree: String,
        #[ts(type = "number")]
        entry: u64,
        #[serde(default)]
        #[ts(optional, type = "Record<string, string | null>")]
        confirm: Option<std::collections::BTreeMap<String, Option<String>>>,
        /// The clean-restore warning was confirmed.
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
        /// "Apply without restoring what was staged?" was confirmed (a stash's undo applies it).
        #[serde(default)]
        #[ts(optional)]
        without_index: Option<bool>,
        /// "Undo the stopped cherry-pick?" was confirmed (`ErrorDetail::UndoStoppedPick`): the
        /// stopped "without committing" pick's changes are discarded.
        #[serde(default)]
        #[ts(optional)]
        confirm_discard: Option<bool>,
    },
    Redo {
        repo: u32,
        worktree: String,
        #[ts(type = "number")]
        entry: u64,
        /// The clean-restore warning was confirmed.
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
        /// "Apply without restoring what was staged?" was confirmed (a pop's redo applies it).
        #[serde(default)]
        #[ts(optional)]
        without_index: Option<bool>,
    },
    // --- the Undo dropdown ---
    /// Undo `entry` from the Undo dropdown (`JournalState.history`): the newest is Undo itself;
    /// an older one only when it's independent of every later entry, as its own new entry, with
    /// no Redo: `WriteResult<UndoOutcome>`. Refused, with nothing changed, when anything it
    /// changed has changed since.
    UndoEntry {
        repo: u32,
        worktree: String,
        #[ts(type = "number")]
        entry: u64,
        /// The clean-restore warning was confirmed.
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
    },
    /// The Undo dropdown's rows, newest first: `HistoryRow[]` (each older one's dependency check
    /// runs here, when the dropdown opens, never with every `JournalState`).
    JournalHistory {
        repo: u32,
        worktree: String,
    },
    /// What Undo/Redo and the banners show for a worktree.
    JournalState {
        repo: u32,
        worktree: String,
    },
    // --- Autostash banners ---
    /// A banner's Apply, or a recovery banner's Restore: `WriteResult<null>`.
    /// `withoutIndex`: after "Apply without restoring what was staged?".
    ApplyKeptStash {
        repo: u32,
        worktree: String,
        #[ts(type = "number")]
        entry: u64,
        #[serde(default)]
        #[ts(optional)]
        without_index: Option<bool>,
        /// A recovery Restore's clean-restore warning was confirmed.
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
    },
    /// A banner's × (the stash stays), or its Drop stash: `JournalState`.
    DismissBanner {
        repo: u32,
        worktree: String,
        #[ts(type = "number")]
        entry: u64,
        #[serde(default)]
        #[ts(optional)]
        drop_stash: Option<bool>,
    },
    // --- The pause ---
    /// A worktree's paused merge or rebase ended outside GitVolt: settles it (its
    /// journal entry, its autostash). `WriteResult<null>`; nothing happens when none is over.
    SettlePaused {
        repo: u32,
        worktree: String,
    },
    // --- conflicted files ---
    /// A conflicted file for the merge tool (read): `ConflictFilePayload`, or
    /// `null` when the path isn't conflicted.
    ConflictFile {
        repo: u32,
        worktree: String,
        path: String,
    },
    /// Resolve a conflicted file: `WriteResult<null>`. `base`: the hash
    /// `conflictFile` reported (a `Text` save is `Stale` if the file changed since).
    /// `confirmMarkers`: Mark resolved although conflict markers remain. `confirmDiscard`: take a
    /// side over the user's edits to the file.
    ResolveFile {
        repo: u32,
        worktree: String,
        path: String,
        resolution: crate::write::conflict::Resolution,
        #[serde(default)]
        #[ts(optional)]
        base: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        confirm_markers: Option<bool>,
        #[serde(default)]
        #[ts(optional)]
        confirm_discard: Option<bool>,
    },
    /// Marks the conflicted files among `paths` resolved, each as it is (`git add`), at once: a
    /// folder's Mark resolved. Fails `MarkersRemainIn` for the files that still have conflict
    /// markers, unless `confirmMarkers`; nothing is staged then.
    MarkResolved {
        repo: u32,
        worktree: String,
        paths: Vec<String>,
        #[serde(default)]
        #[ts(optional)]
        confirm_markers: Option<bool>,
    },
    /// A test-only write: tests and the harness only; the app doesn't know it.
    #[cfg(any(test, feature = "testing"))]
    TestWrite {
        repo: u32,
        worktree: String,
        #[serde(default)]
        expect: crate::write::types::Expect,
        intent: crate::write::test_intents::TestIntent,
    },
    /// Remove stale lock: unlinks `path` (a worktree's `index.lock`) only if its
    /// mtime is still `mtime_ms`, the one the error saw.
    RemoveIndexLock {
        repo: u32,
        path: String,
        #[ts(type = "number")]
        mtime_ms: i64,
        /// The lock's inode and device when the error saw it.
        #[ts(type = "number")]
        ino: u64,
        #[ts(type = "number")]
        dev: u64,
    },
    // --- save a working file: journaled, renamed ---
    /// `WriteResult<SaveOutcome>`; `Stale` when the file's bytes no longer hash to `base`.
    WriteWorktreeFile {
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        base: String,
    },
    /// A review comment's suggestion applied to the working copy: `text` is the
    /// file with the suggested lines in. A save under its own Undo entry ("apply the suggestion
    /// to …"), never merged with a save: `WriteResult<SaveOutcome>`, `Stale` as a save's.
    /// `expect`: HEAD as the UI saw it, at the MR's head; moved since, it's refused.
    ApplySuggestion {
        repo: u32,
        worktree: String,
        path: String,
        text: String,
        base: String,
        expect: crate::write::types::Expect,
    },
    /// A new, empty file at `path` (folders made as needed): `WriteResult<SaveOutcome>`. Refused
    /// when it exists or isn't plainly inside the worktree. Journaled: Undo removes it.
    CreateWorktreeFile {
        repo: u32,
        worktree: String,
        path: String,
    },
    // --- stage and unstage ---
    /// Stage `paths` (`git add -A`): `WriteResult<null>`. An immediate write, not
    /// journaled; the staging undo log records it.
    Stage {
        repo: u32,
        worktree: String,
        paths: Vec<String>,
    },
    /// Unstage `paths`; `oldPaths`: a rename's sources, unstaged with it.
    Unstage {
        repo: u32,
        worktree: String,
        paths: Vec<String>,
        #[serde(default)]
        #[ts(optional)]
        old_paths: Option<Vec<String>>,
    },
    StageAll {
        repo: u32,
        worktree: String,
    },
    UnstageAll {
        repo: u32,
        worktree: String,
    },
    // --- the staging undo log ---
    /// Undo the worktree's newest staging step: `WriteResult<null>`. `Stale` when the index changed
    /// outside staging (the log is then cleared).
    StagingUndo {
        repo: u32,
        worktree: String,
    },
    StagingRedo {
        repo: u32,
        worktree: String,
    },
    /// The staging buttons' state when the WIP panel opens (read): `StagingUndoState`.
    StagingState {
        repo: u32,
        worktree: String,
    },
    // --- commit ---
    /// Commit (or amend) what's staged, or with `stageAll` everything: `WriteResult<CommitOutcome>`.
    /// A queued write; hooks and signing are git's.
    Commit {
        repo: u32,
        worktree: String,
        summary: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        amend: bool,
        #[serde(default)]
        stage_all: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// `git commit --amend --only -F -` with `message`: `WriteResult<CommitOutcome>`.
    EditHeadMessage {
        repo: u32,
        worktree: String,
        message: String,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// The HEAD pencil's force-push note (read): the upstream's short name when HEAD is on it, else `null`.
    HeadOnUpstream {
        repo: u32,
        worktree: String,
    },
    // --- branches ---
    /// Create branch here / the toolbar Branch: `WriteResult<null>`.
    CreateBranch {
        repo: u32,
        worktree: String,
        name: String,
        start: String,
        #[serde(default)]
        #[ts(optional)]
        start_ref: Option<String>,
        checkout: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
    },
    /// Rename: `git branch -m`. `WriteResult<null>`.
    RenameBranch {
        repo: u32,
        worktree: String,
        from: String,
        to: String,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// Set upstream; `upstream: null` unsets it. Not journaled: `WriteResult<null>`.
    SetUpstream {
        repo: u32,
        worktree: String,
        branch: String,
        upstream: Option<crate::write::branch::UpstreamTarget>,
    },
    // --- worktrees ---
    /// Create worktree: `WriteResult<WorktreeAdded>`. Not journaled.
    WorktreeAdd {
        repo: u32,
        worktree: String,
        path: String,
        branch: crate::write::worktree::WorktreeBranch,
    },
    /// Remove: `WriteResult<WorktreeRemoveOutcome>`. Runs in the main worktree.
    WorktreeRemove {
        repo: u32,
        worktree: String,
        path: String,
        #[serde(default)]
        force: bool,
    },
    /// The create dialog's default folder, a read: `string`.
    SuggestWorktreePath {
        repo: u32,
        branch: String,
    },
    // --- delete ---
    /// `Delete | Local | Remote | Both |`: `WriteResult<DeleteOutcome>`.
    DeleteBranch {
        repo: u32,
        worktree: String,
        branch: String,
        local: bool,
        remote: Option<crate::write::branch_delete::RemoteBranchRef>,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// A bulk delete's dialog: each branch deletable, unmerged or skipped with why: `BulkDeletePlan`.
    BranchDeletePlan {
        repo: u32,
        worktree: String,
        locals: Vec<String>,
        remotes: Vec<crate::write::branch_delete::bulk::RemoteBranchName>,
    },
    /// Delete several branches at once (the sidebar's selection or folder): `WriteResult<BulkDeleteOutcome>`.
    /// `unmerged`: the dialog's "Also delete N unmerged branches".
    DeleteBranches {
        repo: u32,
        worktree: String,
        locals: Vec<crate::write::branch_delete::bulk::LocalBranchRef>,
        remotes: Vec<crate::write::branch_delete::RemoteBranchRef>,
        #[serde(default)]
        unmerged: bool,
    },
    // --- integrate ---
    /// Merge `target` into HEAD's branch, or rebase HEAD's branch onto it:
    /// `WriteResult<IntegrateOutcome>`. `updateRefs`: the stacked-branches checkbox (absent: git's
    /// own `rebase.updateRefs`).
    Integrate {
        repo: u32,
        worktree: String,
        kind: crate::write::integrate::IntegrateKind,
        target: String,
        #[serde(default)]
        #[ts(optional)]
        update_refs: Option<bool>,
        /// Merge only: pass `--ff-only` (the UI labelled the row a fast-forward), whatever `merge.ff` says.
        #[serde(default)]
        #[ts(optional)]
        ff_only: Option<bool>,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    /// The commit panel's Continue, Skip, Abort for a rebase: `WriteResult<IntegrateOutcome>`.
    /// `message`: what Continue commits the stopped pick with; absent, git's own.
    RebaseControl {
        repo: u32,
        worktree: String,
        action: crate::write::rebase::RebaseAction,
        #[serde(default)]
        #[ts(optional)]
        message: Option<String>,
    },
    /// The same for a cherry-pick or revert in progress: `WriteResult<PickOutcome>`.
    PickControl {
        repo: u32,
        worktree: String,
        action: crate::write::rebase::RebaseAction,
        #[serde(default)]
        #[ts(optional)]
        message: Option<String>,
    },
    // --- cherry-pick and revert ---
    /// Cherry-pick `oids` onto HEAD's branch, oldest first: `WriteResult<SequenceOutcome>`.
    /// `oids`: newest first, as the graph lists them. `noCommit`: "without committing".
    CherryPick {
        repo: u32,
        worktree: String,
        oids: Vec<String>,
        #[serde(default)]
        #[ts(as = "Option<bool>", optional)]
        no_commit: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    /// Revert `oids` on HEAD's branch, newest first, the same way.
    Revert {
        repo: u32,
        worktree: String,
        oids: Vec<String>,
        #[serde(default)]
        #[ts(as = "Option<bool>", optional)]
        no_commit: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    /// Who a commit here is made as (read): `CommitIdentity`, or `null` when git
    /// has none (it would refuse the commit).
    CommitIdentity {
        repo: u32,
        worktree: String,
    },
    /// Settings › Git identity (read): `GitIdentityInfo`. Without a repository and worktree, the
    /// global and profile config only.
    GitIdentity {
        repo: Option<u32>,
        worktree: Option<String>,
    },
    /// Settings › Network (read): `NetworkStatus`, git's own config read as `gitIdentity` does.
    NetworkStatus {
        repo: Option<u32>,
        worktree: Option<String>,
    },
    /// The active profile's manual proxy password into the token store; `null` deletes it.
    /// Returns where it went (`TokenStorage`), or `null`.
    SetProxyPassword {
        #[ts(type = "string | null")]
        #[serde(skip_serializing)]
        password: Option<crate::redact::Secret>,
    },
    // --- integrate ---
    /// What a merge or rebase of `target` would do (read): relation, predicted
    /// conflicts, stacked branches.
    IntegratePreview {
        repo: u32,
        worktree: String,
        kind: crate::write::integrate::IntegrateKind,
        target: String,
    },
    /// The interactive rebase editor's plan (read): `RebasePlanPayload`.
    RebasePlan {
        repo: u32,
        worktree: String,
        branch: String,
        base: String,
    },
    /// Conflict prediction for the editor's plan (read): `Prediction`.
    PredictRebase {
        repo: u32,
        worktree: String,
        base: String,
        rows: Vec<crate::write::irebase::types::RebaseRow>,
    },
    /// The interactive rebase editor's Start: `WriteResult<IntegrateOutcome>`. `rows`
    /// newest first; `expect`: full ref → oid of every branch involved and of the base's ref.
    /// `updateRefs`: the stacked-branches checkbox; `false` leaves every existing branch a chip
    /// would move where it is (absent: the chips as sent).
    InteractiveRebase {
        repo: u32,
        worktree: String,
        branch: String,
        base: String,
        #[serde(default)]
        expect: std::collections::BTreeMap<String, String>,
        rows: Vec<crate::write::irebase::types::RebaseRow>,
        #[serde(default)]
        chips: Vec<crate::write::irebase::types::ChipPlan>,
        #[serde(default)]
        #[ts(optional)]
        update_refs: Option<bool>,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    /// "Edit message" on an older commit of the current branch: `WriteResult<IntegrateOutcome>`.
    /// `updateRefs`: the stacked-branches checkbox; `false` leaves the branches stacked above it
    /// where they are (absent: they move along).
    RewordCommit {
        repo: u32,
        worktree: String,
        oid: String,
        message: String,
        #[serde(default)]
        #[ts(optional)]
        update_refs: Option<bool>,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    /// "Fast-forward Y to X": `WriteResult<IntegrateOutcome>`.
    FastForward {
        repo: u32,
        worktree: String,
        branch: String,
        to: String,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// The commit panel's Abort merge: `WriteResult<IntegrateOutcome>`.
    MergeAbort {
        repo: u32,
        worktree: String,
    },
    // --- hunks and lines ---
    /// A WIP file's hunks from git, with the blobs they came from (read-only): `HunksPayload`.
    WipHunks {
        repo: u32,
        worktree: String,
        path: String,
        staged: bool,
    },
    /// Stage (or, `staged`, unstage) hunks or lines of one file: `WriteResult<null>`. `Stale` when
    /// `base` is no longer the file's.
    StagePatch {
        repo: u32,
        worktree: String,
        path: String,
        staged: bool,
        selection: crate::write::patch::StageSelection,
        base: crate::hunks::WipBase,
    },
    /// How many changed lines `selection` would stage (or unstage) and discard, after the
    /// no-newline tie, for the line bar's label (read-only): `SelectionLines`.
    SelectionLines {
        repo: u32,
        worktree: String,
        path: String,
        staged: bool,
        selection: crate::write::patch::StageSelection,
    },
    // --- discards ---
    /// Discard files, hunks or lines, every unstaged change, or everything: `WriteResult<null>`,
    /// journaled with `before` and `after` snapshots, so Undo and Redo restore them.
    Discard {
        repo: u32,
        worktree: String,
        scope: crate::write::discard::DiscardScope,
    },
    // --- push ---
    /// Push `branch`: `WriteResult<PushOutcome>`. `target` + `setUpstream`: the
    /// no-upstream dialog. `lease`: a confirmed force-with-lease.
    Push {
        repo: u32,
        worktree: String,
        branch: String,
        #[serde(default)]
        #[ts(optional)]
        target: Option<crate::write::sync::PushTarget>,
        #[serde(default)]
        #[ts(optional)]
        set_upstream: Option<bool>,
        #[serde(default)]
        #[ts(optional)]
        lease: Option<crate::write::sync::Lease>,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    // --- pull ---
    /// Pull: `WriteResult<PullOutcome>`. `branch`: the Sync row on a branch that
    /// isn't checked out (ff-only).
    Pull {
        repo: u32,
        worktree: String,
        #[serde(default)]
        #[ts(optional)]
        branch: Option<String>,
        mode: crate::write::sync::PullMode,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        confirm: crate::write::types::Confirm,
    },
    // --- checkout ---
    /// Checkout: `WriteResult<CheckoutOutcome>`.
    Checkout {
        repo: u32,
        worktree: String,
        target: crate::write::checkout::CheckoutTarget,
        #[serde(default)]
        #[ts(optional)]
        on_diverged: Option<crate::write::checkout::OnDiverged>,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        #[ts(optional)]
        confirm_autostash: Option<bool>,
    },
    // --- stashes ---
    /// The toolbar Stash, the WIP header's and the WIP row menu's:
    /// `WriteResult<StashPushOutcome>`. `message`: the whole WIP draft ("" for the default).
    /// `paths`: a WIP file's or folder's Stash, of those only (a staged rename's both sides),
    /// named from them when `message` is "". `part`: only their staged or unstaged changes, the
    /// list's the Stash was started from (with `paths` only).
    StashPush {
        repo: u32,
        worktree: String,
        message: String,
        #[serde(default)]
        #[ts(optional)]
        paths: Option<Vec<String>>,
        #[serde(default)]
        #[ts(optional)]
        part: Option<crate::write::stash::StashPart>,
        /// Add to stash: the latest stash's oid as shown (with `paths` and `part`). The part joins
        /// it, which keeps its message and its place; refused once it's no longer the latest.
        #[serde(default)]
        #[ts(optional)]
        into: Option<String>,
    },
    /// Apply, or Pop: `WriteResult<StashApplyOutcome>`. `withoutIndex`: after "Apply
    /// without restoring what was staged?". A gone `oid` is `NotFound` "That stash is gone".
    StashApply {
        repo: u32,
        worktree: String,
        oid: String,
        pop: bool,
        #[serde(default)]
        #[ts(optional)]
        without_index: Option<bool>,
    },
    /// Delete: `WriteResult<null>`.
    StashDrop {
        repo: u32,
        worktree: String,
        oid: String,
    },
    // --- reset ---
    /// `Reset X to this commit | Soft | Mixed | Hard |`: `WriteResult<null>`.
    /// A hard reset over changes fails `DirtyWorktree` with `ResetDiscards` until it's sent
    /// again with `discard` (the "discard changes to N files?" was confirmed).
    Reset {
        repo: u32,
        worktree: String,
        to: String,
        mode: crate::write::reset::ResetMode,
        #[serde(default)]
        expect: crate::write::types::Expect,
        #[serde(default)]
        #[ts(optional)]
        discard: Option<bool>,
    },
    // --- File History and Blame ---
    /// One page of `path`'s history, newest first (read): `FileHistoryPage`. `rev`: where the
    /// walk starts (absent: the worktree's HEAD); `skip`: the rows already loaded; `limit`: the
    /// page size (the UI's is 200, at most 1000).
    FileHistory {
        repo: u32,
        worktree: String,
        path: String,
        #[serde(default)]
        #[ts(optional)]
        rev: Option<String>,
        #[serde(default)]
        skip: u32,
        limit: u32,
    },
    /// A File History closed: its walk (`fileHistory`'s pages) stops. The same arguments as its
    /// pages; `null`.
    FileHistoryClose {
        repo: u32,
        worktree: String,
        path: String,
        #[serde(default)]
        #[ts(optional)]
        rev: Option<String>,
    },
    /// `path` at `rev`, line by line (read): `BlamePayload`.
    Blame {
        repo: u32,
        worktree: String,
        rev: String,
        path: String,
    },
    // --- restore a file from a commit ---
    /// `git restore --source=<sha> --worktree -- <path>`, or a path `sha` lacks deleted: unstaged,
    /// the index untouched, journaled with before/after snapshots (`WriteResult<null>`). Over the
    /// file's own changes it fails `DirtyWorktree` with `RestoreOverChanges` until sent with `confirm`.
    RestoreFile {
        repo: u32,
        worktree: String,
        sha: String,
        path: String,
        #[serde(default)]
        #[ts(optional)]
        confirm: Option<bool>,
    },
    // --- Git LFS ---
    /// Whether the repository uses LFS, git-lfs's version, whether it's set up here and the top
    /// `.gitattributes`' LFS patterns (read): `LfsStatusPayload`. git-lfs's version is read once
    /// per session; `recheck` reads it again (git-lfs installed meanwhile, an LFS op failed).
    LfsStatus {
        repo: u32,
        #[serde(default)]
        #[ts(optional)]
        recheck: Option<bool>,
    },
    /// Which of `paths` LFS stores, by `worktree`'s attributes (read): `string[]`.
    LfsTracked {
        repo: u32,
        worktree: String,
        paths: Vec<String>,
    },
    /// `git lfs fetch`: `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsFetch {
        repo: u32,
        worktree: String,
    },
    /// `git lfs fetch`, then `git lfs checkout` (skipped, `notSetUp`, without `git lfs install`):
    /// `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsPull {
        repo: u32,
        worktree: String,
    },
    /// One file's LFS objects at `refs` (commit ids; none: HEAD's), its path escaped as a git-lfs
    /// pattern (a comma is refused), then its checkout if the working tree has it as a pointer.
    /// `oids`: the objects the diff lacks; the outcome lists those still missing.
    /// `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsDownload {
        repo: u32,
        worktree: String,
        path: String,
        refs: Vec<String>,
        oids: Vec<String>,
    },
    /// `git lfs track <pattern>` (`*.<ext>` only): `.gitattributes` edited, journaled
    /// (`WriteResult<null>`).
    LfsTrack {
        repo: u32,
        worktree: String,
        pattern: String,
    },
    /// `git lfs untrack <pattern>`: as `LfsTrack`.
    LfsUntrack {
        repo: u32,
        worktree: String,
        pattern: String,
    },
    // --- end Git LFS ---
    // --- tags ---
    /// Create tag here: lightweight, or annotated with `message`: `WriteResult<null>`.
    CreateTag {
        repo: u32,
        worktree: String,
        name: String,
        target: String,
        #[serde(default)]
        #[ts(optional)]
        message: Option<String>,
    },
    /// `Delete | Local | Remote | Both |` on a tag: `WriteResult<null>`.
    DeleteTag {
        repo: u32,
        worktree: String,
        name: String,
        #[serde(default)]
        local: bool,
        #[serde(default)]
        #[ts(optional)]
        remote: Option<String>,
    },
    /// Push one tag, or every tag (`tag` absent), to `remote`: `WriteResult<TagPushOutcome>`.
    PushTags {
        repo: u32,
        worktree: String,
        remote: String,
        #[serde(default)]
        #[ts(optional)]
        tag: Option<String>,
    },
    // --- Git flow ---
    /// Set git flow up (`gitflow.*` in the repository's config; the development branch at the
    /// production one if it's missing): `WriteResult<null>`.
    GitflowInit {
        repo: u32,
        worktree: String,
        config: crate::write::gitflow::GitflowConfig,
    },
    /// Finish a feature, release or hotfix branch: `WriteResult<GitflowFinishOutcome>`.
    /// `tagMessage`: a release's or hotfix's tag is annotated with it (absent: lightweight).
    GitflowFinish {
        repo: u32,
        worktree: String,
        branch: String,
        /// A release's or hotfix's tag name (absent: the version tag prefix and the version).
        #[serde(default)]
        #[ts(optional)]
        tag: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        tag_message: Option<String>,
        /// Keep the branch once it's merged.
        #[serde(default)]
        keep: bool,
        #[serde(default)]
        expect: crate::write::types::Expect,
    },
    /// The tag an earlier finish of release or hotfix `branch` put on production, which Finish
    /// keeps (no git process): `string | null`; null when git flow isn't set up.
    GitflowFinishedTag {
        repo: u32,
        branch: String,
    },
    // --- end Git flow ---
    /// The active profile's forge accounts, with what their last requests said (no network):
    /// `ForgeAccountView[]`. Empty when this build has no forges.
    ForgeAccounts,
    /// Checks `token` against `host` (its user, its write scope, GitLab's version) and keeps it in
    /// the token store: `ForgeAccountView`. With `account`, replaces that account's
    /// token; without it, replaces the same user's account or adds another user's on the host.
    AddForgeAccount {
        host: String,
        kind: crate::forge::ForgeKind,
        #[ts(type = "string")]
        #[serde(skip_serializing)]
        token: crate::redact::Secret,
        /// The account to replace (`ForgeAccount.id`); `None` adds or matches by user.
        #[serde(default)]
        account: Option<String>,
    },
    /// Removes the named account and deletes its token; without `account`, the host's first: `null`.
    RemoveForgeAccount {
        host: String,
        #[serde(default)]
        account: Option<String>,
    },
    /// The forge's prefilled "new token" page for `host`: a URL for `openUrl`.
    ForgeTokenPage {
        host: String,
        kind: crate::forge::ForgeKind,
        #[serde(default)]
        classic: bool,
    },
    /// The forge `host` runs (`HostKind`): by its name, else asked without a token
    /// (`ForgeConnector::detect_host`); `generic` when neither says.
    DetectForge {
        host: String,
    },
    /// Every remote with its forge project, and the remote MRs/PRs target:
    /// `RepoProjects`. `refresh` asks the forges again (conditional requests).
    ForgeRepoProjects {
        repo: u32,
        refresh: bool,
    },
    /// The project settings of `remote`'s project (squash, merge methods, delete source branch):
    /// `ForgeProjectSettings`.
    ForgeProjectSettings {
        repo: u32,
        remote: String,
    },
    /// One page of `remote`'s project's forks, newest first: `ForkPage`.
    ForgeForks {
        repo: u32,
        remote: String,
        #[serde(default = "default_fork_page")]
        page: u32,
        #[serde(default = "default_fork_per_page")]
        per_page: u32,
    },
    /// The repository's open MRs/PRs for the sidebar section: `MrList`.
    ForgeMrList {
        repo: u32,
        filter: crate::forge::MrFilter,
    },
    /// The badges: `refs` are the local branches' upstreams, newest first: `BranchMrs`.
    ForgeBranchMrs {
        repo: u32,
        refs: Vec<String>,
    },
    /// The graph's Pipeline status column: the pipelines of `shas`, commits on screen that the forge has:
    /// `CommitPipelines`. Only those `ask` lets through may cost a request.
    ForgeCommitPipelines {
        repo: u32,
        shas: Vec<String>,
        ask: crate::forge::PipelineAsk,
    },
    /// The list and badges the last session left (`ForgeHub::cached_mrs`): no request.
    ForgeCachedMrs {
        repo: u32,
        refs: Vec<String>,
        filter: crate::forge::MrFilter,
    },
    /// One MR/PR's detail (the MR/PR view): `Fresh<ForgeMrDetail>`.
    ForgeMrDetail {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// A hover card's detail, lighter than `ForgeMrDetail` (`ForgeProvider::mr_card`): no
    /// subscription, the list's pipeline when it has one. `Fresh<ForgeMrDetail>`.
    ForgeMrCard {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// A refresh: the target's provider forgets what it kept a moment ago, so the reads that
    /// follow ask the forge (`ForgeHub::expire_fresh`). Sends nothing itself.
    ForgeRefresh {
        repo: u32,
    },
    /// Its discussion, oldest first: `Fresh<ForgeDiscussion[]>`.
    ForgeMrDiscussions {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// A project on the target's forge by path (an MR's fork): `ForgeProject`.
    ForgeProjectByPath {
        repo: u32,
        path: String,
    },
    /// Replies in `discussion`, or starts one: `ForgeNote`.
    ForgeReply {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        discussion: Option<String>,
        body: String,
    },
    /// `null`.
    ForgeApprove {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// `null`.
    ForgeRequestChanges {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        body: String,
    },
    /// A review from the composer (Comment, Approve, Request changes): `ReviewOutcome`.
    ForgeReview {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        review: crate::forge::ReviewSubmit,
    },
    /// How many reviewers and assignees `remote`'s project's MRs may have: `PeopleLimits`.
    ForgePeopleLimits {
        repo: u32,
        remote: String,
    },
    /// Subscribes to the MR/PR's notifications, or unsubscribes: the state after (`boolean`).
    ForgeSetSubscribed {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        on: bool,
    },
    // --- comment actions ---
    /// Adds (`on`) or removes the user's `name` reaction on a note: its reactions after (`ForgeReaction[]`).
    ForgeReact {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        note: crate::forge::NoteRef,
        name: String,
        on: bool,
    },
    /// A note's new body: the `ForgeNote` as the forge answered.
    ForgeEditNote {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        note: crate::forge::NoteRef,
        body: String,
    },
    /// `null`.
    ForgeDeleteNote {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        note: crate::forge::NoteRef,
    },
    /// Resolves a resolvable thread, or unresolves it: `ThreadState`.
    ForgeResolve {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        discussion: String,
        resolved: bool,
    },
    // --- end comment actions ---
    // --- review comments ---
    /// The MR's files with each one's commentable lines: `ReviewDiff`. With the diff refs (the
    /// drafts' `refs`) and their commits here, worked out here without the forge's diff.
    ForgeReviewDiff {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        #[serde(default)]
        #[ts(optional)]
        refs: Option<crate::forge::DiffRefs>,
    },
    /// The user's pending review (its drafts, the diff refs): `ReviewDrafts`.
    ForgeReviewDrafts {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// Adds a line comment to the user's pending review: `ReviewDraft`.
    ForgeAddDraft {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        comment: crate::forge::NewReviewComment,
    },
    /// A draft's new body: `ReviewDraft` (no position: keep the one you have).
    ForgeEditDraft {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        id: String,
        body: String,
    },
    /// `null`.
    ForgeDeleteDraft {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        id: String,
    },
    /// Sends the pending review with its event and summary: `SubmitOutcome`.
    ForgeSubmitReview {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        review: crate::forge::ReviewSubmit,
    },
    /// Deletes the pending review: how many drafts went (`number`).
    ForgeDiscardReview {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// A line comment now, outside the review: its `ForgeDiscussion`.
    ForgeCommentNow {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        comment: crate::forge::NewReviewComment,
    },
    // --- end review comments ---
    /// Merges it on the forge (no optimistic UI): the merged `ForgeMr`.
    ForgeMerge {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        options: crate::forge::MergeOptions,
    },
    /// `ForgeMr`.
    ForgeEditMr {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        edit: crate::forge::MrEdit,
    },
    /// Draft ⇄ ready: `ForgeMr`.
    ForgeSetDraft {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        draft: bool,
    },
    // --- auto-merge ---
    /// Sets it to merge once its checks pass: `ForgeMr` (merged at once if they had passed, on GitLab).
    ForgeSetAutoMerge {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        options: crate::forge::MergeOptions,
    },
    /// `ForgeMr`.
    ForgeCancelAutoMerge {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    // --- end auto-merge ---
    /// Brings the source branch up to date with its target on the forge (GitLab's Rebase,
    /// GitHub's Update branch), only while its head is `expected_sha`: `ForgeMr`. A forge write:
    /// the repository isn't touched.
    ForgeUpdateBranch {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        how: crate::forge::BranchUpdate,
        expected_sha: Option<String>,
    },
    /// The common ancestor of two commits (the MR/PR view's diff of a note's file): `string | null`.
    MergeBase {
        repo: u32,
        a: String,
        b: String,
    },
    /// The commits `tip` has that `base` hasn't (`base..tip`), oldest first, at most `limit`; `base` and `tip` as
    /// `MergeBase` takes them (the MR/PR view's commit list when the graph doesn't show the branch):
    /// `RangeCommits | null`, null when the repository lacks either.
    RangeCommits {
        repo: u32,
        base: String,
        tip: String,
        limit: u32,
    },
    /// What the Create flyout needs: `CreateContext`. `remote`: the target
    /// project's remote; `source_remote`: where `branch` is pushed; `target`: the target branch.
    ForgeCreateContext {
        repo: u32,
        remote: String,
        source_remote: String,
        branch: String,
        target: String,
    },
    /// People in `remote`'s project who can review or be assigned, matching `query`: `ForgeUser[]`.
    ForgeSearchUsers {
        repo: u32,
        remote: String,
        query: String,
    },
    /// `remote`'s project's labels matching `query`: `ForgeLabel[]`.
    ForgeLabels {
        repo: u32,
        remote: String,
        query: String,
    },
    /// Creates the MR/PR in `remote`'s project: `CreateOutcome`. A forge write:
    /// the repository isn't touched, and the journal doesn't record it.
    ForgeCreateMr {
        repo: u32,
        remote: String,
        req: crate::forge::CreateMr,
    },
    /// Retries the parts a GitHub create couldn't add: the parts still failing (`PartFailure[]`).
    ForgeCompleteCreate {
        repo: u32,
        remote: String,
        #[ts(type = "number")]
        number: u64,
        req: crate::forge::CreateMr,
        parts: Vec<crate::forge::CreatePart>,
    },
    /// A stack's MRs/PRs on the repo's target project: `StackView`.
    /// `branches` bottom → top; `base`: the forge branch the bottom targets (`main`);
    /// `base_ref`: the local ref the stack sits on (`refs/remotes/origin/main`), for prefills.
    ForgeStack {
        repo: u32,
        branches: Vec<String>,
        base: String,
        base_ref: String,
    },
    /// Rewrites the Stack table in each open MR/PR (managed stacks; an unchanged one isn't
    /// sent): `StackSync`.
    ForgeSyncStack {
        repo: u32,
        branches: Vec<String>,
        base: String,
    },
    /// Points MR/PR `number` at `target`: `ForgeMr`.
    ForgeRetarget {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
        target: String,
    },
    /// Where the update stands (`updates.rs`): `UpdateState`.
    UpdateStatus,
    /// Checks GitHub for a newer release now (Check for updates): `UpdateState`.
    UpdateCheck,
    /// Downloads and verifies the offered update; `updateChanged` events follow: `UpdateState`.
    UpdateDownload,
    /// Stops the download: `UpdateState`.
    UpdateCancel,
    /// Installs the verified update: `InstallOutcome`.
    UpdateInstall,
    /// Starts the installed version and quits this one.
    UpdateRestart,
    /// Starts GitVolt again and quits this one (Settings › Appearance › Title bar, read when the
    /// window is built).
    RelaunchApp,
}

impl Request {
    /// Whether it writes to a repository.
    pub fn is_write(&self) -> bool {
        match self {
            // --- settings and the token store, never the repository ---
            Request::NetworkStatus { .. } | Request::SetProxyPassword { .. } => false,
            Request::ForgeAccounts | Request::AddForgeAccount { .. } | Request::RemoveForgeAccount { .. } | Request::ForgeTokenPage { .. } | Request::DetectForge { .. } => false,
            Request::ForgeRepoProjects { .. } | Request::ForgeProjectSettings { .. } | Request::ForgeForks { .. } => false,
            // --- forge calls and a read, never a repository write ---
            Request::ForgeMrList { .. } | Request::ForgeBranchMrs { .. } | Request::ForgeCommitPipelines { .. } | Request::ForgeCachedMrs { .. } | Request::ForgeMrDetail { .. } | Request::ForgeMrCard { .. } | Request::ForgeMrDiscussions { .. } | Request::ForgeRefresh { .. }
            | Request::ForgeProjectByPath { .. } | Request::ForgeReply { .. } | Request::ForgeApprove { .. } | Request::ForgeRequestChanges { .. }
            | Request::ForgeMerge { .. } | Request::ForgeEditMr { .. } | Request::ForgeSetDraft { .. } | Request::MergeBase { .. } | Request::RangeCommits { .. } => false,
            Request::ForgeSetAutoMerge { .. } | Request::ForgeCancelAutoMerge { .. } | Request::ForgeUpdateBranch { .. } => false,
            Request::ForgeReview { .. } | Request::ForgePeopleLimits { .. } | Request::ForgeSetSubscribed { .. } => false,
            Request::ForgeReact { .. } | Request::ForgeEditNote { .. } | Request::ForgeDeleteNote { .. } | Request::ForgeResolve { .. } => false,
            Request::ForgeReviewDiff { .. } | Request::ForgeReviewDrafts { .. } | Request::ForgeAddDraft { .. } | Request::ForgeEditDraft { .. } | Request::ForgeDeleteDraft { .. }
            | Request::ForgeSubmitReview { .. } | Request::ForgeDiscardReview { .. } | Request::ForgeCommentNow { .. } => false,
            Request::ForgeImage { .. } | Request::ForgeVideo { .. } | Request::ForgeOpenVideo { .. } => false,
              // --- forge reads and forge writes; none touches the repository ---
              Request::ForgeCreateContext { .. } | Request::ForgeSearchUsers { .. } | Request::ForgeLabels { .. } | Request::ForgeCreateMr { .. } | Request::ForgeCompleteCreate { .. } => false,
            Request::ForgeStack { .. } | Request::ForgeSyncStack { .. } | Request::ForgeRetarget { .. } => false,
            // Updates: GitHub and the cache folder, never a repository.
            Request::UpdateStatus | Request::UpdateCheck | Request::UpdateDownload | Request::UpdateCancel | Request::UpdateInstall | Request::UpdateRestart | Request::RelaunchApp => false,
            // Remote-tracking refs and objects.
            Request::AddRemote { .. } | Request::RemoveRemote { .. } | Request::SwitchRemoteToSsh { .. } | Request::SwitchRemoteBack { .. } => true,
            Request::SubmoduleUpdate { .. } | Request::SubmoduleSync { .. } | Request::SubmoduleAdd { .. } | Request::SubmoduleRemove { .. } => true,
            Request::Submodules { .. } => false,
            Request::Fetch { .. } | Request::DropCompareRefs { .. } | Request::Clone { .. } | Request::RemoveIndexLock { .. } => true,
            Request::WriteWorktreeFile { .. } | Request::CreateWorktreeFile { .. } | Request::ApplySuggestion { .. } => true,
            Request::Stage { .. } | Request::Unstage { .. } | Request::StageAll { .. } | Request::UnstageAll { .. } => true,
            Request::StagingUndo { .. } | Request::StagingRedo { .. } => true,
            Request::StagingState { .. } => false,
            #[cfg(any(test, feature = "testing"))]
            Request::TestWrite { .. } => true,
            // Undo / redo; a journal file isn't the repository.
            Request::Undo { .. } | Request::Redo { .. } => true,
            Request::UndoEntry { .. } => true,
            Request::JournalHistory { .. } => false,
            Request::JournalState { .. } => false,
            // Autostash banners: × only edits the journal; Drop stash writes.
            Request::ApplyKeptStash { .. } => true,
            Request::DismissBanner { drop_stash, .. } => drop_stash.unwrap_or(false),
            // The pause: a write (its settle may restore an autostash).
            Request::SettlePaused { .. } => true,
            Request::ConflictFile { .. } => false,
            Request::FileHistory { .. } | Request::FileHistoryClose { .. } | Request::Blame { .. } => false,
            Request::RestoreFile { .. } => true,
            Request::LfsStatus { .. } | Request::LfsTracked { .. } => false,
            Request::LfsFetch { .. } | Request::LfsPull { .. } | Request::LfsDownload { .. } | Request::LfsTrack { .. } | Request::LfsUntrack { .. } => true,
            Request::ResolveFile { .. } | Request::MarkResolved { .. } => true,
            Request::Commit { .. } | Request::EditHeadMessage { .. } => true,
            Request::HeadOnUpstream { .. } => false,
            Request::CreateBranch { .. } | Request::RenameBranch { .. } | Request::SetUpstream { .. } => true,
            Request::WorktreeAdd { .. } | Request::WorktreeRemove { .. } => true,
            Request::SuggestWorktreePath { .. } => false,
            Request::DeleteBranch { .. } => true,
            Request::DeleteBranches { .. } => true,
            Request::BranchDeletePlan { .. } => false,
            // --- integrate ---
            Request::Integrate { .. } | Request::RebaseControl { .. } | Request::PickControl { .. } => true,
            Request::CherryPick { .. } | Request::Revert { .. } => true,
            Request::CommitIdentity { .. } => false,
            // --- integrate ---
            Request::FastForward { .. } | Request::MergeAbort { .. } => true,
            Request::IntegratePreview { .. } => false,
            Request::RebasePlan { .. } => false,
            Request::PredictRebase { .. } => false,
            Request::InteractiveRebase { .. } => true,
            Request::RewordCommit { .. } => true,
            Request::StagePatch { .. } => true,
            Request::WipHunks { .. } => false,
            Request::SelectionLines { .. } => false,
            Request::Discard { .. } => true,
            Request::Push { .. } => true,
            Request::Pull { .. } => true,
            // --- checkout ---
            Request::Checkout { .. } => true,
            Request::StashPush { .. } | Request::StashApply { .. } | Request::StashDrop { .. } => true,
            // --- reset ---
            Request::Reset { .. } => true,
            Request::CreateTag { .. } | Request::DeleteTag { .. } | Request::PushTags { .. } => true,
            Request::GitflowInit { .. } | Request::GitflowFinish { .. } => true,
            Request::OpenRepo { .. }
            | Request::LogFrontend { .. }
            | Request::SetDebugLogging { .. }
            | Request::LogsDir
            | Request::Diagnostics { .. }
            | Request::OpenLogsFolder
            | Request::Graph { .. }
            | Request::GraphReveal { .. }
            | Request::BranchPresetPreview { .. }
            | Request::GraphHiddenOwner { .. }
            | Request::CommandLog
            | Request::RequestLog
            | Request::LaunchRepo
            | Request::TakeOpenRequests
            | Request::CommitMessage { .. }
            | Request::CommitDetails { .. }
            | Request::Remotes { .. }
            | Request::ForgeFacts { .. }
            | Request::FileList { .. }
            | Request::DiffContents { .. }
            | Request::HexDump { .. }
            | Request::BlobBytes { .. }
            | Request::TreeFiles { .. }
            | Request::WorktreeFiles { .. }
            | Request::WorktreePathKind { .. }
            | Request::PeekRepo { .. }
            | Request::WorktreeAt { .. }
            | Request::Signature { .. }
            | Request::Avatar { .. }
            | Request::ForgeAvatarImage { .. }
            | Request::OpenUrl { .. }
            | Request::FontFamilies { .. }
            | Request::ListOpeners
            | Request::ListOpenersFor { .. }
            | Request::ValidateEditorTemplate { .. }
            | Request::OpenIn { .. }
            | Request::OpenFolder { .. }
            | Request::LoadState
            | Request::SaveSettings { .. }
            | Request::SaveProfile { .. }
            | Request::CreateProfile { .. }
            | Request::SwitchProfile { .. }
            | Request::DeleteProfile { .. }
            | Request::AuthAnswer { .. }
            | Request::AuthUseSsh { .. }
            | Request::CancelOp { .. }
            | Request::RepoInfo { .. }
            | Request::Sidebar { .. }
            | Request::LastPush { .. }
            | Request::AppInfo
            | Request::PickFolder { .. }
            | Request::SaveExport { .. }
            | Request::GitIdentity { .. }
            | Request::ScanRepos { .. }
            | Request::ScanFolders { .. }
            | Request::WipCounts { .. }
            | Request::SuggestReposFolder
            | Request::ListFolders { .. }
            | Request::WatchRepo { .. }
            | Request::UnwatchRepo { .. }
            | Request::UnwatchAll
            | Request::RecheckRepo { .. }
            | Request::HoldRepo { .. }
            | Request::ReleaseRepo { .. }
            | Request::ReleaseAll
            | Request::FindText { .. }
            | Request::FindPaths { .. }
            | Request::LocateCommit { .. }
            | Request::SearchHistory { .. }
            // The queue's own controls write nothing; the writes they let run are their own requests.
            | Request::QueueState { .. }
            | Request::QueueRemove { .. }
            | Request::QueueResume { .. }
            | Request::QueueClear { .. }
            | Request::GitflowFinishedTag { .. } => false,
        }
    }
}
