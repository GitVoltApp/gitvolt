import type { BlobSource } from './gen/BlobSource';
import type { DiffRefs } from './gen/DiffRefs';
import type { DiffSpec } from './gen/DiffSpec';
import type { GitflowConfig } from './gen/GitflowConfig';
import type { GraphPayload } from './gen/GraphPayload';
import type { AppEvent } from './gen/AppEvent';
import type { AppSettings } from './gen/AppSettings';
import type { FrontendLevel } from './gen/FrontendLevel';
import type { UiDiagnostics } from './gen/UiDiagnostics';
import type { PipelineAsk } from './gen/PipelineAsk';
import type { PinSetting } from './gen/PinSetting';
import type { ViewSpec } from './gen/ViewSpec';
import type { Profile } from './gen/Profile';
import type { Request } from './gen/Request';
import type { PullMode } from './gen/PullMode';
import type { RebaseAction } from './gen/RebaseAction';
import type { Expect } from './gen/Expect';
import type { RebaseRow } from './gen/RebaseRow';
import type { ChipPlan } from './gen/ChipPlan';
import type { CheckoutTarget } from './gen/CheckoutTarget';
import type { OnDiverged } from './gen/OnDiverged';
import type { ResetMode } from './gen/ResetMode';
import type { IntegrateKind } from './gen/IntegrateKind';
import type { StashPart } from './gen/StashPart';
import type { StageSelection } from './gen/StageSelection';
import type { WipBase } from './gen/WipBase';
import type { DiscardScope } from './gen/DiscardScope';
import type { WorktreeBranch } from './gen/WorktreeBranch';
import type { UpstreamTarget } from './gen/UpstreamTarget';
import type { RemoteBranchRef } from './gen/RemoteBranchRef';
import type { RemoteBranchName } from './gen/RemoteBranchName';
import type { LocalBranchRef } from './gen/LocalBranchRef';
import type { Resolution } from './gen/Resolution';
import { asBytes, createTransport, deliver, type EventHandler, type Transport } from './transport';
import type { Method, ParamsArgs, ReplyOf } from './methods';
import type { Lease } from './gen/Lease';
import type { PushTarget } from './gen/PushTarget';
import type { ForgeKind } from './gen/ForgeKind';
import type { NoteRef } from './gen/NoteRef';
import type { MergeOptions } from './gen/MergeOptions';
import type { BranchUpdate } from './gen/BranchUpdate';
import type { MrEdit } from './gen/MrEdit';
import type { MrHead } from './gen/MrHead';
import type { ReviewSubmit } from './gen/ReviewSubmit';
import type { MrFilter } from './gen/MrFilter';
import type { CreateMr } from './gen/CreateMr';
import type { CreatePart } from './gen/CreatePart';
// --- review comments ---
import type { NewReviewComment } from './gen/NewReviewComment';
// --- end review comments ---

const handlers = new Set<EventHandler>();
let transport: Transport | undefined;
const dispatch = (ev: AppEvent) => { deliver(handlers, ev); };
/** How long after the harness socket drops a listener reconnects it. */
export const RECONNECT_MS = 500;
const t = (): Transport => {
  if (!transport) {
    transport = createTransport(() => {
      transport = undefined;
      // Keep receiving events after the harness socket drops: reconnect while anyone listens.
      if (handlers.size > 0) setTimeout(() => { t(); }, RECONNECT_MS);
    });
    transport.subscribe(dispatch);
  }
  return transport;
};

/** Subscribe to backend events. Survives transport reconnects. */
export function onEvent(h: EventHandler): () => void {
  handlers.add(h);
  t();
  return () => { handlers.delete(h); };
}

/** A `graph` read's options; see `api.graph`. */
export interface GraphExtra { pin?: PinSetting; rescan?: boolean; active?: string; view?: ViewSpec; since?: number }

/** One request: its params typed by the generated `Request`, its reply by `RequestReplies`. */
function call<M extends Method>(method: M, ...params: ParamsArgs<M>): Promise<ReplyOf<M>> {
  const req = (params.length > 0 ? { method, params: params[0] } : { method }) as Request;
  return t().call(req) as Promise<ReplyOf<M>>;
}

/** One `diffContents` request: the two sides the file list built, sent back unchanged. */
/** `oldPath`: a rename's source, which reads an image format change's old side as an image. */
export interface ContentsRequest { path: string; old: BlobSource; new: BlobSource; force: boolean; oldPath?: string }
/** One "Open in…" request: `path` relative to `worktree` (one of the repo's), at `line` (1-based). */
export interface OpenInRequest { worktree: string; path: string; line: number | null; opener: string; source: BlobSource | null; fallback: BlobSource | null }
/** A folder to open: `path` (repository-relative) in `worktree`, or the worktree itself (`path` null). */
export interface OpenFolderRequest { worktree: string; path: string | null; opener: string }

