//! The single command surface shared by the Tauri app and the test harness.

use crate::askpass::AskpassServer;
use crate::avatar::{AvatarPayload, AvatarProvider};
use crate::blob::{diff_contents_renamed, is_dotgit, safe_join, worktree_attrs, Side};
use crate::commit::{parse_commit, parse_oid, read_commit_message};
use crate::details::{commit_details, read_commit, remotes};
use crate::diff::{file_list, DiffSpec};
use crate::error::{GbError, GbErrorKind};
use crate::events::{AppEvent, EventBus};
use crate::git::GitCli;
use crate::links::{validate_web_url, UrlOpener};
use crate::log::CommandLog;
use crate::openers::chooser::Chooser;
use crate::openers::default_app::DefaultApp;
use crate::openers::folder_picker::FolderPicker;
use crate::ops::{OpId, OpRegistry};
use crate::openers::{template_opener, DetectEnv, Launcher, Opener, OpenerKind, OpenerPayload, CHOOSER_ID, CUSTOM_ID, DEFAULT_APP_ID};
use crate::payload::{BlobSource, RepoSummary};
use crate::scan::ScannedRepo;
use crate::settings::{AppSettings, EditorChoice, PinSetting, Profile, SettingsStore};
use crate::signature::signature_status;
use crate::snapshot::{build_graph_with_text, BuildOptions};
use crate::tree::tree_files;
use crate::worktree::list_worktrees;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, OnceCell};
use ts_rs::TS;

fn default_fork_page() -> u32 {
    1
}
fn default_fork_per_page() -> u32 {
    10
}

