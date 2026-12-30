import { api } from '../api/client';
import { askedFrom, localsOf, openNameBox, openNameBoxOnRow, rowShows, type NameSpec } from '../names/store';
import { sidebarBranchRow } from '../sidebar/sidebarNav';
import { runWrite, type WriteCtx } from '../write/client';
import { branchNameError } from './branchName';

export const RENAME_INPUT_HINT = 'Enter: rename · Esc: cancel';

/** Rename: always `git branch -m`, behind the check that `name` is still where it was last read
 * (`oid`, then each refresh) and the new name is free. Typed on the branch it was asked on: `sideKey`
 * the sidebar row whose menu it was, else its commit's row; where that one isn't on screen, the
 * other, and a panel where neither is. */
export async function renameBranch(ctx: WriteCtx, name: string, oid: string, sideKey?: string): Promise<void> {
  const local = () => localsOf(ctx.tabId).find((b) => b.name === name);
  const spec: NameSpec = {
    title: `Rename ${name}`,
    label: 'New name',
    placeholder: 'enter branch name',
    hint: RENAME_INPUT_HINT,
    initial: name,
    validate: (v) => branchNameError(v) ?? (localsOf(ctx.tabId).some((b) => b.name === v) ? `A branch named ${v} already exists` : null),
    submit: (to, _, box) => runWrite(ctx, () => api.renameBranch(ctx.repoId, ctx.worktree, name, to, { head: null, refs: { [`refs/heads/${name}`]: local()?.target ?? oid, [`refs/heads/${to}`]: null } }), { onSuccess: box.kept, handle: box.handle }),
    at: () => local()?.target ?? null,
    gone: `${name} no longer exists: nothing was renamed`,
  };
  const row = rowShows(ctx.tabId, oid);
  const side = sideKey || !row ? sidebarBranchRow(ctx.tabId, `refs/heads/${name}`, sideKey) : null;
  if (side) return void openNameBox(ctx.tabId, { kind: 'side', key: side }, spec);
  if (!row) return void openNameBox(ctx.tabId, { kind: 'float', from: askedFrom() }, spec);
  await openNameBoxOnRow(ctx.tabId, oid, spec);
}
