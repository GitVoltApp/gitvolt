import { Trash2 } from 'lucide-react';
import { create } from 'zustand';
import { api } from '../api/client';
import type { BulkDeletePlan } from '../api/gen/BulkDeletePlan';
import type { BulkDeleteResult } from '../api/gen/BulkDeleteResult';
import type { DeleteCheck } from '../api/gen/DeleteCheck';
import { useRuntime, worktreeOf } from '../app/runtime';
import type { MenuRow } from '../menu/types';
import { withPending } from '../pending/store';
import { clearPicks, pickedCount, type Picked } from '../sidebar/picks';
import { useToast } from '../ui/toastStore';
import { runWrite, type WriteCtx } from '../write/client';

/**
 * Deleting several branches at once: the sidebar's selection or a folder. A modal dialog, the one
 * exception to arming in place (AGENTS.md): it lists every branch it will delete, local and per
 * remote, the skipped ones with why, the unmerged ones behind their own box, each remote's behind
 * its own; its red button names the exact action, and the keyboard starts on Cancel
 * (`BulkDeleteDialog.tsx`). GPUI: `refs/bulk_delete.rs`.
 */

/** One branch of the plan: `remote` for a remote branch; `oid`, the local tip or the remote one's lease. */
export interface Planned { remote: string | null; branch: string; oid: string; check: DeleteCheck }
/** The core's plan, and whether only remote branches were picked (their boxes then start ticked). */
export interface BulkPlan { branches: Planned[]; onlyRemote: boolean }

export function planOf(p: BulkDeletePlan): BulkPlan {
  return {
    onlyRemote: p.locals.length === 0,
    branches: [
      ...p.locals.map((l) => ({ remote: null, branch: l.branch, oid: l.oid ?? '', check: l.check })),
      ...p.remotes.map((r) => ({ remote: r.remote, branch: r.branch, oid: r.lease ?? '', check: r.check })),
    ],
  };
}

export const shownName = (b: Planned) => (b.remote ? `${b.remote}/${b.branch}` : b.branch);
export const branchesWord = (n: number) => `${n} ${n === 1 ? 'branch' : 'branches'}`;
const commitsWord = (n: number) => `${n} ${n === 1 ? 'commit' : 'commits'}`;

/** The remotes it would delete on, in order. */
export function planRemotes(plan: BulkPlan): string[] {
  const out: string[] = [];
  for (const b of plan.branches) if (b.remote && b.check.status === 'ok' && !out.includes(b.remote)) out.push(b.remote);
  return out;
}

export const unmergedCount = (plan: BulkPlan) => plan.branches.filter((b) => b.check.status === 'unmerged').length;
export const skippedCount = (plan: BulkPlan) => plan.branches.filter((b) => b.check.status === 'skipped').length;

/** The local branches and the remote ones the boxes leave in. */
export function chosen(plan: BulkPlan, unmerged: boolean, remotes: ReadonlySet<string>): { locals: Planned[]; remotes: Planned[] } {
  return {
    locals: plan.branches.filter((b) => !b.remote && (b.check.status === 'ok' || (unmerged && b.check.status === 'unmerged'))),
    remotes: plan.branches.filter((b) => b.check.status === 'ok' && !!b.remote && remotes.has(b.remote)),
  };
}

/** "Delete 7 branches", "Delete 7 branches and 2 on origin", "Delete 2 branches on origin"; "Nothing to delete". */
export function bulkLabel(local: number, remote: [string, number][]): string {
  const on = remote.map(([r, n]) => `${n} on ${r}`);
  const and = (parts: string[]) => (parts.length < 2 ? parts.join('') : `${parts.slice(0, -1).join(', ')} and ${parts[parts.length - 1]}`);
  if (local === 0 && on.length === 0) return 'Nothing to delete';
  if (on.length === 0) return `Delete ${branchesWord(local)}`;
  if (local === 0) return `Delete ${and([`${branchesWord(remote[0][1])} on ${remote[0][0]}`, ...on.slice(1)])}`;
  return `Delete ${and([branchesWord(local), ...on])}`;
}

/** The red button's words for what the boxes leave in. */
export function buttonLabel(plan: BulkPlan, unmerged: boolean, remotes: ReadonlySet<string>): string {
  const c = chosen(plan, unmerged, remotes);
  const per = planRemotes(plan)
    .map((r): [string, number] => [r, c.remotes.filter((b) => b.remote === r).length])
    .filter(([, n]) => n > 0);
  return bulkLabel(c.locals.length, per);
}