#[derive(Debug, Deserialize, TS)]
#[serde(tag = "method", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[ts(export)]
pub enum Request {
    OpenRepo { path: String },
    /// A frontend error or notice for the log file.
    LogFrontend { level: crate::logging::FrontendLevel, message: String, stack: Option<String> },
    SetDebugLogging { debug: bool },
    /// The log directory, or `null` where there is no file logging (the harness).
    LogsDir,
    /// Plain-text diagnostics for "Copy diagnostics" (secrets scrubbed).
    Diagnostics { ui: crate::diagnostics::UiDiagnostics },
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
    CommitMessage { repo: u32, id: String },
    /// The details panel's header: parents, author, committer, co-authors, signed.
    CommitDetails { repo: u32, id: String },
    /// Every remote's parsed host and path, `origin` first (for forge links).
    Remotes { repo: u32 },
    /// The changed-file list for a commit, a compare, a worktree diff or WIP.
    FileList { repo: u32, spec: DiffSpec },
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
    HexDump { repo: u32, path: String, old: BlobSource, new: BlobSource },
    /// One side's bytes as they are, an LFS pointer's as its real file's, up to
    /// `MAX_FORCED_BYTES`: the sides `diffContents` marks `raw` (images, PDFs, media). The reply
    /// is the bytes themselves, not JSON (`Reply::Bytes`).
    BlobBytes { repo: u32, path: String, side: BlobSource },
    /// Every file at a commit, sorted bytewise ("View all files"; the palette).
    TreeFiles { repo: u32, id: String },
    /// The worktree's tracked files, sorted bytewise ("View all files" on the WIP row).
    WorktreeFiles { repo: u32, worktree: String },
    /// What `path` is in the worktree, a file or a folder, tracked or not, from its metadata
    /// (Ctrl+V's go-to): `PathKind | null`.
    WorktreePathKind { repo: u32, worktree: String, path: String },
    /// A repository a tab shows but hasn't opened (Ctrl+V's go-to, matching a forge URL): the
    /// remotes and checked-out branch of the worktree at `path`, from its config and HEAD; no
    /// handle is kept: `RepoPeek`.
    PeekRepo { path: String },
    /// The commit's signature status, verified through the user's own gpg/ssh config (an
    /// OpenPGP signature by one gpg run) and cached per repository and commit id: a settled
    /// verdict for the process lifetime, an unknown or untrusted key briefly.
    Signature { repo: u32, id: String },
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
    ForgeAvatarImage { url: String },
    /// An image a rendered Markdown body links: `ForgeImage`. Without
    /// `userAllowed`, only from the target project's forge hosts (else `ask`, no request); with it
    /// (the user clicked "Load image from <host>"), from anywhere over https, never with a token.
    ForgeImage { repo: u32, url: String, user_allowed: bool },
    /// A video a rendered Markdown body embeds (GitLab renders `![clip](/uploads/…/clip.webm)` as
    /// a video): `ForgeImage` with a `video/*` type, by `forgeImage`'s rules, up to 100 MB.
    ForgeVideo { repo: u32, url: String, user_allowed: bool },
    /// That video (fetched again), saved in the app's cache (`open_copy`: removed after a week)
    /// and opened with the system's default app, for a format the webview can't play; `null`.
    ForgeOpenVideo { repo: u32, url: String, user_allowed: bool },
    /// Opens an `http(s)` link in the default browser; returns `null`.
    OpenUrl { url: String },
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
    ListOpenersFor { repo: u32 },
    /// Checks a custom editor command template the way an open would build it (the shell-code
    /// guard, then the program lookup), so the settings can show a refusal inline. Returns `null`
    /// when the template would open, else the error.
    ValidateEditorTemplate { template: String },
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
    },
    /// App settings, the active profile and the profile list: `StatePayload`.
    LoadState,
    /// Replaces the app settings (written debounced); returns `null`.
    SaveSettings { settings: AppSettings },
    /// Replaces one existing profile (written debounced); returns `null`.
    SaveProfile { profile: Box<Profile> },
    /// A new, empty profile: `ProfileMeta`.
    CreateProfile { name: String, color: String },
    /// Makes `id` the active profile: the new `StatePayload`.
    SwitchProfile { id: String },
    /// Deletes an inactive profile: the remaining `ProfileMeta[]`.
    DeleteProfile { id: String },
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
    DropCompareRefs { repo: u32 },
    /// `git remote add <name> <url>`: `WriteResult<null>`. Not journaled.
    AddRemote { repo: u32, worktree: String, name: String, url: String },
    /// `git remote remove <name>` (the Remote panel's right-click): `WriteResult<null>`. Journaled:
    /// Undo puts its config, its remote-tracking refs and the upstreams it took back.
    RemoveRemote { repo: u32, worktree: String, name: String },
    /// `git remote set-url` to the SSH URL a credential prompt offered (`ErrorDetail::UseSsh`):
    /// `WriteResult<null>`. Not journaled; `switchRemoteBack` restores the URL it replaced.
    SwitchRemoteToSsh { repo: u32, worktree: String, remote: String, url: String },
    /// Points `remote` back at the HTTPS URL `switchRemoteToSsh` replaced this session, while it
    /// still has that SSH URL: `WriteResult<null>`.
    SwitchRemoteBack { repo: u32, worktree: String, remote: String },
    /// `git submodule status --recursive` in `worktree`: `SubmoduleInfo[]`.
    Submodules { repo: u32, worktree: String },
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
    SubmoduleSync { repo: u32, worktree: String },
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
    SubmoduleRemove { repo: u32, worktree: String, path: String },
    /// Clones `url` into the absolute `dest` and opens it: `RepoSummary`.
    Clone { url: String, dest: String },
    /// Every remote with its redacted URL, and the main worktree of a linked one: `RepoInfoPayload`.
    RepoInfo { repo: u32 },
    /// Branches, remotes, worktrees, stashes, tags and submodules: `SidebarPayload`.
    Sidebar { repo: u32 },
    /// When a remote-tracking ref was last pushed (or else last fetched): `LastPushPayload | null`.
    LastPush { repo: u32, remote_ref: String },
    /// GitVolt's and git's versions: `AppInfoPayload`.
    AppInfo,
    /// The system folder picker, starting in `start`: the picked folder, or `null` (cancelled,
    /// or no picker on this desktop: the UI falls back to a typed path).
    PickFolder { start: Option<String> },
    /// Settings export: asks the folder picker (starting at the profile's repos folder), then
    /// writes `contents` to `<dir>/<suggestedName>` without overwriting. The written path, or
    /// `null` when nothing was picked. Not a repository write.
    SaveExport { suggested_name: String, contents: String },
    /// The repositories in `root` (absolute), two levels deep, newest first: `ScannedRepo[]`.
    /// Cached per root; `refresh` rescans.
    ScanRepos { root: String, refresh: bool },
    /// `ScanRepos` over several folders in parallel, merged and de-duplicated by path:
    /// `ScannedRepo[]`. Each folder is cached on its own; a folder that fails to scan is skipped.
    ScanFolders { roots: Vec<String>, refresh: bool },
    /// `~/repos` when it exists, else `null`.
    SuggestReposFolder,
    /// Starts the file watcher for this repo (the active tab's); idempotent. `null`.
    WatchRepo { repo: u32 },
    /// Stops this repo's watcher; `null`.
    UnwatchRepo { repo: u32 },
    /// Stops every watcher (the UI's startup reset: none survive a reload); `null`.
    UnwatchAll,
    /// The window got the focus back: this repo's watcher checks the refs and HEADs (and the
    /// shown worktree's index) against what it last saw, and reports what an event was missed
    /// for as a `repoChanged`. File stats and small reads; git runs only for what moved. `null`
    /// once done, at once for a repo not watched.
    RecheckRepo { repo: u32 },
    /// Tab `holder` shows repository `repo` (and no other); `null`. A handle no tab holds goes
    /// (`repo_holds.rs`).
    HoldRepo { holder: String, repo: u32 },
    /// Tab `holder` closed: the last tab holding its repository lets go of it; `null`.
    ReleaseRepo { holder: String },
    /// Every tab lets go (the UI's startup reset: a reload's tabs hold theirs again); `null`.
    ReleaseAll,
    /// The action queue: `QueueStatePayload`.
    QueueState { repo: u32 },
    /// A queued item's ×: `true` if it was still queued.
    QueueRemove {
        repo: u32,
        #[ts(type = "number")]
        id: u64,
    },
    /// Run the "not run" items after a stop, each re-resolving.
    QueueResume { repo: u32 },
    /// Drop the "not run" items.
    QueueClear { repo: u32 },
    /// Find: the loaded window's commits whose message contains `query`
    /// (case-insensitive), or, for 4+ hex characters, whose id starts with it: `string[]`.
    FindText { repo: u32, query: String },
    /// The loaded window's commits that touched a path containing `query` (case-insensitive;
    /// `[]` under 2 characters). The first call per window builds the path index: `string[]`.
    FindPaths { repo: u32, query: String },
    /// Whether `sha` is in the first 10,000 commits, and the window that would include it:
    /// `LocateResult`, with its full `id` (a short hash resolves; one that several commits start
    /// with is `ambiguous`). Not a commit: `notFound`.
    LocateCommit { repo: u32, sha: String },
    /// "Search older history": commits outside the window whose message or paths match `query`,
    /// newest first: `HistoryHit[]`.
    SearchHistory { repo: u32, query: String },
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
    JournalHistory { repo: u32, worktree: String },
    /// What Undo/Redo and the banners show for a worktree.
    JournalState { repo: u32, worktree: String },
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
    SettlePaused { repo: u32, worktree: String },
    // --- conflicted files ---
    /// A conflicted file for the merge tool (read): `ConflictFilePayload`, or
    /// `null` when the path isn't conflicted.
    ConflictFile { repo: u32, worktree: String, path: String },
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
    WriteWorktreeFile { repo: u32, worktree: String, path: String, text: String, base: String },
    /// A review comment's suggestion applied to the working copy: `text` is the
    /// file with the suggested lines in. A save under its own Undo entry ("apply the suggestion
    /// to …"), never merged with a save: `WriteResult<SaveOutcome>`, `Stale` as a save's.
    /// `expect`: HEAD as the UI saw it, at the MR's head; moved since, it's refused.
    ApplySuggestion { repo: u32, worktree: String, path: String, text: String, base: String, expect: crate::write::types::Expect },
    /// A new, empty file at `path` (folders made as needed): `WriteResult<SaveOutcome>`. Refused
    /// when it exists or isn't plainly inside the worktree. Journaled: Undo removes it.
    CreateWorktreeFile { repo: u32, worktree: String, path: String },
    // --- stage and unstage ---
    /// Stage `paths` (`git add -A`): `WriteResult<null>`. An immediate write, not
    /// journaled; the staging undo log records it.
    Stage { repo: u32, worktree: String, paths: Vec<String> },
    /// Unstage `paths`; `oldPaths`: a rename's sources, unstaged with it.
    Unstage {
        repo: u32,
        worktree: String,
        paths: Vec<String>,
        #[serde(default)]
        #[ts(optional)]
        old_paths: Option<Vec<String>>,
    },
    StageAll { repo: u32, worktree: String },
    UnstageAll { repo: u32, worktree: String },
    // --- the staging undo log ---
    /// Undo the worktree's newest staging step: `WriteResult<null>`. `Stale` when the index changed
    /// outside staging (the log is then cleared).
    StagingUndo { repo: u32, worktree: String },
    StagingRedo { repo: u32, worktree: String },
    /// The staging buttons' state when the WIP panel opens (read): `StagingUndoState`.
    StagingState { repo: u32, worktree: String },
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
    HeadOnUpstream { repo: u32, worktree: String },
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
    SetUpstream { repo: u32, worktree: String, branch: String, upstream: Option<crate::write::branch::UpstreamTarget> },
    // --- worktrees ---
    /// Create worktree: `WriteResult<WorktreeAdded>`. Not journaled.
    WorktreeAdd { repo: u32, worktree: String, path: String, branch: crate::write::worktree::WorktreeBranch },
    /// Remove: `WriteResult<WorktreeRemoveOutcome>`. Runs in the main worktree.
    WorktreeRemove {
        repo: u32,
        worktree: String,
        path: String,
        #[serde(default)]
        force: bool,
    },
    /// The create dialog's default folder, a read: `string`.
    SuggestWorktreePath { repo: u32, branch: String },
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
    CommitIdentity { repo: u32, worktree: String },
    /// Settings › Git identity (read): `GitIdentityInfo`. Without a repository and worktree, the
    /// global and profile config only.
    GitIdentity { repo: Option<u32>, worktree: Option<String> },
    // --- integrate ---
    /// What a merge or rebase of `target` would do (read): relation, predicted
    /// conflicts, stacked branches.
    IntegratePreview { repo: u32, worktree: String, kind: crate::write::integrate::IntegrateKind, target: String },
    /// The interactive rebase editor's plan (read): `RebasePlanPayload`.
    RebasePlan { repo: u32, worktree: String, branch: String, base: String },
    /// Conflict prediction for the editor's plan (read): `Prediction`.
    PredictRebase { repo: u32, worktree: String, base: String, rows: Vec<crate::write::irebase::types::RebaseRow> },
    /// The interactive rebase editor's Start: `WriteResult<IntegrateOutcome>`. `rows`
    /// newest first; `expect`: full ref → oid of every branch involved and of the base's ref.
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
        confirm: crate::write::types::Confirm,
    },
    /// "Edit message" on an older commit of the current branch: `WriteResult<IntegrateOutcome>`.
    RewordCommit {
        repo: u32,
        worktree: String,
        oid: String,
        message: String,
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
    MergeAbort { repo: u32, worktree: String },
    // --- hunks and lines ---
    /// A WIP file's hunks from git, with the blobs they came from (read-only): `HunksPayload`.
    WipHunks { repo: u32, worktree: String, path: String, staged: bool },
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
    SelectionLines { repo: u32, worktree: String, path: String, staged: bool, selection: crate::write::patch::StageSelection },
    // --- discards ---
    /// Discard files, hunks or lines, every unstaged change, or everything: `WriteResult<null>`,
    /// journaled with `before` and `after` snapshots, so Undo and Redo restore them.
    Discard { repo: u32, worktree: String, scope: crate::write::discard::DiscardScope },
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
    StashDrop { repo: u32, worktree: String, oid: String },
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
    Blame { repo: u32, worktree: String, rev: String, path: String },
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
    LfsTracked { repo: u32, worktree: String, paths: Vec<String> },
    /// `git lfs fetch`: `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsFetch { repo: u32, worktree: String },
    /// `git lfs fetch`, then `git lfs checkout` (skipped, `notSetUp`, without `git lfs install`):
    /// `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsPull { repo: u32, worktree: String },
    /// One file's LFS objects at `refs` (commit ids; none: HEAD's), its path escaped as a git-lfs
    /// pattern (a comma is refused), then its checkout if the working tree has it as a pointer.
    /// `oids`: the objects the diff lacks; the outcome lists those still missing.
    /// `WriteResult<LfsTransferOutcome>`, not journaled.
    LfsDownload { repo: u32, worktree: String, path: String, refs: Vec<String>, oids: Vec<String> },
    /// `git lfs track <pattern>` (`*.<ext>` only): `.gitattributes` edited, journaled
    /// (`WriteResult<null>`).
    LfsTrack { repo: u32, worktree: String, pattern: String },
    /// `git lfs untrack <pattern>`: as `LfsTrack`.
    LfsUntrack { repo: u32, worktree: String, pattern: String },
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
    GitflowInit { repo: u32, worktree: String, config: crate::write::gitflow::GitflowConfig },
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
    GitflowFinishedTag { repo: u32, branch: String },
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
    ForgeTokenPage { host: String, kind: crate::forge::ForgeKind, #[serde(default)] classic: bool },
    /// The forge `host` runs (`HostKind`): by its name, else asked without a token
    /// (`ForgeConnector::detect_host`); `generic` when neither says.
    DetectForge { host: String },
    /// Every remote with its forge project, and the remote MRs/PRs target:
    /// `RepoProjects`. `refresh` asks the forges again (conditional requests).
    ForgeRepoProjects { repo: u32, refresh: bool },
    /// The project settings of `remote`'s project (squash, merge methods, delete source branch):
    /// `ForgeProjectSettings`.
    ForgeProjectSettings { repo: u32, remote: String },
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
    ForgeMrList { repo: u32, filter: crate::forge::MrFilter },
    /// The badges: `refs` are the local branches' upstreams, newest first: `BranchMrs`.
    ForgeBranchMrs { repo: u32, refs: Vec<String> },
    /// The list and badges the last session left (`ForgeHub::cached_mrs`): no request.
    ForgeCachedMrs { repo: u32, refs: Vec<String>, filter: crate::forge::MrFilter },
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
    ForgeRefresh { repo: u32 },
    /// Its discussion, oldest first: `Fresh<ForgeDiscussion[]>`.
    ForgeMrDiscussions {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
    },
    /// A project on the target's forge by path (an MR's fork): `ForgeProject`.
    ForgeProjectByPath { repo: u32, path: String },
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
    ForgePeopleLimits { repo: u32, remote: String },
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
    /// The MR's diff as the forge has it, with each file's commentable lines: `ReviewDiff`.
    ForgeReviewDiff {
        repo: u32,
        #[ts(type = "number")]
        number: u64,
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
    MergeBase { repo: u32, a: String, b: String },
      /// What the Create flyout needs: `CreateContext`. `remote`: the target
      /// project's remote; `source_remote`: where `branch` is pushed; `target`: the target branch.
      ForgeCreateContext { repo: u32, remote: String, source_remote: String, branch: String, target: String },
      /// People in `remote`'s project who can review or be assigned, matching `query`: `ForgeUser[]`.
      ForgeSearchUsers { repo: u32, remote: String, query: String },
      /// `remote`'s project's labels matching `query`: `ForgeLabel[]`.
      ForgeLabels { repo: u32, remote: String, query: String },
      /// Creates the MR/PR in `remote`'s project: `CreateOutcome`. A forge write:
      /// the repository isn't touched, and the journal doesn't record it.
      ForgeCreateMr { repo: u32, remote: String, req: crate::forge::CreateMr },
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
      ForgeStack { repo: u32, branches: Vec<String>, base: String, base_ref: String },
      /// Rewrites the Stack table in each open MR/PR (managed stacks; an unchanged one isn't
      /// sent): `StackSync`.
      ForgeSyncStack { repo: u32, branches: Vec<String>, base: String },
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
            Request::ForgeAccounts | Request::AddForgeAccount { .. } | Request::RemoveForgeAccount { .. } | Request::ForgeTokenPage { .. } | Request::DetectForge { .. } => false,
            Request::ForgeRepoProjects { .. } | Request::ForgeProjectSettings { .. } | Request::ForgeForks { .. } => false,
            // --- forge calls and a read, never a repository write ---
            Request::ForgeMrList { .. } | Request::ForgeBranchMrs { .. } | Request::ForgeCachedMrs { .. } | Request::ForgeMrDetail { .. } | Request::ForgeMrCard { .. } | Request::ForgeMrDiscussions { .. } | Request::ForgeRefresh { .. }
            | Request::ForgeProjectByPath { .. } | Request::ForgeReply { .. } | Request::ForgeApprove { .. } | Request::ForgeRequestChanges { .. }
            | Request::ForgeMerge { .. } | Request::ForgeEditMr { .. } | Request::ForgeSetDraft { .. } | Request::MergeBase { .. } => false,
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
            | Request::FileList { .. }
            | Request::DiffContents { .. }
            | Request::HexDump { .. }
            | Request::BlobBytes { .. }
            | Request::TreeFiles { .. }
            | Request::WorktreeFiles { .. }
            | Request::WorktreePathKind { .. }
            | Request::PeekRepo { .. }
            | Request::Signature { .. }
            | Request::Avatar { .. }
            | Request::ForgeAvatarImage { .. }
            | Request::OpenUrl { .. }
            | Request::FontFamilies { .. }
            | Request::ListOpeners
            | Request::ListOpenersFor { .. }
            | Request::ValidateEditorTemplate { .. }
            | Request::OpenIn { .. }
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
            | Request::SuggestReposFolder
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

pub(crate) struct RepoHandle {
    pub(crate) repo: gix::ThreadSafeRepository,
    pub(crate) workdir: PathBuf,
    /// The working directory's folder name (the fetch op's label).
    pub(crate) name: String,
    /// The canonical common dir: the write lock and queue key.
    pub(crate) common_dir: PathBuf,
    /// Each worktree's last status (the watcher keeps it fresh while the tab is active).
    pub(crate) wip: Arc<crate::snapshot::WipCache>,
    /// The last `graph` window's find state; `None` until the first graph.
    pub(crate) snapshot: Mutex<Option<Arc<crate::find::FindSnapshot>>>,
    /// The last graph walk, reused while nothing it walked from moved: every
    /// tab on the repository shares it, whichever worktree it has active.
    pub(crate) walk: Arc<Mutex<Option<crate::snapshot::WalkCache>>>,
    /// The last graph payloads by version, for the next read's delta.
    pub(crate) graphs: Arc<crate::snapshot::GraphVersions>,
    /// The repository's `user.email` (`None`: unset) and the config it was read under
    /// (`Api::me_emails`).
    pub(crate) me_email: Mutex<Option<(crate::me::ConfigStamp, Option<String>)>>,
    /// The config file as it was just before `repo` opened: gix keeps the config it read then,
    /// so `Api::handle` reopens once the file changed.
    pub(crate) config: Option<FileStamp>,
}

/// A file's modification time and length, and on Unix its inode: git writes its config through a
/// lock file renamed over it, so even an edit that keeps the length within the clock's tick shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: std::time::SystemTime,
    len: u64,
    inode: u64,
}

/// The stamp of `common_dir`'s config file; `None` when it can't be read.
pub(crate) fn config_stamp(common_dir: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(common_dir.join("config")).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some(FileStamp { modified: meta.modified().ok()?, len: meta.len(), inode })
}

/// The object store's index slots, one per pack index or multi-pack index: gix fixes their
/// number when a handle opens, and its default (1.1 times the indices then on disk, at least
/// 32) runs out in a long session, since every fetch may add a pack (git's auto maintenance
/// repacks only now and then). With the slots full, gix sees none of the newer packs: their objects
/// read as missing, and the graph drops a fetched tip, or a fetched commit's parents. So twice
/// the indices, at least 128, and a fresh handle once fewer than a quarter are free
/// (`odb_nearly_full`, checked by `Api::handle`).
const ODB_SLOTS: gix::odb::store::init::Slots = gix::odb::store::init::Slots::AsNeededByDiskState { multiplier: 2.0, minimum: 128 };

/// How a repository handle opens (`ODB_SLOTS`).
pub(crate) fn open_options() -> gix::open::Options {
    gix::open::Options::default().object_store_slots(ODB_SLOTS)
}

/// `open_options`, for discovery's trust levels.
fn discover_options() -> gix::sec::trust::Mapping<gix::open::Options> {
    let gix::sec::trust::Mapping { full, reduced } = gix::sec::trust::Mapping::<gix::open::Options>::default();
    gix::sec::trust::Mapping { full: full.object_store_slots(ODB_SLOTS), reduced: reduced.object_store_slots(ODB_SLOTS) }
}

/// Fewer than a quarter of `repo`'s object-store slots are free (`ODB_SLOTS`): time to reopen.
pub(crate) fn odb_nearly_full(repo: &gix::ThreadSafeRepository) -> bool {
    let m = repo.objects.metrics();
    let taken = m.known_reachable_indices + m.unreachable_indices;
    m.unused_slots * 4 < m.unused_slots + taken
}

/// Decides whether a write may touch a repository, given its canonical common
/// dir. The app has none; the harness allows fixture repositories only (`fixture_guard`).
pub type WriteGuard = Arc<dyn Fn(&Path) -> Result<(), GbError> + Send + Sync>;

/// The harness's refusal (verbatim).
pub const FIXTURE_ONLY: &str = "writes are limited to fixture repositories";

/// A request's reply: JSON, or a file's bytes as they are (`blobBytes`), which the app's IPC and
/// the harness's socket send without encoding them.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Json(serde_json::Value),
    Bytes(Vec<u8>),
}

pub struct Api {
    pub(crate) cli: GitCli,
    /// Every request but the Debug tools' own (the Debug → Requests tab).
    pub(crate) requests: Arc<crate::log::RequestLog>,
    pub(crate) launch_repo: Option<String>,
    pub(crate) repos: Mutex<HashMap<u32, Arc<RepoHandle>>>,
    pub(crate) next_id: AtomicU32,
    /// git's version, checked (and cached) by the first `openRepo` (or `appInfo`).
    pub(crate) version: OnceCell<(u32, u32, u32)>,
    /// git-lfs's version for the session (`None` inside: not installed), read by the first
    /// `lfsStatus` and again only when one asks to `recheck`.
    pub(crate) lfs_version: std::sync::Mutex<Option<Option<String>>>,
    /// Signature verdicts per (git directory, commit id): a settled one for the
    /// session, an unknown key or untrusted one briefly and only while the config files are
    /// unchanged (`signature::SignatureCache`).
    pub(crate) signatures: Mutex<crate::signature::SignatureCache>,
    /// The open File Histories' `git log --follow` walks, between pages.
    pub(crate) history_walks: crate::history::HistoryWalks,
    pub(crate) avatars: Option<Arc<dyn AvatarProvider>>,
    /// Forge accounts and providers. `None` (most tests): the account list is
    /// empty and the other forge requests refuse.
    pub(crate) forge: Option<Arc<crate::forge::hub::ForgeHub>>,
    pub(crate) url_opener: Option<UrlOpener>,
    pub(crate) openers: Option<Arc<OpenerSource>>,
    /// "Other…": the system's Open With chooser; listed only when set.
    pub(crate) chooser: Option<Chooser>,
    /// "Open in default app": the file's own handler; listed only when set.
    pub(crate) default_app: Option<DefaultApp>,
    /// How long a detection answers `listOpeners` before the next one re-detects (the menu asks
    /// each time it opens, so a newly installed editor shows up without a restart).
    pub(crate) opener_refresh: Duration,
    /// Old versions' read-only copies.
    pub(crate) open_cache: Option<PathBuf>,
    /// Lists the installed font families (`fonts::system_families`; the harness's is fixed).
    pub(crate) font_source: Arc<dyn Fn() -> Vec<crate::fonts::FontFamily> + Send + Sync>,
    /// `fontFamilies`' list for the session, until a `refresh`. The lock is held while listing,
    /// so requests that arrive meanwhile wait for the one listing instead of starting their own.
    pub(crate) font_families: tokio::sync::Mutex<Option<Arc<Vec<crate::fonts::FontFamily>>>>,
    /// Backend → frontend events, forwarded by the app and the harness.
    pub(crate) bus: EventBus,
    /// Settings and profiles; in memory unless `with_store` gives it a directory.
    pub(crate) store: Arc<SettingsStore>,
    /// Running network operations (fetch, clone): ids, cancellation, may they prompt.
    pub(crate) ops: Arc<OpRegistry>,
    /// The per-session askpass socket, once `start_askpass` ran.
    pub(crate) askpass: std::sync::OnceLock<Arc<AskpassServer>>,
    /// The remotes this session switched to SSH from a credential prompt, with the URL each
    /// replaced (`write::remotes::SwitchRemoteUrl`).
    pub(crate) ssh_switched: Mutex<crate::write::remotes::SshSwitched>,
    /// The system folder picker; `pickFolder` answers `null` without one.
    pub(crate) folder_picker: Option<FolderPicker>,
    /// The user's home, for the suggested repos folder (`~/repos`).
    pub(crate) home: Option<PathBuf>,
    /// `scanRepos` results per root, until a `refresh`.
    pub(crate) scans: Mutex<HashMap<String, Vec<ScannedRepo>>>,
    /// The live file watchers by repo id: only the active tab's.
    pub(crate) watchers: Mutex<HashMap<u32, crate::watch::RepoWatcher>>,
    /// The session's repositories, their ids and the tabs holding them (`repo_holds.rs`).
    pub(crate) holds: crate::repo_holds::RepoHolds,
    /// The file-logging handle (`None` in the harness and in tests).
    pub(crate) log: Option<crate::logging::LogHandle>,
    /// The runtime versions shown in diagnostics.
    pub(crate) runtime_info: String,
    /// Paths later launches forwarded (`request_open`), until `takeOpenRequests` takes them.
    pub(crate) open_requests: Mutex<Vec<String>>,
    /// Asked before every write; `None` (the app) allows all.
    pub(crate) write_guard: Option<WriteGuard>,
    /// Each repository's write lock and action queue, by canonical common dir: shared by every
    /// handle (worktree tab) of it. An idle one goes when its repository is let go
    /// (`repo_holds.rs`).
    pub(crate) write_locks: Mutex<HashMap<PathBuf, Arc<crate::write::queue::RepoWrites>>>,
    /// Each repository's remotes' tags, as the last fetch listed them (`remote_tags.rs`).
    pub(crate) remote_tags: crate::remote_tags::RemoteTags,
    /// Each worktree's submodules as the sidebar last listed them (`repoChanged`'s `submodules`).
    pub(crate) submodules: Arc<crate::submodules::Seen>,
    /// GitVolt's data dir: the journal and temp index files. A private temp dir
    /// unless `with_data_dir` (only the app passes `paths::data_dir()`).
    pub(crate) data_dir: PathBuf,
    data_tmp: Option<tempfile::TempDir>,
    pub(crate) clock: crate::journal::Clock,
    /// The staging undo logs, in memory: a restart clears them.
    pub(crate) staging: crate::journal::staging::StagingLogs,
    /// The repositories (canonical common dirs) whose journals this process has recovered
    /// pending entries in: once, at the first open.
    pub(crate) recovered: Mutex<std::collections::HashSet<PathBuf>>,
    /// This instance's journal owner lock (`<data>/owners/`), taken at its first journaled
    /// write and held for the `Api`'s life.
    owner: Mutex<Option<crate::journal::OwnerLock>>,
    /// The hard limit on one autostash step; tests shorten it.
    pub(crate) autostash_timeout: Duration,
    /// This build's version, with a local build's `+<stamp>.<sha>` (`with_app_version`).
    pub(crate) app_version: String,
    /// How this GitVolt was installed (`with_install_kind`).
    pub(crate) install_kind: crate::updates::install::InstallKind,
    /// The update check, download and install (`with_updates`); `None`: updates refuse.
    pub(crate) updates: Option<Arc<crate::updates::Updates>>,
}

/// The most forwarded paths kept for a UI that never takes them (the oldest go first).
const MAX_OPEN_REQUESTS: usize = 64;

/// "Open in…": how to find the openers and how to launch one (the app spawns; the harness and
/// tests record). `found` is the last successful detection and when it ran: a failed one (a
/// panic) is never cached, so the next call retries. The lock is held only to read or store it,
/// never while detecting; `refreshing` keeps one background re-detection at a time.
pub(crate) struct OpenerSource {
    detect: Arc<dyn Fn() -> Vec<Opener> + Send + Sync>,
    launcher: Launcher,
    found: Mutex<Option<(Instant, Arc<Vec<Opener>>)>>,
    refreshing: std::sync::atomic::AtomicBool,
}

impl OpenerSource {
    /// Detects now, on the blocking pool, and caches the result.
    async fn detect_now(&self) -> Result<Arc<Vec<Opener>>, GbError> {
        let detect = self.detect.clone();
        let list = Arc::new(tokio::task::spawn_blocking(move || detect()).await.map_err(|e| GbError::other(format!("couldn't look for editors: {e}")))?);
        *self.found.lock().expect("openers poisoned") = Some((Instant::now(), list.clone()));
        Ok(list)
    }
}

/// Signature statuses kept per process; past this the least recently used goes.
const SIGNATURE_CACHE_MAX: usize = 4096;

/// `opener_refresh` unless changed.
const OPENER_REFRESH: Duration = Duration::from_secs(30);

/// The common ancestor of `a` and `b`, each a full hex object id or a full ref name (`refs/...`,
/// resolved and peeled to its commit; no rev-parse expressions); `None` when the repository lacks one of them (an MR's
/// commits not fetched yet) or they share no history.
fn merge_base(repo: &gix::Repository, a: &str, b: &str) -> Result<Option<String>, GbError> {
    let oid = |s: &str| -> Result<gix::ObjectId, GbError> {
        let s = s.trim();
        if s.starts_with("refs/") {
            let mut r = repo.find_reference(s).map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{s} doesn't exist")))?;
            return r.peel_to_id().map(|id| id.detach()).map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{s} doesn't point at a commit")));
        }
        gix::ObjectId::from_hex(s.as_bytes()).map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("{s} isn't a commit id")))
    };
    let (a, b) = (oid(a)?, oid(b)?);
    Ok(repo.merge_base(a, b).ok().flatten().map(|m| m.detach().to_string()))
}

