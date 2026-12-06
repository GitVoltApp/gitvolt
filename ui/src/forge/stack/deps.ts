import { api } from '../../api/client';
import type { CreateMr } from '../../api/gen/CreateMr';
import type { CreateOutcome } from '../../api/gen/CreateOutcome';
import type { ForgeKind } from '../../api/gen/ForgeKind';
import type { ForgeMr } from '../../api/gen/ForgeMr';
import type { ForgeProject } from '../../api/gen/ForgeProject';
import { useRuntime } from '../../app/runtime';
import type { WriteCtx } from '../../write/client';
import { forgeOf, mrForLabel, noteForgeWritten } from '../mrStore';
export { noteForgeWritten };
import { notifyForgeWrite } from '../usePolling';

/**
 * The stack code's only imports from the MR/PR store, poller and create flow. Everything
 * else in `forge/stack/` imports them from here, so a renamed name is a change to this file only.
 */
export { useForge, useTabForge, useTabForgeField } from '../mrStore'; // the zustand store (`byTab`)
export { openMrView } from '../poll'; // (tabId, number) => void

/** The tab's target project: `forgeOf`, once its poller found an account for it. */
export interface ForgeTarget { remote: string; kind: ForgeKind; project: ForgeProject }
export function forgeTarget(tabId: string): ForgeTarget | null {
  const { remote, kind, project } = forgeOf(tabId);
  return remote && kind && project ? { remote, kind, project } : null;
}

/**
 * A branch's newest MR/PR in the target project, any state: through the branch's remote
 * refs (the open list) or its local branch's upstream (the any-state lookups).
 */
export function branchMr(tabId: string, branch: string): ForgeMr | null {
  return branchMrs(tabId)(branch);
}

/**
 * `branchMr` for one pass (the chain, the after-merge flow): the tab's branches indexed once,
 * each answer kept. A branch gone locally and on the remote (a merged bottom, cleaned up) is
 * still found through `refs/remotes/<target remote>/<branch>`, which the poll asks about as the
 * target of an open MR/PR (`upstreamRefsOf`).
 */
export function branchMrs(tabId: string): (branch: string) => ForgeMr | null {
  const sb = useRuntime.getState().tabs[tabId]?.sidebar;
  const tab = forgeOf(tabId);
  // The badges, then the merged or closed MRs/PRs that badge nothing (a merged bottom whose branch is gone).
  const f = { ...tab, byRef: { ...tab.history, ...tab.byRef } };
  const locals = new Map((sb?.locals ?? []).map((l) => [l.name, l.fullName]));
  const remotes = new Map<string, { fullName: string }[]>();
  for (const g of sb?.remotes ?? []) for (const b of g.branches) remotes.set(b.name, [...(remotes.get(b.name) ?? []), b]);
  // The badges come from the forge's open list without pipelines (no request per MR/PR): a row's marks are the MR list's, as the sidebar's row for it.
  const listed = new Map((tab.list?.mrs ?? []).map((m) => [m.number, m]));
  const marks = (mr: ForgeMr | null): ForgeMr | null => {
    const l = mr && listed.get(mr.number);
    return l && l.targetProject === mr.targetProject ? { ...mr, pipeline: l.pipeline, autoMerge: l.autoMerge } : mr;
  };
  const memo = new Map<string, ForgeMr | null>();
  return (branch) => {
    const hit = memo.get(branch);
    if (hit !== undefined) return hit;
    const mr = marks(mrForLabel(f, { local: locals.get(branch) ?? null, remotes: remotes.get(branch) ?? [] })?.mr ?? (f.remote ? f.byRef[`refs/remotes/${f.remote}/${branch}`] : undefined) ?? null);
    memo.set(branch, mr);
    return mr;
  };
}

/** Create one MR/PR (`forgeCreateMr`); the poller polls at once, as after the Create flyout's own create. */
export type MrDraft = { remote: string } & CreateMr;
export async function createMr(ctx: WriteCtx, { remote, ...req }: MrDraft): Promise<CreateOutcome> {
  const out = await api.forgeCreateMr(ctx.repoId, remote, req);
  noteForgeWritten(ctx.tabId); // a poll already under way may predate this answer
  notifyForgeWrite(ctx.tabId);
  return out;
}
