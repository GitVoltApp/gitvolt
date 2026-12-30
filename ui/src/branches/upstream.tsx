import { GitBranch, X } from 'lucide-react';
import { useMemo } from 'react';
import { create } from 'zustand';
import { api } from '../api/client';
import { registerAppSlot } from '../app/slots';
import { useRuntime } from '../app/runtime';
import { defaultRemote } from '../sync/push';
import { RefPicker, type PickAction, type PickItem } from '../ui/RefPicker';
import { runWrite, type WriteCtx } from '../write/client';
import { branchNameError } from './branchName';

interface Req { ctx: WriteCtx; branch: string; anchor: DOMRect }
const usePicker = create<{ req: Req | null }>(() => ({ req: null }));

/** Set upstream (the Push ▾ "Change upstream" too): a remote branch, or None. */
export function pickUpstream(ctx: WriteCtx, branch: string, anchor: DOMRect): void {
  usePicker.setState({ req: { ctx, branch, anchor } });
}

const NONE = '\u0000none';

/** The remote and branch `typed` names, split at the longest remote it starts with (a remote's name
 * may hold `/`), one without a remote taking `fallback`; or why it can't be one the next push creates. */
export function newUpstream(typed: string, remotes: readonly { name: string; branches: readonly { name: string }[] }[], fallback: string): { remote: string; branch: string } | { why: string } {
  const v = typed.trim();
  if (!v) return { why: 'Type its name above' };
  if (!remotes.length) return { why: 'This repository has no remote to push to' };
  const named = remotes.map((r) => r.name).filter((r) => v.startsWith(`${r}/`)).sort((a, b) => b.length - a.length)[0];
  const remote = named ?? fallback;
  const branch = named === undefined ? v : v.slice(named.length + 1);
  if (!branch) return { why: `Type the branch's name after ${remote}/` };
  const error = branchNameError(branch);
  if (error) return { why: error };
  if (remotes.some((r) => r.name === remote && r.branches.some((b) => b.name === branch))) return { why: `${remote}/${branch} is in the list` };
  return { remote, branch };
}

function UpstreamPicker() {
  const req = usePicker((s) => s.req);
  const sidebar = useRuntime((s) => (req ? s.tabs[req.ctx.tabId]?.sidebar : null));
  const branch = req?.branch;
  // Kept across renders: a new list resets the picker's cursor and drops its tooltip.
  const items = useMemo<PickItem[]>(() => {
    if (branch === undefined || !sidebar) return [];
    const current = sidebar.locals.find((b) => b.name === branch)?.upstream ?? null;
    return [
      { id: NONE, label: 'None', icon: X, current: current === null, detail: 'Track nothing', tooltip: `${branch} tracks no remote branch` },
      // Same-named branches first, then the rest, by remote.
      ...sidebar.remotes
        .flatMap((g) => g.branches.map((b) => ({ id: `${g.name}\u0000${b.name}`, label: `${g.name}/${b.name}`, icon: GitBranch, current: current === b.fullName, tooltip: `Track ${g.name}/${b.name}`, sameName: b.name === branch })))
        .sort((a, b) => Number(b.sameName) - Number(a.sameName))
        .map(({ sameName: _same, ...item }) => item),
    ];
  }, [branch, sidebar]);
  if (!req || !sidebar) return null;
  const close = () => usePicker.setState({ req: null });
  const track = (upstream: { remote: string; branch: string } | null) => {
    close();
    void runWrite(req.ctx, () => api.setUpstream(req.ctx.repoId, req.ctx.worktree, req.branch, upstream));
  };
  const pick = (item: PickItem) => {
    const [remote, branch] = item.id.split('\u0000');
    track(item.id === NONE ? null : { remote, branch });
  };
  // The last row tracks what's typed: greyed with why when it can't, said in the row once there's a name.
  const typed = (q: string): PickAction => {
    const up = newUpstream(q, sidebar.remotes, defaultRemote(req.ctx.tabId));
    const row = { id: 'new', icon: GitBranch };
    if ('why' in up) return { ...row, label: q.trim() ? up.why : 'A branch the next push creates…', tooltip: '', disabledReason: up.why, run: () => {} };
    const full = `${up.remote}/${up.branch}`;
    return { ...row, label: `New branch "${full}"`, tooltip: `${req.branch} tracks ${full}, which the next push creates`, run: () => track(up) };
  };
  return <RefPicker anchor={req.anchor} placeholder={`Upstream of ${req.branch}`} items={items} onClose={close} onPick={pick} typed={typed} />;
}

export const offUpstreamPicker = registerAppSlot('overlay', 'upstreamPicker', UpstreamPicker);