/// The request log keeps the last so many requests (the command log keeps 1000 commands too).
const REQUEST_LOG_CAPACITY: usize = 1000;
/// A logged request's error message, at most (bytes).
const REQUEST_ERROR_LIMIT: usize = 2000;

fn to_json<T: serde::Serialize>(v: T) -> Result<serde_json::Value, GbError> {
    serde_json::to_value(v).map_err(|e| GbError::other(format!("serialize: {e}")))
}

/// The request's variant name only: its Debug text up to the first non-identifier character, so
/// parameters (paths, an askpass answer) never reach a log line.
#[cfg(test)]
fn variant_name(req: &Request) -> String {
    name_in(&format!("{req:?}"))
}

fn name_in(debug: &str) -> String {
    debug.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("?").to_string()
}

// --- failed writes in the log ---
/// A write request's repository id and worktree, read from its Debug text (writes name them
/// `repo: 3` and `worktree: "/abs/path"`): what a failure's message is made relative to.
fn write_scope(debug: &str) -> (Option<u32>, Option<PathBuf>) {
    static REPO: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\brepo: (\d+)").unwrap());
    static WORKTREE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"\bworktree: (?:Some\()?"((?:[^"\\]|\\.)*)""#).unwrap());
    let repo = REPO.captures(debug).and_then(|c| c[1].parse().ok());
    let worktree = WORKTREE.captures(debug).map(|c| PathBuf::from(c[1].replace("\\\"", "\"").replace("\\\\", "\\")));
    (repo, worktree)
}

/// `message` with the absolute paths in it made relative: under a root (the worktree, the
/// repository's) `<root>/a/b` reads `a/b` and `<root>` alone `.`; the git dir reads `.git`;
/// anything else under the home folder starts with `~`. Then redacted.
fn relative_message(message: &str, roots: &[PathBuf], git_dir: Option<&Path>) -> String {
    let mut subs: Vec<(String, &str)> = Vec::new();
    if let Some(g) = git_dir {
        subs.push((g.display().to_string(), ".git"));
    }
    subs.extend(roots.iter().map(|r| (r.display().to_string(), ".")));
    if let Some(home) = dirs::home_dir() {
        subs.push((home.display().to_string(), "~"));
    }
    // Longest first: the git dir inside the worktree is `.git`, not `./.git`.
    subs.retain(|(from, _)| from.len() > 1);
    subs.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    let mut out = message.to_string();
    for (from, to) in subs {
        let mut next = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(i) = rest.find(&from) {
            next.push_str(&rest[..i]);
            let after = &rest[i + from.len()..];
            // A whole path only: `/r` isn't in `/r2`.
            let whole = after.chars().next().is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')));
            if !whole {
                next.push_str(&from);
                rest = after;
            } else if to == "." && after.starts_with('/') {
                rest = &after[1..];
            } else {
                next.push_str(to);
                rest = after;
            }
        }
        next.push_str(rest);
        out = next;
    }
    crate::redact::redact(&out)
}
/// `CherryPick` → `cherryPick`, as the UI sends it.
fn wire_method(variant: &str) -> String {
    let mut chars = variant.chars();
    chars.next().map(|c| c.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

pub async fn catch_panics<F, T>(method: &str, fut: F) -> Result<T, GbError>
where
    F: std::future::Future<Output = Result<T, GbError>>,
{
    use futures_util::FutureExt;
    match std::panic::AssertUnwindSafe(fut).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => {
            let msg = crate::redact::redact(&crate::logging::panic_text(payload.as_ref()));
            tracing::error!(target: "gitvolt_core::api", method, "request panicked: {msg}");
            Err(GbError::other(format!("Internal error in {method}: {msg}")))
        }
    }
}

/// Runs gix work on the blocking pool. A `gix::Repository` is `!Sync`, so it must never be held
/// across an `.await` in `dispatch` (whose future has to be `Send`).
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, GbError> + Send + 'static) -> Result<T, GbError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| GbError::other(format!("task failed: {e}")))?
}

impl Api {
    pub fn new(cli: GitCli, launch_repo: Option<String>) -> Self {
        // A test or a harness that forgets `with_data_dir` never touches the user's data dir. No
        // writable temp dir (the app, which replaces it anyway, must not panic): a per-process one.
        let data_tmp = tempfile::tempdir().ok();
        let data_dir = data_tmp.as_ref().map(|t| t.path().to_path_buf()).unwrap_or_else(|| std::env::temp_dir().join(format!("gitvolt-data-{}", std::process::id())));
        Self {
            cli,
            requests: Arc::new(crate::log::RequestLog::new(REQUEST_LOG_CAPACITY)),
            launch_repo: launch_repo.filter(|p| !p.is_empty()),
            staging: Default::default(),
            repos: Mutex::new(HashMap::new()),
            next_id: AtomicU32::new(1),
            version: OnceCell::new(),
            lfs_version: std::sync::Mutex::new(None),
            signatures: Mutex::new(crate::signature::SignatureCache::new(SIGNATURE_CACHE_MAX)),
            history_walks: Default::default(),
            avatars: None,
            forge: None,
            url_opener: None,
            openers: None,
            chooser: None,
            default_app: None,
            opener_refresh: OPENER_REFRESH,
            open_cache: None,
            font_source: Arc::new(crate::fonts::system_families),
            font_families: tokio::sync::Mutex::new(None),
            bus: EventBus::new(),
            store: SettingsStore::in_memory(),
            ops: Arc::new(OpRegistry::default()),
            askpass: std::sync::OnceLock::new(),
            ssh_switched: Mutex::default(),
            folder_picker: None,
            home: crate::paths::home_dir(),
            scans: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            holds: Default::default(),
            log: None,
            runtime_info: "harness".into(),
            open_requests: Mutex::new(Vec::new()),
            write_guard: None,
            write_locks: Mutex::new(HashMap::new()),
            remote_tags: Default::default(),
            submodules: Default::default(),
            data_dir,
            data_tmp,
            clock: crate::journal::system_clock(),
            recovered: Mutex::default(),
            owner: Mutex::new(None),
            autostash_timeout: crate::journal::autostash::AUTOSTASH_TIMEOUT,
            app_version: env!("CARGO_PKG_VERSION").into(),
            install_kind: crate::updates::install::InstallKind::Unpackaged,
            updates: None,
        }
    }

    /// The build's own version (`GITVOLT_BUILD_VERSION`: `0.2.0+202610072046.d1d4d7d` for a
    /// local package build); `Cargo.toml`'s otherwise. Before `with_updates`, which compares it.
    pub fn with_app_version(mut self, version: impl Into<String>) -> Self {
        self.app_version = version.into();
        self
    }

    /// How this GitVolt was installed (`updates::install::detect_install_kind`).
    pub fn with_install_kind(mut self, kind: crate::updates::install::InstallKind) -> Self {
        self.install_kind = kind;
        self
    }

    /// Updates from GitHub Releases, for `cfg.kind` (also the install kind About shows).
    pub fn with_updates(mut self, cfg: crate::updates::UpdateConfig) -> Self {
        self.install_kind = cfg.kind;
        self.updates = Some(Arc::new(crate::updates::Updates::new(cfg, &self.app_version, self.bus.clone())));
        self
    }

    /// The update state back to unchecked (the harness's reset).
    pub fn reset_updates(&self) {
        if let Some(u) = &self.updates {
            u.reset();
        }
    }

    fn updates(&self) -> Result<&Arc<crate::updates::Updates>, GbError> {
        self.updates.as_ref().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Updates aren't available in this build"))
    }

    /// The automatic update check (Settings › Updates): `FIRST_CHECK_DELAY` after startup, then
    /// once a day, while the setting is on. The app spawns it; the harness and tests don't.
    pub fn update_checks(self: &Arc<Self>) -> impl std::future::Future<Output = ()> + Send + 'static {
        let updates = self.updates.clone();
        let api = Arc::downgrade(self);
        async move {
            let Some(updates) = updates else { return };
            tokio::time::sleep(crate::updates::FIRST_CHECK_DELAY).await;
            loop {
                let Some(api) = api.upgrade() else { return };
                let settings = api.store.state().settings;
                let now = api.now();
                drop(api);
                if settings.update_check
                    && updates.due(now)
                    && let Err(e) = updates.check(settings.update_prereleases, now).await
                {
                    tracing::info!(target: "gitvolt_core::updates", "the update check failed: {}", e.message);
                }
                tokio::time::sleep(crate::updates::CHECK_TICK).await;
            }
        }
    }

    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        if let Some(hub) = &self.forge {
            hub.set_cache_dir(dir.join("forge-cache"));
        }
        self.data_dir = dir;
        self.data_tmp = None;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_autostash_timeout(mut self, limit: Duration) -> Self {
        self.autostash_timeout = limit;
        self
    }

    pub fn with_clock(mut self, clock: crate::journal::Clock) -> Self {
        self.clock = clock;
        self
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    /// `<data>/tmp`, 0700: temp index files and trace2 files.
    pub(crate) fn tmp_dir(&self) -> Result<PathBuf, GbError> {
        if let Some(parent) = self.data_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::paths::private_dir(&self.data_dir)?;
        Ok(crate::paths::private_dir(&self.data_dir.join("tmp"))?)
    }

    /// `root`'s journal (its own git dir). It never recovers pending entries: that happens once
    /// per process, at the repository's first open (`recover_journals`), so a write never takes
    /// another instance's in-flight entry for a crashed one.
    pub(crate) fn journal(&self, root: &Path) -> Result<crate::journal::JournalStore, GbError> {
        let git_dir = crate::platform::fs::canonicalize(gix::open(root).map_err(crate::error::gix_err)?.git_dir())?;
        Ok(crate::journal::JournalStore::new(&self.data_dir, &git_dir, root))
    }

    /// This instance's journal owner, stamped on its pending entries (taken once, then held).
    pub(crate) fn owner(&self) -> Result<crate::journal::Owner, GbError> {
        let mut held = self.owner.lock().expect("owner poisoned");
        if held.is_none() {
            *held = Some(crate::journal::OwnerLock::acquire(&self.data_dir)?);
        }
        Ok(held.as_ref().expect("owner lock").owner.clone())
    }

    /// At a repository's first open in this process: a pending entry still in a worktree's
    /// journal means GitVolt stopped mid-operation. Every worktree's journal (the main
    /// one's too, whichever worktree opens first), once; not while one of this process's writes
    /// holds the repository's lock (the next open retries). A free lock doesn't mean no write is
    /// in flight: a push or pull releases it during its transfer. What protects such a
    /// write's pending entry is its owner: an entry whose owner still runs (this instance, or
    /// another one) is never recovered.
    fn recover_journals(&self, workdir: &Path, common_dir: &Path) {
        if self.recovered.lock().expect("recovered poisoned").contains(common_dir) {
            return;
        }
        let writes = self.writes_for(common_dir);
        let Ok(_idle) = writes.lock.try_lock() else { return };
        if !self.recovered.lock().expect("recovered poisoned").insert(common_dir.to_path_buf()) {
            return;
        }
        // Git dir → worktree root, deduped.
        let mut worktrees: std::collections::BTreeMap<PathBuf, PathBuf> = std::collections::BTreeMap::new();
        let canonical = |p: &Path| crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        // The main worktree: gix lists only the linked ones. Its git dir is the common dir.
        let main_root = gix::open(common_dir).ok().and_then(|m| m.workdir().map(Path::to_path_buf)).or_else(|| common_dir.file_name().is_some_and(|n| n == ".git").then(|| common_dir.parent().map(Path::to_path_buf)).flatten());
        if let Some(main_root) = main_root {
            worktrees.insert(canonical(common_dir), canonical(&main_root));
        }
        if let Ok(repo) = gix::open(workdir) {
            worktrees.insert(canonical(repo.git_dir()), workdir.to_path_buf());
            for wt in repo.worktrees().unwrap_or_default() {
                if let Ok(base) = wt.base() {
                    worktrees.insert(canonical(wt.git_dir()), canonical(&base));
                }
            }
        }
        let data = self.data_dir.clone();
        // The shared stash stack, newest first: records written ahead of a push that never
        // reported back find their stash by message. A stack it can't read
        // (an I/O error, or reftable, which keeps no `logs/refs/stash`) resolves nothing: an
        // empty list would drop every such record, and a stash git did store would lose its
        // banner. An absent reflog is an empty stack.
        let stashes: Option<Vec<(String, String)>> = if common_dir.join("reftable").is_dir() {
            None
        } else {
            crate::reflog::read_reflog(common_dir, "refs/stash").ok().map(|l| l.into_iter().map(|e| (e.new.to_string(), e.message)).collect())
        };
        // --- a recorded stash's commit, listed or not ---
        let objects = gix::open(common_dir).ok();
        let exists = |oid: &str| objects.as_ref().zip(gix::ObjectId::from_hex(oid.as_bytes()).ok()).is_some_and(|(r, id)| r.has_object(id));
        for (git_dir, root) in worktrees {
            let store = crate::journal::JournalStore::new(&data, &git_dir, &root);
            if let Err(e) = store.update(|j| {
                j.recover_unless(|o| o.alive(&data));
                if let Some(stashes) = &stashes {
                    j.resolve_unrecorded(stashes);
                    j.resolve_stash_moves(stashes, exists);
                }
            }) {
                tracing::warn!(target: "gitvolt_core::write", "journal recovery failed for {}: {e}", root.display());
            }
        }
        crate::journal::OwnerLock::sweep(&data);
    }

    fn running_writes(&self) -> Vec<Arc<crate::ops::OpEntry>> {
        self.ops.running().into_iter().filter(|o| !matches!(o.kind, crate::events::OpKind::Fetch | crate::events::OpKind::Clone)).collect()
    }

    /// Whether a write op (anything but a fetch or a clone) is registered: queued or running.
    pub fn writes_running(&self) -> bool {
        !self.running_writes().is_empty()
    }

    /// The app is quitting: waits up to `wait` for the running writes (every op but a fetch or
    /// a clone) to finish, then cancels the rest and gives them `WRITE_TERM_GRACE` to stop, so
    /// git can remove its locks.
    pub async fn settle_writes(&self, wait: Duration) {
        let writing = || self.running_writes();
        let deadline = Instant::now() + wait;
        while !writing().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let left = writing();
        if left.is_empty() {
            return;
        }
        for op in &left {
            op.cancel.cancel();
        }
        let deadline = Instant::now() + crate::git::WRITE_TERM_GRACE + Duration::from_millis(500);
        while !writing().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The Undo dropdown's rows. A read: the journal is loaded (a copy, the lock released)
    /// and expired in memory; the dependency check runs outside the journal's lock.
    pub(crate) fn journal_history(&self, root: &Path) -> Result<Vec<crate::journal::history::HistoryRow>, GbError> {
        let mut j = self.journal(root)?.load()?;
        let repo = gix::open(root).map_err(crate::error::gix_err)?;
        let busy = repo.state().and_then(crate::write::in_progress_name);
        j.expire(self.now());
        let blocked = j.state(busy).undo_blocked;
        Ok(j.history(busy, &blocked))
    }

    /// What Undo/Redo and the banners show; expired entries go first.
    pub(crate) fn journal_state(&self, root: &Path) -> Result<crate::journal::JournalState, GbError> {
        let store = self.journal(root)?;
        let repo = gix::open(root).map_err(crate::error::gix_err)?;
        let busy = repo.state().and_then(crate::write::in_progress_name);
        let now = self.now();
        let mut state = store.update(|j| {
            j.expire(now);
            j.state(busy)
        })?;
        // An autostash git couldn't restore (refused, conflicts, partial) stays
        // listed; once it isn't (popped or dropped from another worktree, or outside GitVolt),
        // its banner's Apply and Drop would fail, so it doesn't show. A recovery or stopped-push
        // banner is for a stash that may never have been listed: those always show. A stack it
        // can't read (reftable, an I/O error) hides nothing, as in `recover_journals`.
        use crate::journal::BannerKind;
        let common = repo.common_dir();
        let listed = (!common.join("reftable").is_dir()).then(|| crate::reflog::read_reflog(common, "refs/stash").ok()).flatten();
        if let Some(listed) = listed {
            let listed: std::collections::HashSet<String> = listed.into_iter().map(|e| e.new.to_string()).collect();
            let unrestored = |k: BannerKind| matches!(k, BannerKind::AutostashRefused | BannerKind::AutostashConflicts | BannerKind::AutostashPartial);
            state.banners.retain(|b| !unrestored(b.kind) || b.stash.as_ref().is_none_or(|oid| listed.contains(oid)));
        }
        Ok(state)
    }

    /// Holds on every live watcher of the repository (one per tab's worktree).
    pub(crate) fn watch_holds(&self, common_dir: &Path) -> Vec<crate::watch::WatchHold> {
        let ids: Vec<u32> = self.watchers.lock().expect("watchers poisoned").keys().copied().collect();
        let mine: Vec<u32> = ids.into_iter().filter(|id| self.handle(*id).is_ok_and(|h| h.common_dir == common_dir)).collect();
        let watchers = self.watchers.lock().expect("watchers poisoned");
        mine.iter().filter_map(|id| watchers.get(id)).map(|w| w.hold()).collect()
    }

    /// The harness's reset: every queue cleared, every journal gone.
    #[cfg(any(test, feature = "testing"))]
    pub fn reset_writes(&self) {
        for w in self.write_locks.lock().expect("write locks poisoned").values() {
            w.queue.clear();
            w.queue.resume();
        }
        self.recovered.lock().expect("recovered poisoned").clear();
        let _ = std::fs::remove_dir_all(self.data_dir.join("journal"));
    }

    pub fn with_write_guard(mut self, guard: WriteGuard) -> Self {
        self.write_guard = Some(guard);
        self
    }

    /// Every write asks this first (`run_write`, `remove_index_lock`).
    pub(crate) fn check_write(&self, common_dir: &Path) -> Result<(), GbError> {
        match &self.write_guard {
            Some(guard) => guard(common_dir),
            None => Ok(()),
        }
    }

    /// A later launch's path (the single-instance guard): queued for `takeOpenRequests`,
    /// then announced as `openRequested`. The UI takes the queue on that event and once at boot,
    /// so a path forwarded before the page listened (startup, a reload) still opens, and once.
    pub fn request_open(&self, path: String) {
        {
            let mut queue = self.open_requests.lock().expect("open requests poisoned");
            if queue.len() >= MAX_OPEN_REQUESTS {
                queue.remove(0);
            }
            queue.push(path.clone());
        }
        self.bus.emit(AppEvent::OpenRequested { path });
    }

    /// Takes (and clears) the queued `request_open` paths, oldest first.
    pub fn take_open_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.open_requests.lock().expect("open requests poisoned"))
    }

    pub fn with_folder_picker(mut self, picker: FolderPicker) -> Self {
        self.folder_picker = Some(picker);
        self
    }

    /// The home `suggestReposFolder` looks in (the user's own unless changed; the harness's is
    /// a temp dir).
    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    /// Drops every cached `scanRepos` result (the harness's reset).
    pub fn forget_scans(&self) {
        self.scans.lock().expect("scans poisoned").clear();
    }

    /// One folder's scan: absolute roots only, cached per root unless `refresh`.
    async fn scan_root(&self, root: String, refresh: bool) -> Result<Vec<ScannedRepo>, GbError> {
        if !Path::new(&root).is_absolute() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("not an absolute folder: {root}")));
        }
        if !refresh && let Some(hit) = self.scans.lock().expect("scans poisoned").get(&root).cloned() {
            return Ok(hit);
        }
        let dir = PathBuf::from(&root);
        let found = blocking(move || Ok(crate::scan::scan_repos(&dir))).await?;
        self.scans.lock().expect("scans poisoned").insert(root, found.clone());
        Ok(found)
    }

    /// git's version, checked against `MIN_GIT` once and cached for the process lifetime.
    pub(crate) async fn git_version(&self) -> Result<(u32, u32, u32), GbError> {
        self.version.get_or_try_init(|| self.cli.check_version()).await.copied()
    }

    /// The custom editor (the settings' Custom command, the repo's own over the profile's),
    /// built for the worktree `root` (its `{repo}`). Its program is looked up on the login
    /// shell's `PATH` when that's been captured, else the app's.
    async fn custom_opener(&self, h: &RepoHandle, root: &Path) -> Result<Opener, GbError> {
        let profile = self.store.active_profile();
        let own = profile.repos.get(&h.workdir.display().to_string()).and_then(|r| r.editor.clone());
        let Some(EditorChoice::Custom { template }) = own.or(profile.editor) else {
            return Err(GbError::new(GbErrorKind::InvalidInput, "no custom editor command is set"));
        };
        let captured = self.cli.child_env().await;
        let root = root.to_path_buf();
        blocking(move || {
            let mut env = DetectEnv::from_system();
            if let Some(path) = captured.as_ref().and_then(|vars| vars.iter().find(|(k, _)| k == "PATH")).map(|(_, v)| v.clone()) {
                env.path = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
            }
            template_opener(CUSTOM_ID, "Custom", &template, root, &env)
        })
        .await
    }

    /// The "Open in…" list. The `custom` entry is in it only when the Custom editor is the
    /// effective setting: the repository's own at `workdir`, else the profile's.
    async fn list_openers(&self, workdir: Option<String>) -> Result<serde_json::Value, GbError> {
        let mut list: Vec<OpenerPayload> = self.openers(false).await?.iter().map(Opener::payload).collect();
        let profile = self.store.active_profile();
        let own = workdir.and_then(|w| profile.repos.get(&w).and_then(|r| r.editor.clone()));
        if matches!(own.or(profile.editor), Some(EditorChoice::Custom { .. })) {
            let at = list.iter().position(|o| o.kind != OpenerKind::Editor).unwrap_or(list.len());
            list.insert(at, OpenerPayload { id: CUSTOM_ID.into(), name: "Custom".into(), kind: OpenerKind::Editor });
        }
        if self.default_app.is_some() {
            // After the editors, before the file manager: it opens the file, not its folder.
            let at = list.iter().position(|o| o.kind != OpenerKind::Editor).unwrap_or(list.len());
            list.insert(at, OpenerPayload { id: DEFAULT_APP_ID.into(), name: "Default app".into(), kind: OpenerKind::DefaultApp });
        }
        if self.chooser.is_some() {
            list.push(OpenerPayload { id: CHOOSER_ID.into(), name: "Other…".into(), kind: OpenerKind::Chooser });
        }
        to_json(list)
    }

    /// Pushes the Gravatar on/off setting to the avatar provider.
    fn apply_avatar_setting(&self, on: bool) {
        if let Some(p) = &self.avatars {
            p.set_enabled(on);
        }
    }

    pub fn ops(&self) -> &Arc<OpRegistry> {
        &self.ops
    }

    pub fn askpass(&self) -> Option<&Arc<AskpassServer>> {
        self.askpass.get()
    }

    /// Starts the askpass socket in `dir`. `exe` is the binary git runs as askpass.
    /// A second call keeps the first server.
    pub async fn start_askpass(&self, dir: &Path, exe: PathBuf) -> std::io::Result<()> {
        if self.askpass.get().is_some() {
            return Ok(());
        }
        let server = AskpassServer::start(dir, exe, self.ops.clone(), self.bus.clone()).await?;
        // An HTTPS prompt's "Use SSH instead" asks the forge for the project's SSH URL first.
        if let Some(hub) = self.forge.clone() {
            let store = self.store.clone();
            server.set_forge_ssh_url(Arc::new(move |url: String| {
                let (hub, store) = (hub.clone(), store.clone());
                Box::pin(async move { hub.ssh_clone_url(&store, &url).await })
            }));
        }
        if let Err(extra) = self.askpass.set(server) {
            extra.close();
        }
        Ok(())
    }

    /// Environment for a network command belonging to `op`: askpass's (none if askpass isn't
    /// running: git then fails a prompt at once, `GIT_TERMINAL_PROMPT=0`), and for a GitVolt-started
    /// (non-interactive) op, `GCM_INTERACTIVE=never` too, so Git Credential Manager never shows
    /// its own prompt for a background fetch either.
    pub(crate) fn net_env(&self, op: OpId) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let mut env = self.askpass.get().map(|s| s.env_for(Some(op))).unwrap_or_default();
        if self.ops.get(op).is_some_and(|e| !e.interactive) {
            env.push(("GCM_INTERACTIVE".into(), "never".into()));
        }
        env
    }

    pub fn with_store(mut self, store: Arc<SettingsStore>) -> Self {
        self.store = store;
        self.apply_profile_git_config();
        self
    }

    /// Applies the active profile's extra gitconfig to every git command: after
    /// loading the store, and whenever the profile (or which one is active) changes.
    fn apply_profile_git_config(&self) {
        let inc = self.store.active_profile().extra_gitconfig.filter(|p| !p.trim().is_empty()).map(PathBuf::from);
        self.cli.set_include_path(inc);
    }

    pub fn store(&self) -> &Arc<SettingsStore> {
        &self.store
    }

    pub fn with_avatars(mut self, provider: Arc<dyn AvatarProvider>) -> Self {
        self.avatars = Some(provider);
        self
    }

    /// The forge connector and token store (gitvolt-forge's `Forge` and `SystemTokenStore` in
    /// the app; the fake forge's and a temp file in the harness).
    pub fn with_forge(mut self, connector: Arc<dyn crate::forge::ForgeConnector>, tokens: Arc<dyn crate::forge::TokenStore>) -> Self {
        let hub = crate::forge::hub::ForgeHub::new(connector, tokens, self.clock.clone());
        // The MR/PR cache across restarts, in the data dir: `with_data_dir` moves it.
        hub.set_cache_dir(self.data_dir.join("forge-cache"));
        self.forge = Some(Arc::new(hub));
        self
    }

    /// Harness reset: forgets cached providers, statuses and projects.
    pub fn forge_reset(&self) {
        if let Some(h) = &self.forge {
            h.reset();
        }
    }

    pub(crate) fn forge_hub(&self) -> Result<&Arc<crate::forge::hub::ForgeHub>, GbError> {
        self.forge.as_ref().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Forge accounts aren't available here"))
    }

    pub fn with_url_opener(mut self, opener: UrlOpener) -> Self {
        self.url_opener = Some(opener);
        self
    }

    /// Where `fontFamilies` gets its list (the harness: a fixed one, so tests don't depend on the
    /// machine's fonts).
    pub fn with_font_source(mut self, source: Arc<dyn Fn() -> Vec<crate::fonts::FontFamily> + Send + Sync>) -> Self {
        self.font_source = source;
        self
    }

    /// The font families, listed on the blocking pool on first use (or `refresh`), then cached.
    async fn font_families(&self, refresh: bool) -> Result<Arc<Vec<crate::fonts::FontFamily>>, GbError> {
        let mut cached = self.font_families.lock().await;
        if let Some(list) = cached.as_ref().filter(|_| !refresh) {
            return Ok(list.clone());
        }
        let source = self.font_source.clone();
        let list = Arc::new(tokio::task::spawn_blocking(move || source()).await.map_err(|e| GbError::other(format!("couldn't list the fonts: {e}")))?);
        *cached = Some(list.clone());
        Ok(list)
    }

    pub fn with_openers(mut self, detect: Arc<dyn Fn() -> Vec<Opener> + Send + Sync>, launcher: Launcher) -> Self {
        self.openers = Some(Arc::new(OpenerSource { detect, launcher, found: Mutex::new(None), refreshing: std::sync::atomic::AtomicBool::new(false) }));
        self
    }

    pub fn with_chooser(mut self, chooser: Chooser) -> Self {
        self.chooser = Some(chooser);
        self
    }

    pub fn with_default_app(mut self, default_app: DefaultApp) -> Self {
        self.default_app = Some(default_app);
        self
    }

    /// Where "Open in…" writes old versions (the app's `~/.cache/gitvolt/open`). Without one,
    /// only working-tree files can be opened.
    pub fn with_open_cache(mut self, dir: PathBuf) -> Self {
        self.open_cache = Some(dir);
        self
    }

    pub fn with_opener_refresh(mut self, every: Duration) -> Self {
        self.opener_refresh = every;
        self
    }

    pub fn events(&self) -> &EventBus {
        &self.bus
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.bus.subscribe()
    }

    pub fn command_log(&self) -> &Arc<CommandLog> {
        self.cli.log()
    }

    pub fn with_log_handle(mut self, handle: crate::logging::LogHandle) -> Self {
        self.log = Some(handle);
        self
    }

    pub fn with_runtime_info(mut self, info: impl Into<String>) -> Self {
        self.runtime_info = info.into();
        self
    }

    /// A JSON request's reply (`call`, for one whose reply is bytes, is refused).
    pub async fn dispatch(&self, req: Request) -> Result<serde_json::Value, GbError> {
        match self.call(req).await? {
            Reply::Json(v) => Ok(v),
            Reply::Bytes(_) => Err(GbError::new(GbErrorKind::InvalidInput, "this request's reply is bytes, not JSON")),
        }
    }

    /// Every request, with panics turned into `GbError::Other`; the panic hook
    /// (logging::install_panic_hook) has already logged it with a backtrace.
    pub async fn call(&self, req: Request) -> Result<Reply, GbError> {
        let debug = format!("{req:?}");
        let method = name_in(&debug);
        let write = req.is_write();
        // The Debug tools' own traffic (the logs' 1 s polls, the log file's line per action) would
        // drown the request log.
        let record = !matches!(req, Request::CommandLog | Request::RequestLog | Request::LogFrontend { .. });
        let started = Instant::now();
        let started_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
        // Boxed: `dispatch_inner` holds every request's future, so inline it would make each
        // caller's future (a Tauri command's, a test's) as large as the largest request's.
        let (res, commands) = crate::log::with_command_scope(catch_panics(&method, Box::pin(self.call_inner(req)))).await;
        if record {
            self.record_request(&method, &debug, started, started_ms, &res, commands);
        }
        // A failed write is logged (the UI's log only says its menu row ran).
        if write && let Err(e) = &res {
            self.log_write_failure(&method, &debug, e);
        }
        res
    }

    /// The request log: the ring the Debug modal's Requests tab reads.
    pub fn request_log(&self) -> &Arc<crate::log::RequestLog> {
        &self.requests
    }

    /// One request in the request log: its method, identifying params (`params_summary`: no
    /// token, body or content), timing, outcome and the git commands it ran.
    fn record_request(&self, variant: &str, debug: &str, started: Instant, started_ms: i64, res: &Result<Reply, GbError>, commands: Vec<u64>) {
        let err = res.as_ref().err();
        self.requests.push(crate::log::RequestLogEntry {
            id: self.requests.next_id(),
            method: wire_method(variant),
            params: crate::log::params_summary(debug),
            started_ms,
            duration_ms: started.elapsed().as_micros() as f64 / 1000.0,
            error: err.map(|e| e.kind),
            error_message: err.map(|e| crate::log::truncate_utf8(&crate::redact::redact(&e.message), REQUEST_ERROR_LIMIT).to_string()),
            commands,
        });
    }

    /// One WARN line per failed write, with the method as the UI sends it, the
    /// error's kind and its message (paths relative to the repository, redacted). A Cancel is
    /// the user's own: INFO.
    fn log_write_failure(&self, variant: &str, debug: &str, e: &GbError) {
        let (method, kind) = (wire_method(variant), format!("{:?}", e.kind));
        let (repo, worktree) = write_scope(debug);
        let handle = repo.and_then(|id| self.handle(id).ok());
        let roots: Vec<PathBuf> = worktree.into_iter().chain(handle.as_ref().map(|h| h.workdir.clone())).collect();
        let message = relative_message(crate::log::truncate_utf8(&e.message, crate::log::STDERR_LOG_LIMIT), &roots, handle.as_ref().map(|h| h.common_dir.as_path()));
        if e.kind == GbErrorKind::Cancelled {
            tracing::info!(target: "gitvolt_core::write", method = %method, kind = %kind, "write cancelled: {message}");
        } else {
            tracing::warn!(target: "gitvolt_core::write", method = %method, kind = %kind, "write failed: {message}");
        }
    }

    async fn call_inner(&self, req: Request) -> Result<Reply, GbError> {
        match req {
            Request::BlobBytes { repo, path, side } => {
                let h = self.handle(repo)?;
                let side = self.resolve_side(&h, &path, side).await?;
                let repo = h.repo.clone();
                blocking(move || crate::blob::raw_bytes(&repo.to_thread_local(), &path, &side, crate::diff::MAX_FORCED_BYTES)).await.map(Reply::Bytes)
            }
            req => self.dispatch_inner(req).await.map(Reply::Json),
        }
    }

    async fn dispatch_inner(&self, req: Request) -> Result<serde_json::Value, GbError> {
        match req {
            Request::BlobBytes { .. } => unreachable!("answered by call_inner"),
            Request::LogFrontend { level, message, stack } => {
                crate::logging::log_frontend(level, &message, stack.as_deref());
                to_json(())
            }
            Request::SetDebugLogging { debug } => {
                if let Some(h) = &self.log {
                    h.set_debug(debug)?;
                }
                to_json(())
            }
            Request::LogsDir => to_json(self.log.as_ref().map(|h| h.dir().display().to_string())),
            Request::Diagnostics { ui } => {
                let git_version = self.cli.check_version().await.ok();
                to_json(crate::diagnostics::format(&crate::diagnostics::DiagnosticsInput {
                    app_version: &self.app_version,
                    runtime: &self.runtime_info,
                    git_version,
                    os: crate::diagnostics::os_description(),
                    session: crate::diagnostics::session_description(),
                    ui: &ui,
                }))
            }
            Request::OpenLogsFolder => {
                let dir = self.log.as_ref().map(|h| h.dir().to_path_buf()).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "no log folder in this build"))?;
                let launcher = self.openers.as_ref().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "opening folders isn't available here"))?.launcher.clone();
                let find = |list: &[Opener]| list.iter().find(|o| o.kind == OpenerKind::FileManager).cloned();
                let manager = match find(&self.openers(false).await?) {
                    Some(o) => o,
                    None => find(&self.openers(true).await?).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "no file manager on this machine"))?,
                };
                let cmd = manager.command(&dir, None);
                blocking(move || launcher(&cmd)).await?;
                to_json(())
            }
            Request::OpenRepo { path } => to_json(self.open_repo(&path).await?),
            Request::Graph { repo, limit, pin, rescan, active, view, since } => {
                let h = self.handle(repo)?;
                let mut opts = self.build_options(&h, limit, pin, active, view).await?;
                // The watcher keeps the worktree shown responsive (the others throttled).
                h.wip.set_active(opts.active.as_deref().unwrap_or(&h.workdir));
                // A watch being set up (the tab just opened or shown again): its first status
                // stands in for this build's.
                if !rescan.unwrap_or(false) {
                    self.watch_settled(repo).await;
                }
                opts.rescan = rescan.unwrap_or(false) || !self.status_is_watched(repo);
                let (payload, texts) = build_graph_with_text(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts).await?;
                {
                    // Find searches this window now; the path index carries over (find.rs).
                    let mut snapshot = h.snapshot.lock().expect("snapshot poisoned");
                    let next = crate::find::FindSnapshot::new(texts, snapshot.as_deref());
                    *snapshot = Some(Arc::new(next));
                }
                match since {
                    Some(since) => h.graphs.reply(payload, since).map_err(|e| GbError::other(format!("serialize: {e}"))),
                    None => to_json(payload),
                }
            }
            // --- branch presets ---
            Request::GraphReveal { repo, limit, pin, active, view, key, below } => {
                let h = self.handle(repo)?;
                let opts = self.build_options(&h, limit, pin, active, Some(view)).await?;
                to_json(crate::snapshot::reveal_graph(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts, &key, below).await?)
            }
            Request::BranchPresetPreview { repo, limit, pin, view } => {
                let h = self.handle(repo)?;
                let opts = self.build_options(&h, limit, pin, None, Some(view)).await?;
                to_json(crate::snapshot::preview_graph(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts).await?)
            }
            Request::GraphHiddenOwner { repo, limit, pin, active, view, sha } => {
                let h = self.handle(repo)?;
                let opts = self.build_options(&h, limit, pin, active, Some(view)).await?;
                to_json(crate::snapshot::hidden_owner(h.repo.clone(), h.workdir.clone(), self.cli.clone(), opts, &sha).await?)
            }
            // --- end branch presets ---
            Request::FindText { repo, query } => to_json(self.find_text(repo, &query)?),
            Request::FindPaths { repo, query } => to_json(self.find_paths(repo, &query).await?),
            Request::LocateCommit { repo, sha } => to_json(self.locate_commit(repo, &sha).await?),
            Request::SearchHistory { repo, query } => to_json(self.search_history(repo, &query).await?),
            Request::CommandLog => to_json(self.cli.log().entries()),
            Request::RequestLog => to_json(self.requests.entries()),
            Request::LaunchRepo => to_json(&self.launch_repo),
            Request::TakeOpenRequests => to_json(self.take_open_requests()),
            Request::CommitMessage { repo, id } => {
                let h = self.handle(repo)?;
                to_json(blocking(move || read_commit_message(&h.repo.to_thread_local(), &id)).await?)
            }
            Request::CommitDetails { repo, id } => {
                let h = self.handle(repo)?;
                let id = parse_oid(&id)?;
                to_json(blocking(move || commit_details(&h.repo.to_thread_local(), id)).await?)
            }
            Request::Remotes { repo } => {
                let h = self.handle(repo)?;
                to_json(remotes(&h.repo.to_thread_local()))
            }
            Request::FileList { repo, spec } => {
                let h = self.handle(repo)?;
                // The active tab's watcher keeps its worktrees' WIP lists: no git process,
                // and no worktree lookup either (only a watched worktree's lists are kept). A
                // covered worktree's first read computes and keeps them.
                if let DiffSpec::Wip { worktree, staged } = &spec
                    && self.status_is_watched(repo)
                    && h.wip.covered(Path::new(worktree))
                {
                    let lists = match h.wip.fresh_lists(Path::new(worktree)) {
                        Some(l) => l,
                        None => {
                            // One computation for requests at once (a WIP row's two lists).
                            let _computing = h.wip.list_read(Path::new(worktree)).await;
                            match h.wip.fresh_lists(Path::new(worktree)) {
                                Some(l) => l,
                                None => crate::watch::read_and_keep_lists(&h.repo, &self.cli, &h.wip, &crate::platform::fs::canonicalize(Path::new(worktree))?).await?,
                            }
                        }
                    };
                    // Read: an inactive worktree's watcher keeps them current while they are.
                    h.wip.mark_served(Path::new(worktree));
                    return to_json(if *staged { &*lists.staged } else { &*lists.unstaged });
                }
                let wt = match &spec {
                    DiffSpec::Worktree { worktree, .. } | DiffSpec::Wip { worktree, .. } => Some(self.worktree_dir(&h, worktree).await?),
                    DiffSpec::Commit { .. } | DiffSpec::Compare { .. } => None,
                };
                to_json(file_list(&h.repo, &self.cli, &h.workdir, &spec, wt.as_deref()).await?)
            }
            Request::DiffContents { repo, path, old, new, force, old_path } => {
                let h = self.handle(repo)?;
                let old = self.resolve_side(&h, &path, old).await?;
                let new = self.resolve_side(&h, &path, new).await?;
                let (repo, p, o, n) = (h.repo.clone(), path.clone(), old.clone(), new.clone());
                let mut c = blocking(move || diff_contents_renamed(&repo.to_thread_local(), &p, old_path.as_deref(), &o, &n, force)).await?;
                // A binary shows as a capped hex dump: no large-file prompt, whatever its size.
                crate::hex::ungate_binary(&h.repo, &self.cli, &h.workdir, &path, &old, &new, &mut c).await?;
                to_json(c)
            }
            Request::HexDump { repo, path, old, new } => {
                let h = self.handle(repo)?;
                let old = self.resolve_side(&h, &path, old).await?;
                let new = self.resolve_side(&h, &path, new).await?;
                to_json(crate::hex::hex_dump(&h.repo, &self.cli, &h.workdir, &path, old, new, crate::hex::HEX_CAP).await?)
            }
            Request::TreeFiles { repo, id } => {
                let h = self.handle(repo)?;
                let id = parse_oid(&id)?;
                to_json(blocking(move || tree_files(&h.repo.to_thread_local(), id)).await?)
            }
            Request::WorktreeFiles { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(blocking(move || crate::tree::worktree_files(&root)).await?)
            }
            Request::WorktreePathKind { repo, worktree, path } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(blocking(move || crate::tree::path_kind(&root, &path)).await?)
            }
            Request::PeekRepo { path } => to_json(blocking(move || crate::details::peek_repo(Path::new(&path))).await?),
            Request::Signature { repo, id } => {
                let h = self.handle(repo)?;
                let id = parse_oid(&id)?;
                let cache_key = (h.repo.git_dir().to_path_buf(), id);
                let (repo_handle, include) = (h.repo.clone(), self.cli.include_path());
                let stamp = blocking(move || {
                    let repo = repo_handle.to_thread_local();
                    Ok(crate::signature::config_stamp(repo.git_dir(), repo.common_dir(), include.as_deref(), crate::signature::config_files(&repo)))
                })
                .await?;
                if let Some(s) = self.signatures.lock().expect("signatures poisoned").get(&cache_key, &stamp) {
                    return to_json(s);
                }
                let signed = parse_commit(&read_commit(&h.repo.to_thread_local(), id)?)?.signed;
                let s = signature_status(&self.cli, &h.workdir, &self.tmp_dir()?, id, signed).await?;
                self.signatures.lock().expect("signatures poisoned").put(cache_key, s.clone(), stamp);
                to_json(s)
            }
            Request::Avatar { email, repo, name } => {
                // --- the forges first ---
                // Only the asking tab's own forge: the email never goes to an unrelated account.
                let forge_avatars = self.store.state().settings.forge_avatars;
                if forge_avatars
                    && let (Some(hub), Some(repo)) = (&self.forge, repo)
                    && let Ok(h) = self.handle(repo)
                    && let Some(found) = hub.avatar(&self.store, &self.forge_remotes_of(&h), &email).await
                {
                    return to_json(Some(found));
                }
                // No Gravatar can exist for a GitHub noreply address; the steps after still run.
                let noreply = crate::avatar::is_github_noreply(&email);
                let gravatar = match &self.avatars {
                    Some(p) if !noreply => p.avatar(&email).await,
                    _ => Ok(None),
                };
                if let Ok(Some(found)) = gravatar {
                    return to_json(Some(found));
                }
                // --- GitHub commit-author avatars: last, the repo's forge project (then by name) ---
                if forge_avatars
                    && let (Some(hub), Some(repo)) = (&self.forge, repo)
                    && let Ok(h) = self.handle(repo)
                    && let Some(found) = hub.author_avatar(&self.store, &self.forge_remotes_of(&h), &email, name.as_deref()).await
                {
                    return to_json(Some(found));
                }
                // --- end GitHub commit-author avatars ---
                // Account-less, for an `<id>+<login>` noreply address: GitHub's picture by the id
                // alone. Both settings must be on: it asks a forge, and it loads an avatar.
                if forge_avatars
                    && crate::avatar::github_noreply_id(&email).is_some()
                    && let Some(p) = &self.avatars
                    && let Ok(Some(found)) = p.github_noreply_avatar(&email).await
                {
                    return to_json(Some(found));
                }
                to_json(gravatar?)
            }
            Request::ForgeAvatarImage { url } => {
                let settings = self.store.state().settings;
                match &self.forge {
                    Some(hub) if settings.forge_avatars => to_json(hub.avatar_at(&self.store, &url, settings.gravatar).await),
                    _ => to_json(Option::<AvatarPayload>::None),
                }
            }
            Request::ForgeImage { repo, url, user_allowed } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.image(&self.store, &list, &url, user_allowed).await?)
            }
            Request::ForgeVideo { repo, url, user_allowed } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.video(&self.store, &list, &url, user_allowed).await?)
            }
            Request::ForgeOpenVideo { repo, url, user_allowed } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                let cache = self.open_cache.clone().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "videos can't be opened here"))?;
                let opener = self.url_opener.clone().ok_or_else(|| GbError::other("opening files isn't available here"))?;
                let (mime, base64) = match self.forge_hub()?.video(&self.store, &list, &url, user_allowed).await? {
                    crate::forge::ForgeImage::Found { mime, base64 } => (mime, base64),
                    crate::forge::ForgeImage::Missing { reason } => return Err(GbError::new(GbErrorKind::NotFound, format!("Couldn't load the video: {reason}"))),
                    _ => return Err(GbError::new(GbErrorKind::NotFound, "Couldn't load the video")),
                };
                let (key, name) = (crate::forge::image::video_key(&url), crate::forge::image::video_file_name(&url, &mime));
                let path = blocking(move || {
                    use base64::Engine;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(base64).map_err(|e| GbError::other(e.to_string()))?;
                    crate::open_copy::write_copy(&cache, &key, &name, &bytes)
                })
                .await?;
                opener(&path.to_string_lossy())?;
                to_json(())
            }
            Request::FontFamilies { refresh } => to_json(&*self.font_families(refresh).await?),
            Request::ListOpeners => self.list_openers(None).await,
            Request::ListOpenersFor { repo } => {
                let workdir = self.handle(repo)?.workdir.display().to_string();
                self.list_openers(Some(workdir)).await
            }
            Request::ValidateEditorTemplate { template } => {
                let captured = self.cli.child_env().await;
                blocking(move || {
                    let mut env = DetectEnv::from_system();
                    if let Some(path) = captured.as_ref().and_then(|vars| vars.iter().find(|(k, _)| k == "PATH")).map(|(_, v)| v.clone()) {
                        env.path = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
                    }
                    template_opener(CUSTOM_ID, "Custom", &template, "/", &env).map(|_| ())
                })
                .await?;
                to_json(())
            }
            Request::OpenIn { repo, worktree, path, line, opener, source, fallback } => {
                let h = self.handle(repo)?;
                if line == Some(0) {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "lines start at 1"));
                }
                let unavailable = || GbError::new(GbErrorKind::InvalidInput, "opening files isn't available here");
                if opener == CHOOSER_ID {
                    let chooser = self.chooser.clone().ok_or_else(unavailable)?;
                    let root = self.worktree_dir(&h, &worktree).await?;
                    let target = self.open_in_file(&h, &root, &path, source, fallback).await?;
                    blocking(move || chooser(&target)).await?;
                    return to_json(());
                }
                if opener == DEFAULT_APP_ID {
                    let default_app = self.default_app.clone().ok_or_else(unavailable)?;
                    let root = self.worktree_dir(&h, &worktree).await?;
                    let target = self.open_in_file(&h, &root, &path, source, fallback).await?;
                    // A folder's own handler is the file manager, which "Show in" already is.
                    if target.is_dir() {
                        return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is a folder")));
                    }
                    // Never a file the OS would run (SECURITY.md), by its shown name and by what
                    // it resolves to; an old version's copy by the name it's shown under.
                    blocking(move || {
                        crate::openers::default_app::check_not_a_program(Path::new(&path), &target)?;
                        default_app(&target)
                    })
                    .await?;
                    return to_json(());
                }
                let launcher = self.openers.as_ref().ok_or_else(unavailable)?.launcher.clone();
                let root = self.worktree_dir(&h, &worktree).await?;
                let o = if opener == CUSTOM_ID {
                    self.custom_opener(&h, &root).await?
                } else {
                    // An id the cached list doesn't have (installed since): detect again once.
                    let find = |list: &[Opener]| list.iter().find(|o| o.id == opener).cloned();
                    match find(&self.openers(false).await?) {
                        Some(o) => o,
                        None => find(&self.openers(true).await?).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("no opener {opener:?} on this machine")))?,
                    }
                };
                // A file manager that can show the file selected (File Explorer) gets the file
                // while it's in the working tree; the others, or a file that's gone, its folder.
                let reveal = (o.kind == OpenerKind::FileManager).then(|| worktree_file(&root, &path).ok().filter(|f| f.is_file()).and_then(|f| o.reveal_command(&f))).flatten();
                let target = match o.kind {
                    OpenerKind::FileManager => folder_target(&root, &path)?,
                    OpenerKind::Editor | OpenerKind::Chooser | OpenerKind::DefaultApp => self.open_in_file(&h, &root, &path, source, fallback).await?,
                };
                if o.kind == OpenerKind::Editor {
                    // Editors start with the login shell's environment, which the
                    // launcher reads once captured; wait for the capture (bounded, and at most once).
                    let _ = self.cli.child_env().await;
                }
                let cmd = reveal.unwrap_or_else(|| o.command(&target, line));
                blocking(move || launcher(&cmd)).await?;
                to_json(())
            }
            Request::OpenUrl { url } => {
                validate_web_url(&url)?;
                let opener = self.url_opener.clone().ok_or_else(|| GbError::other("opening links isn't available here"))?;
                // Off the runtime's workers: Windows's waits for the shell to start the handler.
                blocking(move || opener(&url)).await?;
                to_json(())
            }
            Request::LoadState => {
                self.apply_profile_git_config();
                let mut state = self.store.state();
                state.profile.migrate_repos_folders(self.home.as_deref());
                self.apply_avatar_setting(state.settings.gravatar);
                to_json(state)
            }
            Request::SaveSettings { settings } => {
                self.apply_avatar_setting(settings.gravatar);
                self.store.save_settings(settings);
                to_json(())
            }
            Request::SaveProfile { profile } => {
                self.store.save_profile(*profile)?;
                self.apply_profile_git_config();
                to_json(())
            }
            Request::CreateProfile { name, color } => to_json(self.store.create_profile(&name, &color)?),
            Request::SwitchProfile { id } => {
                let mut st = self.store.switch_profile(&id)?;
                st.profile.migrate_repos_folders(self.home.as_deref());
                self.apply_profile_git_config();
                to_json(st)
            }
            Request::DeleteProfile { id } => {
                // --- its tokens go with it ---
                let gone = self.store.profile(&id);
                let left = self.store.delete_profile(&id)?;
                if let (Some(hub), Some(p)) = (&self.forge, gone) {
                    hub.forget_profile(&p).await;
                }
                to_json(left)
            }
            Request::AuthAnswer { prompt, answer } => {
                let server = self.askpass.get().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "askpass is not running"))?;
                server.answer(prompt, answer)?;
                to_json(())
            }
            Request::AuthUseSsh { prompt } => {
                let server = self.askpass.get().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "askpass is not running"))?;
                server.use_ssh(prompt)?;
                to_json(())
            }
            Request::CancelOp { op } => {
                self.ops.cancel(op);
                to_json(())
            }
            Request::Fetch { repo, background, remote, mr_head } => to_json(self.fetch_remote(repo, background, remote, mr_head).await?),
            Request::DropCompareRefs { repo } => to_json(self.drop_compare_refs(repo).await?),
            Request::AddRemote { repo, worktree, name, url } => {
                let done = crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::remotes::AddRemote { name, url }).await?;
                self.reopen_repo(repo)?;
                to_json(done)
            }
            Request::RemoveRemote { repo, worktree, name } => {
                let done = crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::remotes::RemoveRemote { name }).await;
                // The handle's config snapshot still lists it, even after a removal that failed
                // half-way. A failed reopen doesn't make the removal a failure: the handle is
                // only stale until the next one.
                if let Err(e) = self.reopen_repo(repo) {
                    tracing::warn!(target: "gitvolt_core::write", "reopening the repository after removing a remote: {e}");
                }
                to_json(done?)
            }
            Request::SwitchRemoteToSsh { repo, worktree, remote, url } => {
                let done = crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::remotes::SwitchRemoteUrl { name: remote, ssh: Some(url) }).await?;
                self.reopen_repo(repo)?;
                to_json(done)
            }
            Request::SwitchRemoteBack { repo, worktree, remote } => {
                let done = crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::remotes::SwitchRemoteUrl { name: remote, ssh: None }).await?;
                self.reopen_repo(repo)?;
                to_json(done)
            }
            Request::Submodules { repo, worktree } => to_json(self.submodules(repo, &worktree).await?),
            Request::SubmoduleUpdate { repo, worktree, path, confirm } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::UpdateSubmodules { path, confirm: confirm.unwrap_or(false) }).await?),
            Request::SubmoduleSync { repo, worktree } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::SyncSubmodules).await?),
            Request::SubmoduleAdd { repo, worktree, url, path, branch } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::AddSubmodule { url, path, branch }).await?),
            Request::SubmoduleRemove { repo, worktree, path } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::RemoveSubmodule { path }).await?),
            Request::ForgeAccounts => to_json(self.forge.as_ref().map(|f| f.accounts(&self.store)).unwrap_or_default()),
            Request::AddForgeAccount { host, kind, token, account } => to_json(self.forge_hub()?.add_account(&self.store, &host, kind, token, account).await?),
            Request::RemoveForgeAccount { host, account } => {
                self.forge_hub()?.remove_account(&self.store, &host, account).await?;
                to_json(())
            }
            Request::DetectForge { host } => {
                use crate::{forge::ForgeKind, remotes::HostKind};
                let host = crate::forge::accounts::normalize_host(&host)?;
                let by_name = crate::remotes::host_kind(&host);
                if by_name != HostKind::Generic {
                    return to_json(by_name);
                }
                let asked = self.forge_hub()?.connector().detect_host(&host).await?;
                to_json(match asked {
                    Some(ForgeKind::Forgejo) => HostKind::Forgejo,
                    Some(ForgeKind::GitLab) => HostKind::GitLab,
                    Some(ForgeKind::GitHub) => HostKind::GitHub,
                    None => HostKind::Generic,
                })
            }
            Request::ForgeTokenPage { host, kind, classic } => {
                let host = crate::forge::accounts::normalize_host(&host)?;
                crate::forge::accounts::check_kind_host(kind, &host)?;
                to_json(crate::forge::accounts::token_page_url_for(kind, &host, classic))
            }
            Request::ForgeRepoProjects { repo, refresh } => {
                let h = self.handle(repo)?;
                let list = self.forge_remotes_of(&h);
                match &self.forge {
                    Some(hub) => {
                        // A fork relationship this lookup learned (or saw change) moves the default
                        // trunk: the graph refreshes once.
                        let before = hub.cached_forks(&self.store, &list);
                        let projects = hub.repo_projects(&self.store, &list, refresh).await;
                        if hub.cached_forks(&self.store, &list) != before {
                            self.bus.emit(AppEvent::RefsUpdated { repo });
                        }
                        to_json(projects)
                    }
                    None => to_json(crate::forge::hub::RepoProjects::without_accounts(&list)),
                }
            }
            Request::ForgeProjectSettings { repo, remote } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.project_settings(&self.store, &list, &remote).await?)
            }
            Request::ForgeForks { repo, remote, page, per_page } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.forks_page(&self.store, &list, &remote, page, per_page).await?)
            }
            Request::ForgeMrList { repo, filter } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.mr_list(&self.store, &list, filter).await?)
            }
            Request::ForgeBranchMrs { repo, refs } => {
                let h = self.handle(repo)?;
                let list = self.forge_remotes_of(&h);
                // Off the async workers (it reads every ref); a failure costs only the tips (no
                // merged/closed badge this poll) and the stack-base skip, never the poll.
                let (repo_h, asked) = (h.clone(), refs.clone());
                let tips = blocking(move || crate::forge::mrs::badge_refs(&repo_h.repo.to_thread_local(), &asked)).await.unwrap_or_else(|e| {
                    tracing::warn!("forge badges: couldn't read the refs' tips: {}", e.message);
                    Default::default()
                });
                to_json(self.forge_hub()?.branch_mrs(&self.store, &list, &refs, &tips).await?)
            }
            Request::ForgeCachedMrs { repo, refs, filter } => {
                let Some(hub) = self.forge.clone() else { return to_json(None::<crate::forge::mrs::CachedMrs>) };
                let h = self.handle(repo)?;
                let list = self.forge_remotes_of(&h);
                let (repo_h, asked) = (h.clone(), refs.clone());
                let tips = blocking(move || crate::forge::mrs::badge_refs(&repo_h.repo.to_thread_local(), &asked)).await.unwrap_or_default();
                to_json(hub.cached_mrs(&self.store, &list, &refs, &tips, filter))
            }
            Request::ForgeMrDetail { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.mr_detail(&self.store, &list, number).await?)
            }
            Request::ForgeMrCard { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.mr_card(&self.store, &list, number).await?)
            }
            Request::ForgeRefresh { repo } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                self.forge_hub()?.expire_fresh(&self.store, &list).await?;
                to_json(())
            }
            Request::ForgeMrDiscussions { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.mr_discussions(&self.store, &list, number).await?)
            }
            Request::ForgeProjectByPath { repo, path } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.project_by_path(&self.store, &list, &path).await?)
            }
            Request::ForgeReply { repo, number, discussion, body } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.reply(&self.store, &list, number, crate::forge::NewNote { discussion, body }).await?)
            }
            Request::ForgeApprove { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                self.forge_hub()?.approve(&self.store, &list, number).await?;
                to_json(())
            }
            Request::ForgeRequestChanges { repo, number, body } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                self.forge_hub()?.request_changes(&self.store, &list, number, body).await?;
                to_json(())
            }
            Request::ForgeReview { repo, number, review } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.review(&self.store, &list, number, review).await?)
            }
            Request::ForgePeopleLimits { repo, remote } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.people_limits(&self.store, &list, &remote).await?)
            }
            Request::ForgeSetSubscribed { repo, number, on } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.set_subscribed(&self.store, &list, number, on).await?)
            }
            // --- comment actions ---
            Request::ForgeReact { repo, number, note, name, on } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.react(&self.store, &list, number, note, name, on).await?)
            }
            Request::ForgeEditNote { repo, number, note, body } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.edit_note(&self.store, &list, number, note, body).await?)
            }
            Request::ForgeDeleteNote { repo, number, note } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                self.forge_hub()?.delete_note(&self.store, &list, number, note).await?;
                to_json(())
            }
            Request::ForgeResolve { repo, number, discussion, resolved } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.resolve(&self.store, &list, number, discussion, resolved).await?)
            }
            // --- end comment actions ---
            // --- review comments ---
            Request::ForgeReviewDiff { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.review_diff(&self.store, &list, number).await?)
            }
            Request::ForgeReviewDrafts { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.review_drafts(&self.store, &list, number).await?)
            }
            Request::ForgeAddDraft { repo, number, comment } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.add_draft(&self.store, &list, number, comment).await?)
            }
            Request::ForgeEditDraft { repo, number, id, body } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.edit_draft(&self.store, &list, number, id, body).await?)
            }
            Request::ForgeDeleteDraft { repo, number, id } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                self.forge_hub()?.delete_draft(&self.store, &list, number, id).await?;
                to_json(())
            }
            Request::ForgeSubmitReview { repo, number, review } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.submit_review(&self.store, &list, number, review).await?)
            }
            Request::ForgeDiscardReview { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.discard_review(&self.store, &list, number).await?)
            }
            Request::ForgeCommentNow { repo, number, comment } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.comment_now(&self.store, &list, number, comment).await?)
            }
            // --- end review comments ---
            Request::ForgeMerge { repo, number, options } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                // --- dependents first, so deleting the branch can't close them ---
                let hub = self.forge_hub()?;
                let guard = hub.before_merge(&self.store, &list, number, options.delete_source_branch).await?;
                let merged = hub.merge(&self.store, &list, number, options).await;
                let merged = match merged {
                    Err(e) => Err(hub.merge_failed(&self.store, &list, &guard, e).await),
                    ok => ok,
                };
                to_json(merged?)
            }
            Request::ForgeEditMr { repo, number, edit } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.edit_mr(&self.store, &list, number, edit).await?)
            }
            Request::ForgeSetDraft { repo, number, draft } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.set_draft(&self.store, &list, number, draft).await?)
            }
            // --- auto-merge ---
            Request::ForgeSetAutoMerge { repo, number, options } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.set_auto_merge(&self.store, &list, number, options).await?)
            }
            Request::ForgeCancelAutoMerge { repo, number } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.cancel_auto_merge(&self.store, &list, number).await?)
            }
            // --- end auto-merge ---
            Request::ForgeUpdateBranch { repo, number, how, expected_sha } => {
                let list = self.forge_remotes_of(&*self.handle(repo)?);
                to_json(self.forge_hub()?.update_branch(&self.store, &list, number, how, expected_sha).await?)
            }
            Request::MergeBase { repo, a, b } => to_json(merge_base(&self.handle(repo)?.repo.to_thread_local(), &a, &b)?),
              Request::ForgeCreateContext { repo, remote, source_remote, branch, target } => {
                  let hub = self.forge_hub()?;
                  let h = self.handle(repo)?;
                  let list = self.forge_remotes_of(&h);
                  let ask = crate::forge::hub::CreateAsk { remote: &remote, source_remote: &source_remote, branch: &branch, target: &target };
                  to_json(hub.create_context(&self.store, &self.cli, &h.workdir, &list, ask).await?)
              }
              Request::ForgeSearchUsers { repo, remote, query } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.search_users(&self.store, &list, &remote, &query).await?)
              }
              Request::ForgeLabels { repo, remote, query } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.labels(&self.store, &list, &remote, &query).await?)
              }
              Request::ForgeCreateMr { repo, remote, req } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.create_mr(&self.store, &list, &remote, &req).await?)
              }
              Request::ForgeCompleteCreate { repo, remote, number, req, parts } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.complete_create(&self.store, &list, &remote, number, &req, &parts).await?)
              }
              Request::ForgeStack { repo, branches, base, base_ref } => {
                  let hub = self.forge_hub()?;
                  // Read the repository before any await: no gix handle crosses one.
                  let (list, prefills) = {
                      let h = self.handle(repo)?;
                      let r = h.repo.to_thread_local();
                      (self.forge_remotes_of(&h), crate::forge::stack::prefills(&r, &branches, &base_ref))
                  };
                  to_json(hub.stack_view(&self.store, &list, &branches, &base, prefills).await?)
              }
              Request::ForgeSyncStack { repo, branches, base } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.sync_stack(&self.store, &list, &branches, &base).await?)
              }
              Request::ForgeRetarget { repo, number, target } => {
                  let hub = self.forge_hub()?;
                  let list = self.forge_remotes_of(&*self.handle(repo)?);
                  to_json(hub.retarget_mr(&self.store, &list, number, &target).await?)
              }
            Request::Clone { url, dest } => to_json(self.clone_repo(url, dest).await?),
            Request::RepoInfo { repo } => {
                let h = self.handle(repo)?;
                to_json(crate::shelldata::repo_info(&h.repo, &h.workdir).await?)
            }
            Request::Sidebar { repo } => {
                let h = self.handle(repo)?;
                let mut s = crate::shelldata::sidebar(&h.repo, &h.workdir, &self.submodules).await?;
                crate::write::rewrites::annotate(&self.data_dir, &h.common_dir, &h.repo.to_thread_local(), &mut s.locals);
                to_json(s)
            }
            Request::LastPush { repo, remote_ref } => {
                let h = self.handle(repo)?;
                to_json(blocking(move || crate::shelldata::last_push(&h.repo, &remote_ref)).await?)
            }
            Request::AppInfo => to_json(crate::shelldata::app_info_payload(self.git_version().await?, &self.app_version, self.install_kind, self.home.as_deref())),
            Request::UpdateStatus => to_json(self.updates.as_ref().map_or(crate::updates::UpdateState::Idle, |u| u.state())),
            Request::UpdateCheck => {
                let include_pre = self.store.state().settings.update_prereleases;
                to_json(self.updates()?.check(include_pre, self.now()).await?)
            }
            Request::UpdateDownload => to_json(self.updates()?.start_download()?),
            Request::UpdateCancel => to_json(self.updates.as_ref().map_or(crate::updates::UpdateState::Idle, |u| u.cancel_download())),
            Request::UpdateInstall => to_json(self.updates()?.install().await?),
            Request::UpdateRestart => to_json(self.updates()?.restart()?),
            // The update machinery's runner starts the new process and quits this one.
            Request::RelaunchApp => {
                let updates = self.updates.as_ref().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "GitVolt can't restart itself here: start it again yourself"))?;
                to_json(updates.relaunch()?)
            }
            Request::PickFolder { start } => {
                let Some(picker) = self.folder_picker.clone() else { return to_json(Option::<String>::None) };
                let start = start.map(PathBuf::from).filter(|p| p.is_absolute());
                let picked = blocking(move || Ok(picker(start.as_deref()))).await?;
                to_json(picked.map(|p| p.display().to_string()))
            }
            Request::SaveExport { suggested_name, contents } => {
                crate::export::check(&suggested_name, &contents)?;
                let Some(picker) = self.folder_picker.clone() else { return to_json(Option::<String>::None) };
                let state = self.store.state();
                let start = state.profile.repos_folders.as_ref().and_then(|f| f.first()).or(state.profile.repos_folder.as_ref()).map(PathBuf::from).filter(|p| p.is_absolute());
                let written = blocking(move || match picker(start.as_deref()) {
                    Some(dir) => crate::export::write(&dir, &suggested_name, &contents).map(Some),
                    None => Ok(None),
                })
                .await?;
                to_json(written.map(|p| p.display().to_string()))
            }
            Request::GitIdentity { repo, worktree } => {
                let root = match (repo, worktree) {
                    (Some(repo), Some(worktree)) => {
                        let h = self.handle(repo)?;
                        Some(self.worktree_dir(&h, &worktree).await?)
                    }
                    _ => None,
                };
                to_json(crate::identity::git_identity(&self.cli, root.as_deref()).await?)
            }
            Request::ScanRepos { root, refresh } => to_json(self.scan_root(root, refresh).await?),
            Request::ScanFolders { roots, refresh } => {
                let mut seen = std::collections::HashSet::new();
                let roots: Vec<String> = roots.into_iter().filter(|r| seen.insert(r.clone())).collect();
                let scans = futures_util::future::join_all(roots.into_iter().map(|r| self.scan_root(r, refresh))).await;
                to_json(crate::scan::merge_scans(scans.into_iter().filter_map(Result::ok)))
            }
            Request::SuggestReposFolder => to_json(crate::scan::suggest_repos_folder(self.home.as_deref())),
            Request::WatchRepo { repo } => {
                self.watch_repo(repo).await?;
                to_json(())
            }
            Request::UnwatchRepo { repo } => {
                self.unwatch_repo(repo);
                to_json(())
            }
            Request::UnwatchAll => {
                self.unwatch_all();
                to_json(())
            }
            Request::RecheckRepo { repo } => {
                self.recheck_repo(repo).await;
                to_json(())
            }
            Request::HoldRepo { holder, repo } => {
                self.hold_repo(holder, repo);
                to_json(())
            }
            Request::ReleaseRepo { holder } => {
                self.release_repo(&holder);
                to_json(())
            }
            Request::ReleaseAll => {
                self.release_all();
                to_json(())
            }
            Request::QueueState { repo } => to_json(self.repo_writes(&*self.handle(repo)?).queue.state()),
            Request::QueueRemove { repo, id } => to_json(self.repo_writes(&*self.handle(repo)?).queue.remove(id)),
            Request::QueueResume { repo } => {
                self.repo_writes(&*self.handle(repo)?).queue.resume();
                to_json(())
            }
            Request::QueueClear { repo } => {
                self.repo_writes(&*self.handle(repo)?).queue.clear();
                to_json(())
            }
            // --- Undo / redo ---
            Request::Undo { repo, worktree, entry, confirm, confirm_autostash, without_index, confirm_discard } => to_json(crate::journal::undo::undo_or_redo(self, repo, &worktree, crate::journal::undo::Direction::Undo, entry, confirm.unwrap_or_default(), confirm_autostash.unwrap_or(false), without_index.unwrap_or(false), confirm_discard.unwrap_or(false)).await?),
            Request::Redo { repo, worktree, entry, confirm_autostash, without_index } => to_json(crate::journal::undo::undo_or_redo(self, repo, &worktree, crate::journal::undo::Direction::Redo, entry, Default::default(), confirm_autostash.unwrap_or(false), without_index.unwrap_or(false), false).await?),
            Request::UndoEntry { repo, worktree, entry, confirm_autostash } => to_json(crate::journal::undo::undo_out_of_order(self, repo, &worktree, entry, confirm_autostash.unwrap_or(false)).await?),
            Request::JournalHistory { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(self.journal_history(&root)?)
            }
            Request::JournalState { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(self.journal_state(&root)?)
            }
            // --- Autostash banners ---
            Request::ApplyKeptStash { repo, worktree, entry, without_index, confirm_autostash } => to_json(crate::journal::autostash::apply_kept(self, repo, &worktree, entry, without_index.unwrap_or(false), confirm_autostash.unwrap_or(false)).await?),
            Request::DismissBanner { repo, worktree, entry, drop_stash } => to_json(crate::journal::autostash::dismiss(self, repo, &worktree, entry, drop_stash.unwrap_or(false)).await?),
            // --- The pause ---
            Request::SettlePaused { repo, worktree } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::SettleIntent).await?),
            Request::CreateBranch { repo, worktree, name, start, start_ref, checkout, expect, confirm_autostash } => {
                let confirm = crate::write::types::Confirm { autostash: confirm_autostash.unwrap_or(false) };
                to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::branch::CreateBranch { name, start, start_ref, checkout, confirm }).await?)
            }
            Request::RenameBranch { repo, worktree, from, to, expect } => to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::branch::RenameBranch { from, to }).await?),
            Request::SetUpstream { repo, worktree, branch, upstream } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::branch::SetUpstream { branch, upstream }).await?),
            // --- conflicted files ---
            Request::ConflictFile { repo, worktree, path } => to_json(crate::write::conflict::conflict_file(self, repo, &worktree, path).await?),
            Request::FileHistory { repo, worktree, path, rev, skip, limit } => to_json(crate::history::file_history(self, repo, &worktree, path, rev, skip, limit).await?),
            Request::FileHistoryClose { repo, worktree, path, rev } => {
                self.history_walks.close(repo, worktree, path, rev);
                to_json(())
            }
            Request::Blame { repo, worktree, rev, path } => to_json(crate::history::blame(self, repo, &worktree, rev, path).await?),
            Request::RestoreFile { repo, worktree, sha, path, confirm } => to_json(crate::write::restore::restore_file(self, repo, &worktree, sha, path, confirm.unwrap_or(false)).await?),
            Request::LfsStatus { repo, recheck } => {
                let h = self.handle(repo)?;
                let r = h.repo.clone();
                let used = blocking(move || Ok(crate::lfs::uses_lfs(&r.to_thread_local()))).await?;
                let cached = if recheck.unwrap_or(false) { None } else { self.lfs_version.lock().unwrap_or_else(|e| e.into_inner()).clone() };
                let version = match cached {
                    Some(v) => v,
                    None => {
                        let v = crate::lfs::installed(&self.cli, &h.workdir).await;
                        *self.lfs_version.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
                        v
                    }
                };
                let patterns = crate::lfs::top_patterns(&h.workdir);
                // A fresh read of the config: `git lfs install` may have run since the repo opened.
                let filter = gix::open(&h.workdir).is_ok_and(|r| crate::lfs::filter_configured(&r));
                to_json(crate::lfs::LfsStatusPayload { used, version, install_url: crate::lfs::INSTALL_URL.into(), patterns, filter })
            }
            Request::LfsTracked { repo, worktree, paths } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::lfs::tracked(&self.cli, &root, &paths).await?)
            }
            Request::LfsFetch { repo, worktree } => to_json(crate::write::lfs::lfs_fetch(self, repo, &worktree).await?),
            Request::LfsPull { repo, worktree } => to_json(crate::write::lfs::lfs_pull(self, repo, &worktree).await?),
            Request::LfsDownload { repo, worktree, path, refs, oids } => to_json(crate::write::lfs::lfs_download(self, repo, &worktree, path, refs, oids).await?),
            Request::LfsTrack { repo, worktree, pattern } => to_json(crate::write::lfs::lfs_track(self, repo, &worktree, pattern, false).await?),
            Request::LfsUntrack { repo, worktree, pattern } => to_json(crate::write::lfs::lfs_track(self, repo, &worktree, pattern, true).await?),
            Request::ResolveFile { repo, worktree, path, resolution, base, confirm_markers, confirm_discard } => {
                crate::blob::check_relative(&path)?;
                to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::conflict::ResolveIntent { path, resolution, base, confirm_markers: confirm_markers.unwrap_or(false), confirm_discard: confirm_discard.unwrap_or(false) }).await?)
            }
            Request::MarkResolved { repo, worktree, paths, confirm_markers } => {
                if paths.is_empty() {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "no files to mark resolved"));
                }
                for p in &paths {
                    crate::blob::check_relative(p)?;
                }
                to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::conflict::MarkResolvedIntent { paths, confirm_markers: confirm_markers.unwrap_or(false) }).await?)
            }
            #[cfg(any(test, feature = "testing"))]
            Request::TestWrite { repo, worktree, expect, intent } => {
                // A workspace build unifies `testing` into the app's core: without a write guard
                // (only the harness sets one) a test write is refused, whatever was compiled in.
                if self.write_guard.is_none() {
                    return Err(GbError::new(GbErrorKind::InvalidInput, "test writes need a write guard (the harness)"));
                }
                crate::write::test_intents::run(self, repo, &worktree, expect, intent).await
            }
            Request::WriteWorktreeFile { repo, worktree, path, text, base } => to_json(crate::write::files::write_worktree_file(self, repo, &worktree, path, text, base).await?),
            Request::CreateWorktreeFile { repo, worktree, path } => to_json(crate::write::files::create_worktree_file(self, repo, &worktree, path).await?),
            Request::ApplySuggestion { repo, worktree, path, text, base, expect } => to_json(crate::write::files::apply_suggestion(self, repo, &worktree, path, text, base, expect).await?),
            Request::RemoveIndexLock { repo, path, mtime_ms, ino, dev } => {
                crate::write::index_lock::remove_index_lock(self, repo, &path, mtime_ms, ino, dev).await?;
                to_json(())
            }
            Request::Stage { repo, worktree, paths } => to_json(crate::write::stage::stage_paths(self, repo, &worktree, crate::write::stage::Which::Stage, paths, Vec::new()).await?),
            Request::Unstage { repo, worktree, paths, old_paths } => to_json(crate::write::stage::stage_paths(self, repo, &worktree, crate::write::stage::Which::Unstage, paths, old_paths.unwrap_or_default()).await?),
            Request::StageAll { repo, worktree } => to_json(crate::write::stage::stage_all(self, repo, &worktree, crate::write::stage::Which::Stage).await?),
            Request::UnstageAll { repo, worktree } => to_json(crate::write::stage::stage_all(self, repo, &worktree, crate::write::stage::Which::Unstage).await?),
            Request::StagingUndo { repo, worktree } => to_json(crate::journal::staging::staging_undo(self, repo, &worktree, crate::journal::staging::Dir::Undo).await?),
            Request::StagingRedo { repo, worktree } => to_json(crate::journal::staging::staging_undo(self, repo, &worktree, crate::journal::staging::Dir::Redo).await?),
            Request::StagingState { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::journal::staging::read_state(self, &root)?)
            }
            Request::Commit { repo, worktree, summary, description, amend, stage_all, expect } => to_json(crate::write::commit::commit(self, repo, &worktree, summary, description, amend, stage_all, expect).await?),
            Request::EditHeadMessage { repo, worktree, message, expect } => to_json(crate::write::commit::edit_head_message(self, repo, &worktree, message, expect).await?),
            Request::HeadOnUpstream { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::write::commit::head_on_upstream(&root).await?)
            }
            // --- worktrees ---
            Request::WorktreeAdd { repo, worktree, path, branch } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                let path = std::path::PathBuf::from(path);
                let shown = crate::write::worktree::shown(&root, &path).await;
                to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::worktree::WorktreeAdd { path, branch, shown }).await?)
            }
            Request::WorktreeRemove { repo, worktree, path, force } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                let cwd = crate::write::worktree::remove_cwd(&root).await?.display().to_string();
                let path = std::path::PathBuf::from(path);
                let shown = crate::write::worktree::shown(&root, &path).await;
                to_json(crate::write::run_write(self, repo, &cwd, Default::default(), crate::write::worktree::WorktreeRemove { path, force, shown }).await?)
            }
            Request::SuggestWorktreePath { repo, branch } => {
                let h = self.handle(repo)?;
                to_json(crate::write::worktree::suggest(&h.workdir, &branch).await?)
            }
            Request::DeleteBranch { repo, worktree, branch, local, remote, force, expect } => to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::branch_delete::DeleteBranch::new(branch, local, remote, force)).await?),
            // --- integrate ---
            Request::Integrate { repo, worktree, kind, target, update_refs, ff_only, expect, confirm } => to_json(crate::write::integrate::integrate(self, repo, &worktree, kind, target, update_refs, ff_only, expect, confirm).await?),
            Request::RebaseControl { repo, worktree, action, message } => to_json(crate::write::rebase::control(self, repo, &worktree, action, message).await?),
            Request::PickControl { repo, worktree, action, message } => to_json(crate::write::pick::control(self, repo, &worktree, action, message).await?),
            Request::CherryPick { repo, worktree, oids, no_commit, expect, confirm } => to_json(crate::write::sequence::sequence(self, repo, &worktree, crate::write::sequence::SequenceKind::CherryPick, oids, no_commit, expect, confirm).await?),
            Request::Revert { repo, worktree, oids, no_commit, expect, confirm } => to_json(crate::write::sequence::sequence(self, repo, &worktree, crate::write::sequence::SequenceKind::Revert, oids, no_commit, expect, confirm).await?),
            Request::CommitIdentity { repo, worktree } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::write::commit::identity(&self.cli, &root).await?)
            }
            // --- integrate ---
            Request::IntegratePreview { repo, worktree, kind, target } => to_json(crate::write::integrate::preview(self, repo, &worktree, kind, target).await?),
            Request::RebasePlan { repo, worktree, branch, base } => to_json(crate::write::irebase::plan::rebase_plan(self, repo, &worktree, &branch, &base).await?),
            Request::PredictRebase { repo, worktree, base, rows } => to_json(crate::write::irebase::predict::predict(self, repo, &worktree, &base, rows).await?),
            Request::InteractiveRebase { repo, worktree, branch, base, expect, rows, chips, confirm } => to_json(crate::write::irebase::run::interactive_rebase(self, repo, &worktree, branch, base, expect, rows, chips, confirm).await?),
            Request::RewordCommit { repo, worktree, oid, message, expect, confirm } => to_json(crate::write::irebase::reword::reword_commit(self, repo, &worktree, oid, message, expect, confirm).await?),
            Request::FastForward { repo, worktree, branch, to, expect } => to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::integrate::FastForwardIntent { branch, to }).await?),
            Request::MergeAbort { repo, worktree } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::integrate::MergeAbortIntent).await?),
            Request::WipHunks { repo, worktree, path, staged } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::hunks::wip_hunks(&self.cli, &root, &path, staged).await?)
            }
            Request::StagePatch { repo, worktree, path, staged, selection, base } => to_json(crate::write::stage_patch::stage_patch(self, repo, &worktree, path, staged, selection, base).await?),
            Request::SelectionLines { repo, worktree, path, staged, selection } => {
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                to_json(crate::write::stage_patch::selection_lines(&self.cli, &root, &path, staged, &selection).await?)
            }
            Request::Discard { repo, worktree, scope } => to_json(crate::write::discard::discard(self, repo, &worktree, scope).await?),
            Request::Push { repo, worktree, branch, target, set_upstream, lease, expect } => to_json(crate::write::sync::push(self, repo, &worktree, branch, target, set_upstream.unwrap_or(false), lease, expect).await?),
            Request::Pull { repo, worktree, branch, mode, expect, confirm } => to_json(crate::write::sync::pull(self, repo, &worktree, branch, mode, expect, confirm).await?),
            // --- checkout ---
            Request::Checkout { repo, worktree, target, on_diverged, expect, confirm_autostash } => {
                let confirm = crate::write::types::Confirm { autostash: confirm_autostash.unwrap_or(false) };
                to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::checkout::Checkout::new(target, on_diverged, confirm)).await?)
            }
            Request::StashPush { repo, worktree, message, paths, part, into } => to_json(crate::write::stash::stash_push(self, repo, &worktree, message, paths, part, into).await?),
            Request::StashApply { repo, worktree, oid, pop, without_index } => to_json(crate::write::stash::stash_apply(self, repo, &worktree, oid, pop, without_index.unwrap_or(false)).await?),
            Request::StashDrop { repo, worktree, oid } => to_json(crate::write::stash::stash_drop(self, repo, &worktree, oid).await?),
            // --- reset ---
            Request::Reset { repo, worktree, to, mode, expect, discard } => {
                // `X` for the label and the question: the worktree's branch, or `HEAD`.
                let h = self.handle(repo)?;
                let root = self.worktree_dir(&h, &worktree).await?;
                let x = blocking(move || {
                    let repo = gix::open(&root).map_err(crate::error::gix_err)?;
                    Ok(crate::write::head_state(&repo)?.branch.unwrap_or_else(|| "HEAD".to_string()))
                })
                .await?;
                to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::reset::Reset { to, mode, discard: discard.unwrap_or(false), x }).await?)
            }
            Request::CreateTag { repo, worktree, name, target, message } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::CreateTag { name, target, message }).await?),
            Request::GitflowInit { repo, worktree, config } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::gitflow::GitflowInit { config }).await?),
            Request::GitflowFinish { repo, worktree, branch, tag, tag_message, keep, expect } => {
                let h = self.handle(repo)?;
                let config = crate::write::gitflow::read(&h.repo.to_thread_local()).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Git flow isn't set up in this repository"))?;
                to_json(crate::write::run_write(self, repo, &worktree, expect, crate::write::gitflow::GitflowFinish::new(branch, config, tag, tag_message, keep)).await?)
            }
            Request::GitflowFinishedTag { repo, branch } => {
                let local = self.handle(repo)?.repo.to_thread_local();
                to_json(crate::write::gitflow::read(&local).map(|c| crate::write::gitflow::finished_tag(&local, &c, &branch)).transpose()?.flatten())
            }
            Request::DeleteTag { repo, worktree, name, local, remote } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::DeleteTag { name, local, remote }).await?),
            Request::PushTags { repo, worktree, remote, tag } => to_json(crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::PushTags { remote, tag }).await?),
        }
    }

    /// The detected openers. With a cached detection (and not `force`d), that one, at once; if
    /// it's `opener_refresh` old, a re-detection runs in the background (one at a time) for the
    /// next caller (nothing waits on it). Without one, or `force`d, a detection now.
    /// Detection runs on the blocking pool (it reads the disk and asks `xdg-mime`); one that
    /// panics is an error and isn't cached. Empty when none are configured.
    async fn openers(&self, force: bool) -> Result<Arc<Vec<Opener>>, GbError> {
        let Some(src) = self.openers.clone() else { return Ok(Arc::default()) };
        let cached = src.found.lock().expect("openers poisoned").clone();
        if let Some((at, list)) = cached.filter(|_| !force) {
            if at.elapsed() >= self.opener_refresh && !src.refreshing.swap(true, Ordering::SeqCst) {
                tokio::spawn(async move {
                    let _ = src.detect_now().await;
                    src.refreshing.store(false, Ordering::SeqCst);
                });
            }
            return Ok(list);
        }
        src.detect_now().await
    }

    /// The file an editor or the chooser opens for `path` in the worktree `root`: the working-tree
    /// file (`source` absent or a worktree), or a read-only copy of the stored version. A
    /// working-tree file that's gone (a WIP file staged, then deleted there) opens `fallback`,
    /// the version its list has, when there is one.
    async fn open_in_file(&self, h: &Arc<RepoHandle>, root: &Path, path: &str, source: Option<BlobSource>, fallback: Option<BlobSource>) -> Result<PathBuf, GbError> {
        match source {
            None | Some(BlobSource::Worktree { .. }) => match (worktree_file(root, path), fallback) {
                (Err(e), Some(stored @ (BlobSource::Object { .. } | BlobSource::AtCommit { .. }))) if e.kind == GbErrorKind::NotFound => self.stored_copy(h, path, stored).await,
                (found, _) => found,
            },
            // The working-tree file itself when it's the same bytes as that version (it usually
            // is): beside its own folder, so a page's stylesheets and images still load.
            Some(stored) => match worktree_file(root, path) {
                Ok(file) => self.stored_or_same(h, path, stored, Some(file)).await,
                Err(_) => self.stored_copy(h, path, stored).await,
            },
        }
    }

    /// A read-only copy of `path`'s stored version `source`.
    async fn stored_copy(&self, h: &Arc<RepoHandle>, path: &str, source: BlobSource) -> Result<PathBuf, GbError> {
        self.stored_or_same(h, path, source, None).await
    }

    /// `same` (a working-tree file) when its bytes are that version's, else the stored copy.
    async fn stored_or_same(&self, h: &Arc<RepoHandle>, path: &str, source: BlobSource, same: Option<PathBuf>) -> Result<PathBuf, GbError> {
        let (side, oid) = match source {
            BlobSource::Worktree { .. } => return Err(GbError::new(GbErrorKind::InvalidInput, "not a stored version")),
            BlobSource::Object { oid } => {
                let oid = parse_oid(&oid)?;
                (Side::Object(oid), oid)
            }
            BlobSource::AtCommit { commit } => {
                let commit = parse_oid(&commit)?;
                (Side::AtCommit(commit), commit)
            }
            BlobSource::Absent | BlobSource::Submodule { .. } => return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} has no file to open on that side"))),
        };
        crate::blob::check_relative(path)?;
        let cache = self.open_cache.clone().ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "old versions can't be opened here"))?;
        let (h, path) = (h.clone(), path.to_string());
        blocking(move || {
            let bytes = crate::blob::side_bytes(&h.repo.to_thread_local(), &path, &side, crate::diff::MAX_FORCED_BYTES)?;
            if let Some(file) = same.filter(|f| std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64) && std::fs::read(f).is_ok_and(|b| b == bytes)) {
                return Ok(file);
            }
            crate::open_copy::write_copy(&cache, &oid.to_hex_with_len(12).to_string(), &path, &bytes)
        })
        .await
    }

    /// The repo's remotes for the forge, the chosen main remote (when it still exists) flagged,
    /// each carrying the repository's chosen forge account (used where it's on the remote's host:
    /// `hub::account_for_selected`).
    pub(crate) fn forge_remotes_of(&self, h: &RepoHandle) -> Vec<crate::payload::RemotePayload> {
        let mut list = crate::details::forge_remotes(&h.repo.to_thread_local());
        let profile = self.store.active_profile();
        let repo = profile.repos.get(h.workdir.to_string_lossy().as_ref());
        if let Some(c) = repo.and_then(|r| r.forge_target_remote.as_ref()) {
            for r in &mut list {
                r.main = &r.name == c;
            }
        }
        if let Some(account) = repo.and_then(|r| r.forge_account.as_ref()) {
            for r in &mut list {
                r.account = Some(account.clone());
            }
        }
        list
    }

    /// How the graph reads (`graph`, `graphReveal`, `branchPresetPreview`, `graphHiddenOwner`)
    /// lay `h` out: the window, the pin, the active worktree and the forks, and the view with
    /// `now` filled in. `rescan` is left off.
    pub(crate) async fn build_options(&self, h: &RepoHandle, limit: Option<u32>, pin: Option<PinSetting>, active: Option<String>, view: Option<gitvolt_graph::ViewSpec>) -> Result<BuildOptions, GbError> {
        // Checked against the build's own `git worktree list` (`build_graph_with_text`), so a
        // switch's relayout runs one git process, not two.
        let active = match active {
            Some(a) => Some(crate::platform::fs::canonicalize(Path::new(&a)).map_err(|_| GbError::new(GbErrorKind::InvalidInput, format!("{a} is not a worktree of this repository")))?),
            None => None,
        };
        let (pinned_ref, no_pin) = match pin {
            Some(PinSetting::Off) => (None, true),
            Some(PinSetting::Ref { name }) => (Some(name), false),
            Some(PinSetting::Auto) | None => (None, false),
        };
        // The default trunk follows the root of the remotes' forks, and the payload says whether
        // this is a fork whatever the pin: cached data only, the build never waits on a forge
        // (`forgeRepoProjects` refreshes it).
        let forks = match &self.forge {
            Some(hub) => hub.cached_forks(&self.store, &self.forge_remotes_of(h)),
            None => Default::default(),
        };
        let mut view = view.map(|v| gitvolt_graph::ViewSpec { now: self.now(), ..v });
        // The git process runs only for a view with a "commits by me" rule, and not when the
        // caller sent `me` itself.
        if let Some(v) = view.as_mut().filter(|v| v.me.is_empty() && v.rules.iter().any(|r| matches!(&r.matcher, gitvolt_graph::Matcher::CommitsBy { author: gitvolt_graph::Author::Me }))) {
            v.me = self.me_emails(h).await;
        }
        Ok(BuildOptions {
            limit: limit.map(|l| l as usize).unwrap_or(crate::snapshot::DEFAULT_COMMIT_LIMIT),
            pinned_ref,
            no_pin,
            wip_cache: Some(h.wip.clone()),
            rescan: false,
            active,
            walk_cache: Some(h.walk.clone()),
            forks,
            view,
            remote_tags: self.known_remote_tags(h),
        })
    }

    /// Repository `id`'s handle; a fresh one when its object store is running out of index
    /// slots (`odb_nearly_full`), so the packs written since it opened stay visible, or when its
    /// config file changed since it opened, so a remote added, removed or renamed outside GitVolt
    /// shows in the sidebar and everywhere else remotes are listed.
    pub(crate) fn handle(&self, id: u32) -> Result<Arc<RepoHandle>, GbError> {
        let h = self.lookup(id)?;
        let full = odb_nearly_full(&h.repo);
        if !full && config_stamp(&h.common_dir) == h.config {
            return Ok(h);
        }
        match self.reopen(id, &h) {
            Ok(fresh) => {
                if full {
                    // A walk the full store made may lack commits: walk anew.
                    *fresh.walk.lock().expect("walk poisoned") = None;
                }
                Ok(fresh)
            }
            Err(e) => {
                tracing::warn!("couldn't reopen {}: {e}", h.workdir.display());
                Ok(h)
            }
        }
    }

    /// Replaces handle `id` with one reopened from its workdir: gix keeps the config snapshot
    /// from when a repository opened, so a remote added since is unknown to `remote_names()`
    /// (the sidebar, the graph's labels, the forge mapping). The caches move over. Holders of the
    /// old handle finish with it.
    pub(crate) fn reopen_repo(&self, id: u32) -> Result<(), GbError> {
        let old = self.lookup(id)?;
        self.reopen(id, &old).map(|_| ())
    }

    fn lookup(&self, id: u32) -> Result<Arc<RepoHandle>, GbError> {
        let open = self.repos.lock().expect("repos poisoned").get(&id).cloned();
        // An id no tab holds any more opens again (`repo_holds.rs`).
        open.map(Ok)
            .or_else(|| self.revive(id))
            .unwrap_or_else(|| Err(GbError::new(GbErrorKind::InvalidInput, format!("no open repository with id {id}"))))
    }

    /// `old`, reopened: it replaces `old` unless the repository was let go meanwhile (or let go
    /// and opened again: the newer handle, with its own caches, stays).
    pub(crate) fn reopen(&self, id: u32, old: &RepoHandle) -> Result<Arc<RepoHandle>, GbError> {
        // Before the open, so a change made while it reads the config still shows next time.
        let config = config_stamp(&old.common_dir);
        let repo = gix::ThreadSafeRepository::open_opts(&old.workdir, open_options()).map_err(crate::error::gix_err)?;
        let fresh = Arc::new(RepoHandle {
            repo,
            workdir: old.workdir.clone(),
            name: old.name.clone(),
            common_dir: old.common_dir.clone(),
            wip: old.wip.clone(),
            snapshot: Mutex::new(old.snapshot.lock().expect("snapshot poisoned").clone()),
            walk: old.walk.clone(),
            graphs: old.graphs.clone(),
            me_email: Mutex::default(),
            config,
        });
        let mut repos = self.repos.lock().expect("repos poisoned");
        if let Some(slot) = repos.get_mut(&id)
            && Arc::ptr_eq(&slot.wip, &old.wip)
        {
            *slot = fresh.clone();
        }
        Ok(fresh)
    }

    pub(crate) async fn open_repo(&self, path: &str) -> Result<RepoSummary, GbError> {
        self.git_version().await?;
        let repo = gix::ThreadSafeRepository::discover_opts(path, Default::default(), discover_options())
            .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("Not a git repository: {path}")))?;
        let opened = repo
            .work_dir()
            .map(|p| crate::platform::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "Bare repositories are not supported"))?;
        let common_dir = {
            let local = repo.to_thread_local();
            crate::platform::fs::canonicalize(local.common_dir()).unwrap_or_else(|_| local.common_dir().to_path_buf())
        };
        // As soon as the common dir is known (`RepoHandle::config`).
        let config = config_stamp(&common_dir);
        // One handle per repository: whichever worktree opens,
        // it's the handle of its common dir, and the summary names the worktree opened.
        let summary = |id: u32, h: &RepoHandle| RepoSummary { id, path: h.workdir.display().to_string(), name: h.name.clone(), worktree: opened.display().to_string() };
        let open = |repos: &HashMap<u32, Arc<RepoHandle>>| repos.iter().find(|(_, h)| h.common_dir == common_dir).map(|(&id, h)| (id, h.clone()));
        if let Some((id, h)) = open(&self.repos.lock().expect("repos poisoned")) {
            return Ok(summary(id, &h));
        }
        // The handle lives in the main worktree; a bare main keeps the one opened. Read with git
        // itself (once per open, not per refresh): its ownership check (`safe.directory`) refuses
        // a repository owned by another user exactly as in a terminal.
        let main = crate::worktree::list_worktrees_cli(&self.cli, &opened).await?.into_iter().find(|w| w.is_main && !w.bare && w.path.is_dir()).map(|w| crate::platform::fs::canonicalize(&w.path).unwrap_or(w.path));
        let workdir = main.unwrap_or_else(|| opened.clone());
        let repo = if workdir == opened { repo } else { gix::ThreadSafeRepository::open_opts(&workdir, open_options()).map_err(crate::error::gix_err)? };
        let name = workdir.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| workdir.display().to_string());
        // Lock order: `repos`, then `write_locks` (nothing takes them the other way round).
        self.recover_journals(&workdir, &common_dir);
        let (id, h) = {
            let mut repos = self.repos.lock().expect("repos poisoned");
            if let Some((id, h)) = open(&repos) {
                return Ok(summary(id, &h));
            }
            // One id per repository for the session, let go or not (`repo_holds.rs`).
            let id = self.holds.id_for(&common_dir).unwrap_or_else(|| self.next_id.fetch_add(1, Ordering::Relaxed));
            let h = Arc::new(RepoHandle {
                repo,
                workdir,
                name,
                common_dir: common_dir.clone(),
                wip: Arc::new(crate::snapshot::WipCache::watched_only().gated(self.writes_for(&common_dir).refresh_gate.clone())),
                snapshot: Mutex::new(None),
                walk: Arc::default(),
                graphs: Arc::default(),
                me_email: Mutex::default(),
                config,
            });
            repos.insert(id, h.clone());
            // A watcher left for a reused id feeds the cache of a handle let go (none should be).
            self.unwatch_repo(id);
            self.holds.opened(id, &h);
            self.writes_for(&common_dir).add_id(id);
            (id, h)
        };
        // No Compare is open yet: the MR/PR heads an earlier session's Compare left (a crash, a
        // quit while comparing) go before the first snapshot, quietly. A failure leaves them for
        // the next open; the graph only draws a few more commits meanwhile.
        if self.check_write(&common_dir).is_ok()
            && let Err(e) = self.clear_compare_refs(&h.repo, &h.workdir).await
        {
            tracing::warn!("stale compare refs left: {}", e.message);
        }
        Ok(summary(id, &h))
    }

    /// The repository's write lock and queue, shared by every handle (worktree tab) of it.
    pub(crate) fn repo_writes(&self, h: &RepoHandle) -> Arc<crate::write::queue::RepoWrites> {
        self.writes_for(&h.common_dir)
    }

    pub(crate) fn writes_for(&self, common_dir: &Path) -> Arc<crate::write::queue::RepoWrites> {
        let mut map = self.write_locks.lock().expect("write locks poisoned");
        map.entry(common_dir.to_path_buf())
            .or_insert_with(|| {
                let bus = self.bus.clone();
                Arc::new(crate::write::queue::RepoWrites::new(move |repo, s| {
                    bus.emit(AppEvent::QueueChanged { repo, running: s.running.clone(), queued: s.queued.clone(), stopped: s.stopped.clone() });
                }))
            })
            .clone()
    }

    /// The canonical path of `worktree`, if it's one of this repository's usable worktrees. Every
    /// request that reads a worktree goes through this, so a UI bug or a crafted request can't
    /// point GitVolt at an arbitrary directory.
    pub(crate) async fn worktree_dir(&self, h: &RepoHandle, worktree: &str) -> Result<PathBuf, GbError> {
        let invalid = || GbError::new(GbErrorKind::InvalidInput, format!("{worktree} is not a worktree of this repository"));
        let wanted = crate::platform::fs::canonicalize(Path::new(worktree)).map_err(|_| invalid())?;
        // --- the main worktree needs no `worktree list` ---
        if crate::platform::fs::canonicalize(&h.workdir).is_ok_and(|w| w == wanted) {
            return Ok(wanted);
        }
        list_worktrees(&h.workdir)
            .await?
            .into_iter()
            .filter(|w| !w.bare && !w.prunable)
            .map(|w| crate::platform::fs::canonicalize(&w.path).unwrap_or(w.path))
            .find(|p| *p == wanted)
            .ok_or_else(invalid)
    }

    /// Validates a UI-supplied blob source: object ids must be full hex, and a worktree must be
    /// one of this repo's (plus its declared `working-tree-encoding` for `path`).
    async fn resolve_side(&self, h: &RepoHandle, path: &str, src: BlobSource) -> Result<Side, GbError> {
        Ok(match src {
            BlobSource::Absent => Side::Absent,
            BlobSource::Object { oid } => Side::Object(parse_oid(&oid)?),
            BlobSource::Submodule { oid } => Side::Submodule(parse_oid(&oid)?.to_string()),
            BlobSource::AtCommit { commit } => Side::AtCommit(parse_oid(&commit)?),
            BlobSource::Worktree { worktree } => {
                let root = self.worktree_dir(h, &worktree).await?;
                // Reject escaping paths before git sees them (`check-attr` would fail with a
                // generic error); `diff_contents` joins the path again when it reads the file.
                safe_join(&root, path)?;
                let (encoding, converts, lfs) = worktree_attrs(&self.cli, &root, path).await?;
                Side::Worktree { root, encoding, converts, lfs }
            }
        })
    }
}

