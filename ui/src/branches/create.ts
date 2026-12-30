import { api } from '../api/client';
import { useRuntime } from '../app/runtime';
import { tabStore } from '../app/tabStores';
import { openNameBoxOnRow, rowShows, type NameWrite } from '../names/store';
import { withHeadMove } from '../pending/head';
import { displayChord } from '../ui/platformKeys';
import { runWrite, type WriteCtx } from '../write/client';
import { branchNameError } from './branchName';

/** Where the branch starts: the commit, and the ref it was asked from (a remote-tracking one sets
 * the upstream, per `branch.autoSetupMerge`). */
export interface BranchStart { sha: string; ref: string | null }

/** A name a local branch already has, from the loaded sidebar. */
const taken = (tabId: string, name: string) => !!useRuntime.getState().tabs[tabId]?.sidebar?.locals.some((b) => b.name === name);

/** git's rules for a branch name, then "not already a branch": the box's live check. */
export const branchCreateError = (tabId: string, v: string): string | null =>
  branchNameError(v) ?? (taken(tabId, v) ? `A branch named ${v} already exists` : null);

/** The write: a CAS create, the upstream per autoSetupMerge, and a switch to it when
 * `checkout` (the default: the backend's create-and-checkout path, with its checks). */
export async function createBranch(ctx: WriteCtx, start: BranchStart, name: string, checkout = true, box?: NameWrite): Promise<void> {
  const write = () => runWrite(ctx, (ok) => api.createBranch(ctx.repoId, ctx.worktree, { name, start: start.sha, startRef: start.ref, checkout, expect: { head: null, refs: { [`refs/heads/${name}`]: null } } }, ok), { onSuccess: box?.kept, handle: box?.handle });
  await (checkout ? withHeadMove(ctx, { branch: name, sha: start.sha }, write) : write());
}

/** The hint under the box while the name is fine (or empty). */
export const BRANCH_INPUT_HINT = `Enter: create and check out · ${displayChord('Mod+Enter')}: create only · Esc: cancel`;

/**
 * Create branch here and the toolbar Branch button: its name typed on the commit's row
 * (`names/store.ts`), the row selected first, which scrolls it into view; in a panel
 * where there's no row to put it in.
 * `keepSelection`: once the box closes (created or cancelled), the selection goes back to what
 * it was (the commit panel's Create branch… comes back to the WIP it was started from).
 */
export async function createBranchAt(ctx: WriteCtx, start: BranchStart, { keepSelection = false } = {}): Promise<void> {
  const store = tabStore(ctx.tabId);
  const before = keepSelection && rowShows(ctx.tabId, start.sha) ? store?.getState().snapshotSelection() : null;
  if (rowShows(ctx.tabId, start.sha)) store?.getState().selectCommitById(start.sha);
  await openNameBoxOnRow(ctx.tabId, start.sha, {
    title: start.ref ? `Create a branch from ${start.ref.replace(/^refs\/(heads|remotes)\//, '')}` : `Create a branch at ${start.sha.slice(0, 7)}`,
    label: 'Branch name',
    placeholder: 'enter branch name',
    hint: BRANCH_INPUT_HINT,
    validate: (v) => branchCreateError(ctx.tabId, v),
    submit: (name, { alt }, box) => createBranch(ctx, start, name, !alt, box),
    at: () => start.sha,
    onClose: () => { if (before) store?.getState().restoreSelection(before); },
  });
}