/** What's listed above the list, always in view: "5 local branches, 2 on origin · 1 unmerged · 2 skipped". */
export function bulkCounts(plan: BulkPlan): string {
  const locals = plan.branches.filter((b) => !b.remote && b.check.status !== 'skipped').length;
  const parts = [
    ...(locals > 0 ? [`${locals} local ${locals === 1 ? 'branch' : 'branches'}`] : []),
    ...planRemotes(plan).map((r) => `${plan.branches.filter((b) => b.check.status === 'ok' && b.remote === r).length} on ${r}`),
  ];
  let text = parts.length ? parts.join(', ') : 'Nothing to delete';
  if (unmergedCount(plan) > 0) text += ` · ${unmergedCount(plan)} unmerged`;
  if (skippedCount(plan) > 0) text += ` · ${skippedCount(plan)} skipped`;
  return text;
}

/** An unmerged branch's mark. */
export const unmergedNote = (c: DeleteCheck) => (c.status === 'unmerged' ? `unmerged: ${commitsWord(c.commits)} not in ${c.into}` : null);

/** The toast after a bulk delete where not everything went: what failed and why, what was left out. Null when all went. */
export function bulkSummary(results: BulkDeleteResult[]): string | null {
  const name = (x: BulkDeleteResult) => (x.remote ? `${x.remote}/${x.branch}` : x.branch);
  const withStatus = (s: string) => results.filter((x) => x.status === s).map((x) => `${name(x)} (${x.message ?? ''})`);
  const failed = withStatus('failed');
  const skipped = withStatus('skipped');
  if (failed.length === 0 && skipped.length === 0) return null;
  const deleted = results.filter((x) => x.status === 'deleted').length;
  let text = `Deleted ${deleted} of ${branchesWord(results.length)}.`;
  if (failed.length) text += ` Failed: ${failed.join(', ')}.`;
  if (skipped.length) text += ` Left: ${skipped.join(', ')}.`;
  return text;
}

interface Open { id: number; ctx: WriteCtx; plan: BulkPlan }
let nextId = 0;
export const useBulkDelete = create<{ open: Open | null }>(() => ({ open: null }));

export const closeBulkDelete = () => useBulkDelete.setState({ open: null });

/** The selection's or a folder's "Delete N branches…": the plan, then its dialog. */
export async function openBulkDelete(ctx: WriteCtx, picked: Picked): Promise<void> {
  if (pickedCount(picked) === 0) return;
  try {
    const p = await api.branchDeletePlan(ctx.repoId, ctx.worktree, picked.locals, picked.remotes);
    useBulkDelete.setState({ open: { id: ++nextId, ctx, plan: planOf(p) } });
  } catch (e) {
    useToast.getState().show((e as { message?: string })?.message ?? String(e), { error: true });
  }
}

/** The dialog's Delete: one write; what didn't go, in a toast. */
export async function runBulkDelete(ctx: WriteCtx, locals: Planned[], remotes: Planned[], unmerged: boolean): Promise<void> {
  const refs = [...locals.map((b) => `refs/heads/${b.branch}`), ...remotes.map((b) => `refs/remotes/${b.remote}/${b.branch}`)];
  clearPicks(ctx.tabId);
  const send = () => api.deleteBranches(ctx.repoId, ctx.worktree, {
    locals: locals.map((b) => ({ branch: b.branch, oid: b.oid })),
    remotes: remotes.map((b) => ({ remote: b.remote ?? '', branch: b.branch, lease: b.oid })),
    unmerged,
  });
  const out = await withPending(ctx.tabId, refs, 'delete', () => runWrite(ctx, send, { origin: null }));
  const text = out ? bulkSummary(out.results) : null;
  if (text) useToast.getState().show(text, { error: true });
}

/** The tab's write target now, for a menu row or a key that runs later. */
export function writeCtxOf(tabId: string): WriteCtx | null {
  const rt = useRuntime.getState().tabs[tabId];
  const worktree = worktreeOf(rt);
  return rt?.repo && worktree ? { tabId, repoId: rt.repo.id, worktree } : null;
}

/** `Delete N branches…`, opening the bulk delete's dialog; off with none. */
export function bulkRow(tabId: string, picked: Picked, tooltip: string): MenuRow {
  const n = pickedCount(picked);
  return {
    kind: 'action', id: 'branch.deleteSelected', label: `Delete ${branchesWord(n)}…`, icon: Trash2, tooltip,
    run: () => { const ctx = writeCtxOf(tabId); if (ctx) void openBulkDelete(ctx, picked); },
    ...(n === 0 ? { disabledReason: 'No branches here' } : {}),
  };
}