/// The file "Open in…" hands an editor or the chooser: the working-tree file for a worktree
/// source (or none), which must exist and resolve inside the worktree, outside `.git` (a
/// committed symlink to `.git/config`, or out of the worktree entirely, is refused); for a stored
/// version, a read-only copy of its bytes (`open_copy`). `safe_join` / `check_relative`
/// reject escaping, absolute and `.git` paths first, but only up to the leaf: `path`'s own last
/// component may be a symlink (that's what `safe_join` hands its other callers), so it's resolved
/// here and checked again — a symlinked leaf can point through `.git` even when no path segment
/// before it does.
fn worktree_file(root: &Path, path: &str) -> Result<PathBuf, GbError> {
    let escaped = || GbError::new(GbErrorKind::InvalidInput, format!("{path} points outside the worktree"));
    let joined = safe_join(root, path)?;
    let real = crate::platform::fs::canonicalize(&joined).map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{path} isn't in the working tree")))?;
    let inside = real.strip_prefix(root).map_err(|_| escaped())?;
    if !inside.components().all(|c| matches!(c, Component::Normal(n) if !is_dotgit(&n.to_string_lossy()))) {
        return Err(escaped());
    }
    Ok(joined)
}

/// The file manager's folder: the file's working-tree folder, or its nearest existing parent
/// inside the worktree when it's gone (a deleted file's folder, a file at an old commit).
fn folder_target(root: &Path, path: &str) -> Result<PathBuf, GbError> {
    crate::blob::check_relative(path)?;
    let mut dir = root.join(path);
    while dir.pop() && dir.starts_with(root) {
        if let Ok(real) = crate::platform::fs::canonicalize(&dir)
            && real.is_dir()
            && real.starts_with(root)
        {
            return Ok(real);
        }
    }
    Ok(root.to_path_buf())
}

#[cfg(test)]
mod tests;