export const api = {
  openRepo: (path: string) => call('openRepo', { path }),
  /** `extra`: the pinned trunk, `rescan` to re-read the WIP status, the tab's
   * `active` worktree, laid out as the open one, and the branch preset's `view`
   * (none under All). With `since`, the graph version the tab holds (0: none), the reply is a
   * `GraphReply`, only what changed since when the core still has that version (graph/delta.ts);
   * a backend that ignores it (the website demo) sends the plain payload. */
  graph: <E extends GraphExtra>(repo: number, limit: number | null = null, extra: E = {} as E) =>
    // Narrowed: without `since` the core sends the plain payload.
    call('graph', { repo, limit, ...extra }) as Promise<E extends { since: number } ? ReplyOf<'graph'> : GraphPayload>,
  // --- branch presets ---
  /** The reveal panel's rows for `key` (`branch:<name>` or `fold:<merge sha>`), laid out as the
   * `graph` with the same window, pin and worktree; `null` for a stale key. */
  graphReveal: (repo: number, limit: number | null, extra: { pin?: PinSetting; active?: string }, view: ViewSpec, key: string, below: boolean) =>
    call('graphReveal', { repo, limit, ...extra, view, key, below }),
  /** A preset's live summary over the repository's window (the settings page). */
  branchPresetPreview: (repo: number, limit: number | null, pin: PinSetting | undefined, view: ViewSpec) =>
    call('branchPresetPreview', { repo, limit, pin, view }),
  /** The `expanded` key that would make `sha` (loaded, but not a row under `view`) a row; `null`
   * when it is a row or isn't loaded. */
  graphHiddenOwner: (repo: number, limit: number | null, extra: { pin?: PinSetting; active?: string }, view: ViewSpec, sha: string) =>
    call('graphHiddenOwner', { repo, limit, ...extra, view, sha }),
  // --- end branch presets ---
  commandLog: () => call('commandLog'),
  /** Every core API request (the Debug modal's Requests tab), oldest first; its own reads aren't in it. */
  requestLog: () => call('requestLog'),
  launchRepo: () => call('launchRepo'),
  /** Paths later launches forwarded (the single-instance guard) not yet taken: each returned once. */
  takeOpenRequests: () => call('takeOpenRequests'),
  /** One commit's full message (summary + body), loaded on demand: see `commitMessages.ts`. */
  commitMessage: (repo: number, id: string) => call('commitMessage', { repo, id }),
  /** The details panel's header; the message comes from `commitMessage`. */
  commitDetails: (repo: number, id: string) => call('commitDetails', { repo, id }),
  remotes: (repo: number) => call('remotes', { repo }),
  fileList: (repo: number, spec: DiffSpec) => call('fileList', { repo, spec }),
  diffContents: (repo: number, r: ContentsRequest) => call('diffContents', { repo, path: r.path, old: r.old, new: r.new, force: r.force, ...(r.oldPath ? { oldPath: r.oldPath } : {}) }),
  /** One side's bytes as they are (a side `diffContents` marks `raw`: an image, a PDF, media),
   * sent raw, not as JSON. */
  blobBytes: (repo: number, path: string, side: BlobSource) => call('blobBytes', { repo, path, side }).then(asBytes),
  /** Both sides of a binary file as hex dumps, each capped (`HexDumpPayload.cap`). */
  hexDump: (repo: number, r: Omit<ContentsRequest, 'force'>) => call('hexDump', { repo, path: r.path, old: r.old, new: r.new }),
  treeFiles: (repo: number, id: string) => call('treeFiles', { repo, id }),
  /** The worktree's tracked files (the WIP row's View all files). */
  worktreeFiles: (repo: number, worktree: string) => call('worktreeFiles', { repo, worktree }),
  /** What `path` is in the worktree (a file or a folder, tracked or not), from its metadata; null: nothing there. */
  worktreePathKind: (repo: number, worktree: string, path: string) => call('worktreePathKind', { repo, worktree, path }),
  /** A repository not opened yet, read just enough to match a forge URL: its remotes and checked-out branch. */
  peekRepo: (path: string) => call('peekRepo', { path }),
  worktreeAt: (path: string) => call('worktreeAt', { path }),
  signature: (repo: number, id: string) => call('signature', { repo, id }),
  /** `null` when there's no avatar for `email` (or no avatar provider, as in the harness). `repo`:
   * the tab asking; its forge project is the last place asked (who the email's commits belong to,
   * then who has the commit author's `name`). */
  avatar: (email: string, repo?: number, name?: string) =>
    call('avatar', { email, ...(repo === undefined ? {} : { repo }), ...(name ? { name } : {}) }),
  /** A forge user's or project owner's picture by the `avatarUrl` the forge gave; `null` when there's none or the address isn't an account's (see `ForgeHub::avatar_at`). */
  forgeAvatarImage: (url: string) => call('forgeAvatarImage', { url }),
  /** An image in a rendered Markdown body: the forge's own hosts load (`found`); anything else answers `ask` until `userAllowed` (the user's click). */
  forgeImage: (repo: number, url: string, userAllowed: boolean) => call('forgeImage', { repo, url, userAllowed }),
  /** A video a rendered Markdown body embeds, by `forgeImage`'s rules: `found` has a `video/*` type. */
  forgeVideo: (repo: number, url: string, userAllowed: boolean) => call('forgeVideo', { repo, url, userAllowed }),
  /** That video saved to the app's cache and opened with the system's default app. */
  forgeOpenVideo: (repo: number, url: string, userAllowed: boolean) => call('forgeOpenVideo', { repo, url, userAllowed }),
  openUrl: (url: string) => call('openUrl', { url }),
  /** The installed font families, sorted (listed once per session; `refresh` lists them again). */
  fontFamilies: (refresh = false) => call('fontFamilies', { refresh }),
  /** The external editors and the file manager found on this machine. */
  /** `repo`: the list as that repository sees it (its Custom editor, if its setting is one). */
  listOpeners: (repo?: number) => repo === undefined ? call('listOpeners') : call('listOpenersFor', { repo }),
  /** Checks a custom editor template; rejects with the guard's message when it would be refused. */
  validateEditorTemplate: (template: string) => call('validateEditorTemplate', { template }),
  openIn: (repo: number, r: OpenInRequest) => call('openIn', { repo, worktree: r.worktree, path: r.path, line: r.line, opener: r.opener, source: r.source, fallback: r.fallback }),
  /** Opens a folder in the file manager or an editor that opens folders (`OpenerPayload.folders`). */
  openFolder: (repo: number, r: OpenFolderRequest) => call('openFolder', { repo, worktree: r.worktree, path: r.path, opener: r.opener }),
  // Settings and profiles.
  loadState: () => call('loadState'),
  saveSettings: (settings: AppSettings) => call('saveSettings', { settings }),
  saveProfile: (profile: Profile) => call('saveProfile', { profile }),
  createProfile: (name: string, color: string) => call('createProfile', { name, color }),
  switchProfile: (id: string) => call('switchProfile', { id }),
  deleteProfile: (id: string) => call('deleteProfile', { id }),
  /** Starts the file watcher for the active tab's repo; idempotent. */
  watchRepo: (repo: number) => call('watchRepo', { repo }),
  unwatchRepo: (repo: number) => call('unwatchRepo', { repo }),
  /** Tab `holder` shows `repo`; the core drops a handle no tab holds. */
  holdRepo: (holder: string, repo: number) => call('holdRepo', { holder, repo }),
  /** Tab `holder` closed: the last tab to let go of its repo drops the core's handle (and its watcher). */
  releaseRepo: (holder: string) => call('releaseRepo', { holder }),
  /** Every tab lets go: the startup reset, so a reload's tabs hold their repos afresh. */
  releaseAll: () => call('releaseAll'),
  /** Stops every watcher: the startup reset, so none outlive a reload. */
  unwatchAll: () => call('unwatchAll'),
  /** The window got the focus back: the repo's watcher checks for changes it may have missed. */
  recheckRepo: (repo: number) => call('recheckRepo', { repo }),
  repoInfo: (repo: number) => call('repoInfo', { repo }),
  sidebar: (repo: number) => call('sidebar', { repo }),
  lastPush: (repo: number, remoteRef: string) => call('lastPush', { repo, remoteRef }),
  appInfo: () => call('appInfo'),
  // Updates from GitHub Releases (core `updates.rs`): progress comes as `updateChanged` events.
  updateStatus: () => call('updateStatus'),
  updateCheck: () => call('updateCheck'),
  updateDownload: () => call('updateDownload'),
  updateCancel: () => call('updateCancel'),
  updateInstall: () => call('updateInstall'),
  updateRestart: () => call('updateRestart'),
  /** Starts GitVolt again and quits this one (Settings › Appearance › Title bar). */
  relaunchApp: () => call('relaunchApp'),
  pickFolder: (start: string | null) => call('pickFolder', { start }),
  saveExport: (suggestedName: string, contents: string) => call('saveExport', { suggestedName, contents }),
  scanRepos: (root: string, refresh: boolean) => call('scanRepos', { root, refresh }),
  /** The repos in every folder, scanned in parallel, merged and de-duplicated ("Your repos"). */
  scanFolders: (roots: string[], refresh: boolean) => call('scanFolders', { roots, refresh }),
  wipCounts: (path: string) => call('wipCounts', { path }),
  /** Clones `url` into the absolute `dest`; the op's label is `dest`. */
  clone: (url: string, dest: string) => call('clone', { url, dest }),
  suggestReposFolder: () => call('suggestReposFolder'),
  /** `git fetch --all`, or one `remote` (a remote just added). `background`: GitVolt's own timer, which never prompts. */
  fetch: (repo: number, background: boolean, remote?: string, mrHead?: MrHead) => call('fetch', remote === undefined ? { repo, background } : mrHead ? { repo, background, remote, mrHead } : { repo, background, remote }),
  /** Deletes the MR/PR heads Compare fetched (`refs/gitvolt/compare/*`): their Compare ended. */
  dropCompareRefs: (repo: number) => call('dropCompareRefs', { repo }),
  /** Every remote with its forge project, and the remote MRs/PRs target. */
  forgeRepoProjects: (repo: number, refresh = false) => call('forgeRepoProjects', { repo, refresh }),
  forgeProjectSettings: (repo: number, remote: string) => call('forgeProjectSettings', { repo, remote }),
  /** One page of `remote`'s project's forks, newest first. */
  forgeForks: (repo: number, remote: string, page = 1, perPage = 10) => call('forgeForks', { repo, remote, page, perPage }),
  /** `git remote add` (not journaled); fetch it with `fetch(repo, false, name)`. */
  addRemote: (repo: number, worktree: string, name: string, url: string) => call('addRemote', { repo, worktree, name, url }),
  /** `git remote remove` (journaled: Undo puts its config, remote branches and upstreams back). */
  removeRemote: (repo: number, worktree: string, name: string) => call('removeRemote', { repo, worktree, name }),
  /** `git remote set-url` to the SSH URL a credential prompt offered (`useSsh`; not journaled). */
  switchRemoteToSsh: (repo: number, worktree: string, remote: string, url: string) => call('switchRemoteToSsh', { repo, worktree, remote, url }),
  /** Back to the HTTPS URL `switchRemoteToSsh` replaced this session (the backend keeps it). */
  switchRemoteBack: (repo: number, worktree: string, remote: string) => call('switchRemoteBack', { repo, worktree, remote }),
  /** `git submodule status --recursive` (the Open in a tab picker). */
  submodules: (repo: number, worktree: string) => call('submodules', { repo, worktree }),
  /** `git submodule update --init --recursive`, of `path` only when given (network; not journaled).
   * `confirm`: leave commits on no branch behind (`submoduleOrphans` asked). */
  submoduleUpdate: (repo: number, worktree: string, path?: string, confirm = false) => call('submoduleUpdate', { repo, worktree, ...(path !== undefined && { path }), ...(confirm && { confirm }) }),
  /** `git submodule sync --recursive` (not journaled). */
  submoduleSync: (repo: number, worktree: string) => call('submoduleSync', { repo, worktree }),
  /** `git submodule add [-b <branch>] -- <url> [<path>]` (network; not journaled): stages `.gitmodules` and the gitlink. */
  submoduleAdd: (repo: number, worktree: string, url: string, path?: string, branch?: string) =>
    call('submoduleAdd', { repo, worktree, url, ...(path && { path }), ...(branch && { branch }) }),
  /** `git rm -- <path>` of a submodule (not journaled): its checkout, gitlink and `.gitmodules` entry, staged. */
  submoduleRemove: (repo: number, worktree: string, path: string) => call('submoduleRemove', { repo, worktree, path }),
  /** The action queue. */
  queueState: (repo: number) => call('queueState', { repo }),
  queueRemove: (repo: number, id: number) => call('queueRemove', { repo, id }),
  queueResume: (repo: number) => call('queueResume', { repo }),
  queueClear: (repo: number) => call('queueClear', { repo }),
  /** Ends a running network op (its git process group); it finishes as `cancelled`. */
  cancelOp: (op: number) => call('cancelOp', { op }),
  /** The answer to an askpass prompt; `null` cancels it. */
  authAnswer: (prompt: number, answer: string | null) => call('authAnswer', { prompt, answer }),
  /** "Use SSH for <remote> instead" on a prompt that offers it: cancels it; its op fails with `useSsh`. */
  authUseSsh: (prompt: number) => call('authUseSsh', { prompt }),
  // Find, over the last `graph` window.
  findText: (repo: number, query: string) => call('findText', { repo, query }),
  findPaths: (repo: number, query: string) => call('findPaths', { repo, query }),
  locateCommit: (repo: number, sha: string) => call('locateCommit', { repo, sha }),
  searchHistory: (repo: number, query: string) => call('searchHistory', { repo, query }),
  // Log files, frontend errors, diagnostics.
  logFrontend: (level: FrontendLevel, message: string, stack: string | null) => call('logFrontend', { level, message, stack }),
  setDebugLogging: (debug: boolean) => call('setDebugLogging', { debug }),
  /** The log directory, or `null` where there is no file logging (the harness). */
  logsDir: () => call('logsDir'),
  diagnostics: (ui: UiDiagnostics) => call('diagnostics', { ui }),
  openLogsFolder: () => call('openLogsFolder'),
  // The write foundation.
  /** Remove stale lock: only if `path`'s mtime is still `mtimeMs`. */
  removeIndexLock: (repo: number, lock: { path: string; mtimeMs: number; ino: number; dev: number }) => call('removeIndexLock', { repo, ...lock }),
  journalState: (repo: number, worktree: string) => call('journalState', { repo, worktree }),
  /** Undo `entry`, the toolbar's; `confirm`: "Undo anyway", the refs as the prompt
   * showed them; `confirmAutostash`: the clean-restore warning was confirmed. */
  // --- `withoutIndex`, "Apply without restoring what was staged?" (a stash's undo/redo) ---
  // `confirmDiscard`, "Undo the stopped cherry-pick?" (`undoStoppedPick`) was confirmed.
  undo: (repo: number, worktree: string, entry: number, confirm: Record<string, string | null> | undefined, confirmAutostash: boolean, withoutIndex = false, confirmDiscard = false) =>
    call('undo', { repo, worktree, entry, ...(confirm && { confirm }), confirmAutostash, ...(withoutIndex && { withoutIndex }), ...(confirmDiscard && { confirmDiscard }) }),
  redo: (repo: number, worktree: string, entry: number, confirmAutostash: boolean, withoutIndex = false) =>
    call('redo', { repo, worktree, entry, confirmAutostash, ...(withoutIndex && { withoutIndex }) }),
  /** The Undo dropdown's row `entry` (`JournalState.history`): an older one is undone out of
   * order, as an entry of its own, when it's independent of every later one. */
  undoEntry: (repo: number, worktree: string, entry: number, confirmAutostash: boolean) =>
    call('undoEntry', { repo, worktree, entry, confirmAutostash }),
  /** The Undo dropdown's rows, read when it opens. */
  journalHistory: (repo: number, worktree: string) => call('journalHistory', { repo, worktree }),
  /** A banner's Apply / Restore; `withoutIndex` after "Apply without restoring
   * what was staged?"; `confirmAutostash`: a Restore's clean-restore warning was confirmed. */
  applyKeptStash: (repo: number, worktree: string, entry: number, withoutIndex: boolean, confirmAutostash: boolean) =>
    call('applyKeptStash', { repo, worktree, entry, withoutIndex, confirmAutostash }),
  /** A banner's × (`dropStash: false`, the stash stays) or Drop stash. */
  dismissBanner: (repo: number, worktree: string, entry: number, dropStash: boolean) => call('dismissBanner', { repo, worktree, entry, dropStash }),
  /** Save the editable working copy. Journaled: Undo
   * puts the file back as it was. */
  writeWorktreeFile: (repo: number, worktree: string, path: string, text: string, base: string) =>
    call('writeWorktreeFile', { repo, worktree, path, text, base }),
  /** A review comment's suggestion applied to the working copy: `text` is the file with its
   * lines in, written behind `base` as a save, under its own Undo entry; `expect`: HEAD at the
   * MR's head, as checked. */
  applySuggestion: (repo: number, worktree: string, path: string, text: string, base: string, expect: Expect) =>
    call('applySuggestion', { repo, worktree, path, text, base, expect }),
  /** A new, empty file (its folders made); journaled, so Undo removes it. */
  createWorktreeFile: (repo: number, worktree: string, path: string) =>
    call('createWorktreeFile', { repo, worktree, path }),
  // Stage and unstage. Immediate writes; not journaled.
  stage: (repo: number, worktree: string, paths: string[]) => call('stage', { repo, worktree, paths }),
  /** `oldPaths`: a rename's sources, unstaged with it. */
  unstage: (repo: number, worktree: string, paths: string[], oldPaths: string[] = []) => call('unstage', { repo, worktree, paths, oldPaths }),
  stageAll: (repo: number, worktree: string) => call('stageAll', { repo, worktree }),
  unstageAll: (repo: number, worktree: string) => call('unstageAll', { repo, worktree }),
  // The staging undo log.
  stagingUndo: (repo: number, worktree: string) => call('stagingUndo', { repo, worktree }),
  stagingRedo: (repo: number, worktree: string) => call('stagingRedo', { repo, worktree }),
  stagingState: (repo: number, worktree: string) => call('stagingState', { repo, worktree }),
  // Commit. Queued; hooks and signing are git's.
  commit: (repo: number, worktree: string, r: { summary: string; description: string; amend: boolean; stageAll: boolean; expect: Expect }) =>
    call('commit', { repo, worktree, ...r }),
  editHeadMessage: (repo: number, worktree: string, message: string, expect: Expect) => call('editHeadMessage', { repo, worktree, message, expect }),
  /** The upstream's short name when HEAD is on it (the pencil's force-push note), else null. */
  headOnUpstream: (repo: number, worktree: string) => call('headOnUpstream', { repo, worktree }),
  // Hunks and lines.
  wipHunks: (repo: number, worktree: string, path: string, staged: boolean) => call('wipHunks', { repo, worktree, path, staged }),
  stagePatch: (repo: number, worktree: string, r: { path: string; staged: boolean; selection: StageSelection; base: WipBase }) =>
    call('stagePatch', { repo, worktree, ...r }),
  // Discards. Journaled; Undo restores the snapshot.
  discard: (repo: number, worktree: string, scope: DiscardScope) => call('discard', { repo, worktree, scope }),
  /** The line bar's counts, after the no-newline tie; read-only. */
  selectionLines: (repo: number, worktree: string, path: string, staged: boolean, selection: StageSelection) =>
    call('selectionLines', { repo, worktree, path, staged, selection }),
  // --- worktrees ---
  worktreeAdd: (repo: number, worktree: string, path: string, branch: WorktreeBranch) => call('worktreeAdd', { repo, worktree, path, branch }),
  worktreeRemove: (repo: number, worktree: string, path: string, force: boolean) => call('worktreeRemove', { repo, worktree, path, force }),
  /** The create dialog's default folder. */
  suggestWorktreePath: (repo: number, branch: string) => call('suggestWorktreePath', { repo, branch }),
  // --- branches ---
  /** Create branch here / the toolbar Branch. */
  createBranch: (repo: number, worktree: string, b: { name: string; start: string; startRef: string | null; checkout: boolean; expect: Expect }, confirmAutostash: boolean) =>
    call('createBranch', { repo, worktree, name: b.name, start: b.start, startRef: b.startRef ?? undefined, checkout: b.checkout, expect: b.expect, confirmAutostash }),
  renameBranch: (repo: number, worktree: string, from: string, to: string, expect: Expect) => call('renameBranch', { repo, worktree, from, to, expect }),
  setUpstream: (repo: number, worktree: string, branch: string, upstream: UpstreamTarget | null) => call('setUpstream', { repo, worktree, branch, upstream }),
  /** `Delete | Local | Remote | Both |`. */
  deleteBranch: (repo: number, worktree: string, d: { branch: string; local: boolean; remote: RemoteBranchRef | null; force: boolean; expect: Expect }) =>
    call('deleteBranch', { repo, worktree, ...d }),
  branchDeletePlan: (repo: number, worktree: string, locals: string[], remotes: RemoteBranchName[]) => call('branchDeletePlan', { repo, worktree, locals, remotes }),
  deleteBranches: (repo: number, worktree: string, d: { locals: LocalBranchRef[]; remotes: RemoteBranchRef[]; unmerged: boolean }) => call('deleteBranches', { repo, worktree, ...d }),
  /** Stash: `message` is the WIP draft, '' for the branch-based name. `paths`: those files and
   * folders only (a WIP file's or folder's Stash), named from them; `part`: their staged or
   * unstaged changes only (the list the Stash was started from). `into`: the latest stash's oid
   * as shown, which the part is added to (Add to stash). */
  stashPush: (repo: number, worktree: string, message: string, paths?: string[], part?: StashPart, into?: string) =>
    call('stashPush', { repo, worktree, message, ...(paths && { paths }), ...(part && { part }), ...(into && { into }) }),
  stashApply: (repo: number, worktree: string, oid: string, pop: boolean, withoutIndex: boolean) =>
    call('stashApply', { repo, worktree, oid, pop, withoutIndex }),
  stashDrop: (repo: number, worktree: string, oid: string) => call('stashDrop', { repo, worktree, oid }),
  /** Resolve a conflicted file. `base`: `conflictFile`'s hash, for a text save. */
  resolveFile: (repo: number, worktree: string, path: string, resolution: Resolution, base: string | undefined, confirmMarkers: boolean, confirmDiscard: boolean) =>
    call('resolveFile', { repo, worktree, path, resolution, base, confirmMarkers, confirmDiscard }),
  /** Mark several conflicted files resolved as they are, at once (a folder's Mark resolved). */
  markResolved: (repo: number, worktree: string, paths: string[], confirmMarkers: boolean) =>
    call('markResolved', { repo, worktree, paths, confirmMarkers }),
  /** Continue, skip or abort a paused rebase. `message`: Continue commits the stopped pick with it. */
  rebaseControl: (repo: number, worktree: string, action: RebaseAction, message?: string) => call('rebaseControl', { repo, worktree, action, message }),
  /** The same for a cherry-pick or revert in progress. */
  pickControl: (repo: number, worktree: string, action: RebaseAction, message?: string) => call('pickControl', { repo, worktree, action, message }),
  /** Who a commit in `worktree` is made as (git's resolution); `null`: git has no identity. */
  gitIdentity: (repo: number | null, worktree: string | null) => call('gitIdentity', { repo, worktree }),
  commitIdentity: (repo: number, worktree: string) => call('commitIdentity', { repo, worktree }),
  /** Settings › Network: the settings' problems, the environment's proxy, git's own config (read as `gitIdentity`). */
  networkStatus: (repo: number | null, worktree: string | null) => call('networkStatus', { repo, worktree }),
  /** The manual proxy's password into the token store (`null` deletes it): where it went. */
  setProxyPassword: (password: string | null) => call('setProxyPassword', { password }),
  mergeAbort: (repo: number, worktree: string) => call('mergeAbort', { repo, worktree }),
  /** A paused merge or rebase ended outside GitVolt: close its journal entry. */
  settlePaused: (repo: number, worktree: string) => call('settlePaused', { repo, worktree }),
  /** Push `branch`: `target` + `setUpstream` for a branch with no upstream; `lease` forces. */
  push: (repo: number, worktree: string, branch: string, opts: { target?: PushTarget; setUpstream?: boolean; lease?: Lease; expect?: Expect } = {}) =>
    call('push', { repo, worktree, branch, ...opts, expect: opts.expect ?? { head: null, refs: {} } }),
  /** Merge or rebase HEAD's branch with `target`. `updateRefs` is explicit for a rebase. */
  integrate: (repo: number, worktree: string, kind: IntegrateKind, target: string, opts: { updateRefs?: boolean; ffOnly?: boolean; confirmAutostash?: boolean; expect?: Expect } = {}) =>
    call('integrate', { repo, worktree, kind, target, updateRefs: opts.updateRefs, ffOnly: opts.ffOnly, expect: opts.expect ?? NO_EXPECT, confirm: { autostash: opts.confirmAutostash ?? false } }),
  integratePreview: (repo: number, worktree: string, kind: IntegrateKind, target: string) => call('integratePreview', { repo, worktree, kind, target }),
  fastForward: (repo: number, worktree: string, branch: string, to: string) => call('fastForward', { repo, worktree, branch, to, expect: NO_EXPECT }),
  /** Pull; `branch` defaults to HEAD's. */
  pull: (repo: number, worktree: string, mode: PullMode, opts: { branch?: string; confirmAutostash?: boolean } = {}) =>
    call('pull', { repo, worktree, mode, branch: opts.branch, expect: NO_EXPECT, confirm: { autostash: opts.confirmAutostash ?? false } }),
  /** Checkout; `onDiverged: 'reset'` after the diverged dialog's Reset. */
  checkout: (repo: number, worktree: string, target: CheckoutTarget, expect: Expect, confirmAutostash: boolean, onDiverged?: OnDiverged) =>
    call('checkout', { repo, worktree, target, expect, confirmAutostash, ...(onDiverged && { onDiverged }) }),
  /** Reset X to this commit; `discard` after "discard changes to N files?". */
  reset: (repo: number, worktree: string, to: string, mode: ResetMode, expect: Expect, discard: boolean) =>
    call('reset', { repo, worktree, to, mode, expect, discard }),
  /** The merge tool's data for one conflicted file; `null` once it isn't conflicted. */
  conflictFile: (repo: number, worktree: string, path: string) => call('conflictFile', { repo, worktree, path }),
  /** One page of `path`'s history from `rev` (null: the worktree's HEAD), newest first. */
  fileHistory: (repo: number, worktree: string, path: string, rev: string | null, skip: number, limit: number) =>
    call('fileHistory', { repo, worktree, path, rev: rev ?? undefined, skip, limit }),
  /** The File History opened with these arguments closed: the core stops its walk. */
  fileHistoryClose: (repo: number, worktree: string, path: string, rev: string | null) =>
    call('fileHistoryClose', { repo, worktree, path, rev: rev ?? undefined }),
  /** `path` at `rev`, line by line. */
  blame: (repo: number, worktree: string, rev: string, path: string) => call('blame', { repo, worktree, rev, path }),
  /** Restore `path` as in `sha` into the working tree, unstaged; `confirm` after "replace your changes?". */
  restoreFile: (repo: number, worktree: string, sha: string, path: string, confirm: boolean) =>
    call('restoreFile', { repo, worktree, sha, path, confirm }),
  // --- Git LFS (lfs/) ---
  /** Whether the repository uses LFS, and git-lfs's version (null: not installed). */
  /** `recheck`: read git-lfs's version again (else the session's). */
  lfsStatus: (repo: number, recheck = false) => call('lfsStatus', { repo, ...(recheck ? { recheck } : {}) }),
  /** Which of `paths` LFS stores, by `worktree`'s attributes. */
  lfsTracked: (repo: number, worktree: string, paths: string[]) => call('lfsTracked', { repo, worktree, paths }),
  lfsFetch: (repo: number, worktree: string) => call('lfsFetch', { repo, worktree }),
  lfsPull: (repo: number, worktree: string) => call('lfsPull', { repo, worktree }),
  /** One file's LFS objects at `refs` (commit ids; none: HEAD's); `oids`: the ones the diff lacks. */
  lfsDownload: (repo: number, worktree: string, path: string, refs: string[], oids: string[]) =>
    call('lfsDownload', { repo, worktree, path, refs, oids }),
  /** `git lfs track` / `untrack` of a `*.<ext>` pattern: `.gitattributes` edited, undoable. */
  lfsTrack: (repo: number, worktree: string, pattern: string) => call('lfsTrack', { repo, worktree, pattern }),
  lfsUntrack: (repo: number, worktree: string, pattern: string) => call('lfsUntrack', { repo, worktree, pattern }),
  // --- end Git LFS ---
  // --- tags ---
  /** Create tag here: `message` null for a lightweight tag. */
  createTag: (repo: number, worktree: string, t: { name: string; target: string; message: string | null }) =>
    call('createTag', { repo, worktree, name: t.name, target: t.target, message: t.message ?? undefined }),
  // --- Git flow ---
  /** Set git flow up: its settings, and the development branch when it's missing. */
  gitflowInit: (repo: number, worktree: string, config: GitflowConfig) => call('gitflowInit', { repo, worktree, config }),
  /** Finish a feature, release or hotfix: `tag` the release's tag name (null: the prefixes'),
   * `tagMessage` null for a lightweight tag. */
  gitflowFinish: (repo: number, worktree: string, f: { branch: string; tag: string | null; tagMessage: string | null; keep: boolean; expect: Expect }) =>
    call('gitflowFinish', { repo, worktree, branch: f.branch, tag: f.tag ?? undefined, tagMessage: f.tagMessage ?? undefined, keep: f.keep, expect: f.expect }),
  /** The tag an earlier finish of a release or hotfix put on production, which Finish keeps. */
  gitflowFinishedTag: (repo: number, branch: string) => call('gitflowFinishedTag', { repo, branch }),
  // --- end Git flow ---
  /** `Delete | Local | Remote | Both |` on a tag. */
  deleteTag: (repo: number, worktree: string, d: { name: string; local: boolean; remote: string | null }) =>
    call('deleteTag', { repo, worktree, name: d.name, local: d.local, remote: d.remote ?? undefined }),
  /** Push one tag, or every tag (`tag` null), to `remote`. */
  pushTags: (repo: number, worktree: string, remote: string, tag: string | null) =>
    call('pushTags', { repo, worktree, remote, tag: tag ?? undefined }),
  /** The interactive rebase editor's plan: `branch`'s commits since `base`, its chips, the tips it expects. */
  rebasePlan: (repo: number, worktree: string, branch: string, base: string) => call('rebasePlan', { repo, worktree, branch, base }),
  /** Start the interactive rebase: rows newest first; `expect` from the plan. `updateRefs`: the
   * stacked-branches checkbox (false: the existing branches the chips would move stay). */
  interactiveRebase: (repo: number, worktree: string, req: { branch: string; base: string; expect: Record<string, string>; rows: RebaseRow[]; chips: ChipPlan[]; updateRefs?: boolean; confirmAutostash?: boolean }) =>
    call('interactiveRebase', { repo, worktree, branch: req.branch, base: req.base, expect: req.expect, rows: req.rows, chips: req.chips, updateRefs: req.updateRefs, confirm: { autostash: req.confirmAutostash ?? false } }),
  /** Conflict prediction for a plan (a read). */
  predictRebase: (repo: number, worktree: string, base: string, rows: RebaseRow[]) => call('predictRebase', { repo, worktree, base, rows }),
  /** The active profile's forge accounts and their last known status (no network). */
  forgeAccounts: () => call('forgeAccounts'),
  /** Checks the token against the host and keeps it (system keyring, else the 0600 file). `account`
   * replaces that account's token; omitted, it replaces the same user's or adds another account. */
  addForgeAccount: (host: string, kind: ForgeKind, token: string, account?: string) => call('addForgeAccount', { host, kind, token, account: account ?? null }),
  /** Removes one account and its token; `account` omitted removes the host's first. */
  removeForgeAccount: (host: string, account?: string) => call('removeForgeAccount', { host, account: account ?? null }),
  /** The forge's prefilled "new token" page: open it with `openUrl`. */
  forgeTokenPage: (host: string, kind: ForgeKind, classic?: boolean) => call('forgeTokenPage', { host, kind, classic: classic ?? false }),
  /** The forge `host` runs: by its name, else asked without a token; `generic` when neither says. */
  detectForge: (host: string) => call('detectForge', { host }),
  /** Reword an older commit of HEAD's branch in place; `confirmAutostash` after the clean-restore question. */
  rewordCommit: (repo: number, worktree: string, oid: string, message: string, expect: Expect, confirmAutostash = false, updateRefs?: boolean) =>
    call('rewordCommit', { repo, worktree, oid, message, updateRefs, expect, confirm: { autostash: confirmAutostash } }),
  // --- cherry-pick and revert ---
  /** Cherry-pick `oids` (newest first, as the graph lists them) onto HEAD's branch, oldest first. */
  cherryPick: (repo: number, worktree: string, oids: string[], opts: { noCommit: boolean; confirmAutostash?: boolean; expect?: Expect }) =>
    call('cherryPick', { repo, worktree, oids, noCommit: opts.noCommit, expect: opts.expect ?? NO_EXPECT, confirm: { autostash: opts.confirmAutostash ?? false } }),
  /** Revert `oids` (newest first) on HEAD's branch, newest first. */
  revert: (repo: number, worktree: string, oids: string[], opts: { noCommit: boolean; confirmAutostash?: boolean; expect?: Expect }) =>
    call('revert', { repo, worktree, oids, noCommit: opts.noCommit, expect: opts.expect ?? NO_EXPECT, confirm: { autostash: opts.confirmAutostash ?? false } }),
  /** The repo's open MRs/PRs for the sidebar section. */
  forgeMrList: (repo: number, filter: MrFilter) => call('forgeMrList', { repo, filter }),
  /** The badges: `refs` are the local branches' upstreams, newest tip first. */
  forgeBranchMrs: (repo: number, refs: string[]) => call('forgeBranchMrs', { repo, refs }),
  /** The graph's Pipeline status column: the pipelines of `shas` (commits on screen that the forge
   * has); only those `ask` lets through may cost a request. */
  forgeCommitPipelines: (repo: number, shas: string[], ask: PipelineAsk) => call('forgeCommitPipelines', { repo, shas, ask }),
  /** The list and badges the last session left, without a request (null: none kept). */
  forgeCachedMrs: (repo: number, refs: string[], filter: MrFilter) => call('forgeCachedMrs', { repo, refs, filter }),
  forgeRefresh: (repo: number) => call('forgeRefresh', { repo }),
  forgeMrDetail: (repo: number, number: number) => call('forgeMrDetail', { repo, number }),
  forgeMrCard: (repo: number, number: number) => call('forgeMrCard', { repo, number }),
  forgeMrDiscussions: (repo: number, number: number) => call('forgeMrDiscussions', { repo, number }),
  forgeProjectByPath: (repo: number, path: string) => call('forgeProjectByPath', { repo, path }),
  forgeReply: (repo: number, number: number, discussion: string | null, body: string) => call('forgeReply', { repo, number, discussion, body }),
  forgeApprove: (repo: number, number: number) => call('forgeApprove', { repo, number }),
  forgeRequestChanges: (repo: number, number: number, body: string) => call('forgeRequestChanges', { repo, number, body }),
  /** The review composer's Comment, Approve or Request changes. */
  forgeReview: (repo: number, number: number, review: ReviewSubmit) => call('forgeReview', { repo, number, review }),
  /** How many reviewers and assignees `remote`'s project's MRs/PRs may have (cached a day in the core). */
  forgePeopleLimits: (repo: number, remote: string) => call('forgePeopleLimits', { repo, remote }),
  /** The MR/PR's notifications on or off: the state after. */
  forgeSetSubscribed: (repo: number, number: number, on: boolean) => call('forgeSetSubscribed', { repo, number, on }),
  // --- comment actions ---
  /** Adds (`on`) or removes the user's `name` reaction on a note: its reactions after. */
  forgeReact: (repo: number, number: number, note: NoteRef, name: string, on: boolean) => call('forgeReact', { repo, number, note, name, on }),
  forgeEditNote: (repo: number, number: number, note: NoteRef, body: string) => call('forgeEditNote', { repo, number, note, body }),
  forgeDeleteNote: (repo: number, number: number, note: NoteRef) => call('forgeDeleteNote', { repo, number, note }),
  forgeResolve: (repo: number, number: number, discussion: string, resolved: boolean) => call('forgeResolve', { repo, number, discussion, resolved }),
  // --- end comment actions ---
  // --- review comments ---
  /** The MR/PR's files with each one's commentable lines: worked out in the repository when `refs`
   * (the drafts' read has them) are given and their commits are there, else the forge's diff. */
  forgeReviewDiff: (repo: number, number: number, refs?: DiffRefs | null) => call('forgeReviewDiff', { repo, number, ...(refs ? { refs } : {}) }),
  /** The user's pending review: its drafts and the diff refs. */
  forgeReviewDrafts: (repo: number, number: number) => call('forgeReviewDrafts', { repo, number }),
  forgeAddDraft: (repo: number, number: number, comment: NewReviewComment) => call('forgeAddDraft', { repo, number, comment }),
  /** The draft with its new body (no position: keep the one you have). */
  forgeEditDraft: (repo: number, number: number, id: string, body: string) => call('forgeEditDraft', { repo, number, id, body }),
  forgeDeleteDraft: (repo: number, number: number, id: string) => call('forgeDeleteDraft', { repo, number, id }),
  forgeSubmitReview: (repo: number, number: number, review: ReviewSubmit) => call('forgeSubmitReview', { repo, number, review }),
  /** How many drafts went. */
  forgeDiscardReview: (repo: number, number: number) => call('forgeDiscardReview', { repo, number }),
  forgeCommentNow: (repo: number, number: number, comment: NewReviewComment) => call('forgeCommentNow', { repo, number, comment }),
  // --- end review comments ---
  forgeMerge: (repo: number, number: number, options: MergeOptions) => call('forgeMerge', { repo, number, options }),
  forgeSetAutoMerge: (repo: number, number: number, options: MergeOptions) => call('forgeSetAutoMerge', { repo, number, options }),
  forgeCancelAutoMerge: (repo: number, number: number) => call('forgeCancelAutoMerge', { repo, number }),
  /** The forge brings the source branch up to date with its target (GitLab's Rebase, GitHub's Update branch), only while its head is `expectedSha`; it waits a while for the forge to finish. */
  forgeUpdateBranch: (repo: number, number: number, how: BranchUpdate, expectedSha: string | null) => call('forgeUpdateBranch', { repo, number, how, expectedSha }),
  forgeEditMr: (repo: number, number: number, edit: MrEdit) => call('forgeEditMr', { repo, number, edit }),
  forgeSetDraft: (repo: number, number: number, draft: boolean) => call('forgeSetDraft', { repo, number, draft }),
  /** The common ancestor of two commits; null when the repo lacks one of them. */
  mergeBase: (repo: number, a: string, b: string) => call('mergeBase', { repo, a, b }),
  /** The commits `tip` has that `base` hasn't (`base..tip`), oldest first, at most `limit` (`truncated`: there are more, these the newest); null when the repo lacks either. */
  rangeCommits: (repo: number, base: string, tip: string, limit: number) => call('rangeCommits', { repo, base, tip, limit }),
  // --- the Create flyout ---
  forgeCreateContext: (repo: number, remote: string, sourceRemote: string, branch: string, target: string) =>
    call('forgeCreateContext', { repo, remote, sourceRemote, branch, target }),
  forgeSearchUsers: (repo: number, remote: string, query: string) => call('forgeSearchUsers', { repo, remote, query }),
  forgeLabels: (repo: number, remote: string, query: string) => call('forgeLabels', { repo, remote, query }),
  forgeCreateMr: (repo: number, remote: string, req: CreateMr) => call('forgeCreateMr', { repo, remote, req }),
  forgeCompleteCreate: (repo: number, remote: string, number: number, req: CreateMr, parts: CreatePart[]) =>
    call('forgeCompleteCreate', { repo, remote, number, req, parts }),
  /** A stack's MRs/PRs: `branches` bottom → top, `base` the forge branch the bottom targets, `baseRef` the local ref it sits on. */
  forgeStack: (repo: number, branches: string[], base: string, baseRef: string) => call('forgeStack', { repo, branches, base, baseRef }),
  /** Rewrites the Stack table in each open MR/PR (managed stacks only). */
  forgeSyncStack: (repo: number, branches: string[], base: string) => call('forgeSyncStack', { repo, branches, base }),
  forgeRetarget: (repo: number, number: number, target: string) => call('forgeRetarget', { repo, number, target }),
};

/** `Expect` with nothing to check (the backend's own default). */
const NO_EXPECT: Expect = { head: null, refs: {} };

export function errorMessage(e: unknown): string {
  if (e && typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message);
  return String(e);
}
