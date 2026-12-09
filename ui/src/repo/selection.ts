import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import type { HiddenPick, PanelRows, RepoViewState, Spot } from './storeTypes';

export function selectedIndex(s: RepoViewState): number {
  switch (s.selection.kind) {
    case 'commit':
    case 'wip':
    case 'collapsed':
      return s.selection.index;
    case 'compare':
    case 'compareWorktree':
    case 'multi':
      return typeof s.picks.cursor === 'number' ? s.picks.cursor : -1;
    default:
      return -1;
  }
}

/** One selected commit: what the selection's menu and the rebase editor preset use. */
export interface CommitRef { oid: string; summary: string; merge: boolean }

/** The selected commits in graph order (newest first): a single commit, a compare's two, a
 * multi-selection's, hidden ones included. WIP rows and stash nodes are left out; empty when no
 * commit is selected. */
export function selectedCommits(s: Pick<RepoViewState, 'selection' | 'picks' | 'graph' | 'indexById' | 'hidden'>): CommitRef[] {
  const k = s.selection.kind;
  const spots: readonly Spot[] = s.selection.kind === 'commit' ? [s.selection.index >= 0 ? s.selection.index : s.selection.id] : k === 'compare' || k === 'compareWorktree' || k === 'multi' ? s.picks.rows : [];
  return inGraphOrder(s, spots)
    .map((p) => rowOf(s, p))
    .filter((r) => r !== undefined && (r.kind === 'commit' || r.kind === 'merge'))
    .map((r) => ({ oid: r!.id, summary: r!.summary, merge: r!.parents.length > 1 }));
}

/** Whether commit `id`'s row (a hidden commit's too) is part of a selection holding two or more
 * commits: a right-click there opens the selection's menu. */
export function inCommitSelection(s: Pick<RepoViewState, 'selection' | 'picks' | 'graph' | 'indexById' | 'hidden'>, id: string): boolean {
  const k = s.selection.kind;
  if ((k !== 'compare' && k !== 'compareWorktree' && k !== 'multi') || !s.picks.rows.includes(s.indexById.get(id) ?? id)) return false;
  return selectedCommits(s).length >= 2;
}

type Places = Pick<RepoViewState, 'indexById' | 'hidden'>;

/** Where `spot` sits in graph order: a graph row at `[row, 0]`, a hidden commit `k` places after
 * the row it follows; one whose row is gone (or unknown), last. */
export function placeOf(s: Places, spot: Spot): readonly [number, number] {
  if (typeof spot === 'number') return [spot, 0];
  const h = s.hidden.get(spot);
  return [h ? s.indexById.get(h.after) ?? Infinity : Infinity, h?.k ?? 0];
}

/** `spots` sorted in graph order, newest first. */
export function inGraphOrder(s: Places, spots: readonly Spot[]): Spot[] {
  const at = new Map(spots.map((p) => [p, placeOf(s, p)] as const));
  return [...spots].sort((a, b) => at.get(a)![0] - at.get(b)![0] || at.get(a)![1] - at.get(b)![1]);
}

/** The row behind `spot`: a graph row, or a hidden commit's panel row. */
export function rowOf(s: Pick<RepoViewState, 'graph' | 'hidden'>, spot: Spot): RowPayload | undefined {
  return typeof spot === 'number' ? s.graph.rows[spot] : s.hidden.get(spot)?.row;
}

/** `spot`'s commit id. */
export const spotId = (s: Pick<RepoViewState, 'graph'>, spot: Spot): string | undefined => (typeof spot === 'number' ? s.graph.rows[spot]?.id : spot);

/** A reveal panel's commits that have no graph row, each with its place in graph order: after
 * the nearest of the panel's rows above it that is a graph row, else after the row the panel is
 * open on (its ⋮ row, or its folded merge, whose commits all come after it). */
export function hiddenOf(s: Pick<RepoViewState, 'graph' | 'indexById'>, panel: PanelRows): Map<string, HiddenPick> {
  const out = new Map<string, HiddenPick>();
  const at = s.graph.rows[panel.at]?.id ?? '';
  let after = at;
  let k = 0;
  for (const row of panel.rows) {
    if (s.indexById.has(row.id)) {
      after = row.id;
      k = 0;
    } else out.set(row.id, { row, after, k: ++k, panel: at });
  }
  return out;
}

/** The open worktree (the tab's own, dirty or not), spelled as its WIP row's `worktreePath`:
 * what "Compare with working tree" targets, never just the first WIP row. */
export function openWorktree(s: Pick<RepoViewState, 'graph' | 'repoPath'>): string {
  return s.graph.openWorktree ?? s.repoPath;
}

/** The open worktree's WIP row (`-1`: it has no changes, so no row). */
export function openWipIndex(s: Pick<RepoViewState, 'graph' | 'repoPath'>): number {
  const open = openWorktree(s);
  return s.graph.rows.findIndex((r) => r.kind === 'wip' && r.wip?.worktreePath === open);
}

/** The selected rows, in pick order: a single selection's one row (a hidden commit's id), or the
 * picks. */
export function pickedRows(s: RepoViewState): readonly Spot[] {
  if (s.selection.kind === 'commit') return [s.selection.index >= 0 ? s.selection.index : s.selection.id];
  if (s.selection.kind === 'wip') return [s.selection.index];
  return s.picks.rows;
}

/** Where a Shift range starts: a single selection's row (a ⋮ row's, a hidden commit's too), else
 * the picks' anchor. */
export function anchorOf(s: RepoViewState): Spot | null {
  if (s.selection.kind === 'commit') return s.selection.index >= 0 ? s.selection.index : s.selection.id;
  if (s.selection.kind === 'wip' || s.selection.kind === 'collapsed') return s.selection.index;
  return s.picks.anchor ?? s.picks.cursor;
}

/** Rows `from` to `to`, inclusive, from `from` out. */
export const range = (from: number, to: number) => Array.from({ length: Math.abs(to - from) + 1 }, (_, k) => from + (to >= from ? k : -k));

/** A Shift range from `from` to `to`, from `from` out, in graph order: the graph rows between
 * them, and the hidden commits between them of the panels either end is in. `null`: a hidden
 * end's place isn't known (no panel click placed it). */
export function spanOf(s: Places, from: Spot, to: Spot): Spot[] | null {
  const [a, b] = [placeOf(s, from), placeOf(s, to)];
  if (a[0] === Infinity || b[0] === Infinity) return null;
  const down = a[0] < b[0] || (a[0] === b[0] && a[1] <= b[1]);
  const [lo, hi] = down ? [a, b] : [b, a];
  const within = (p: readonly [number, number]) => (p[0] > lo[0] || (p[0] === lo[0] && p[1] >= lo[1])) && (p[0] < hi[0] || (p[0] === hi[0] && p[1] <= hi[1]));
  const spots: Spot[] = range(lo[0], hi[0]).filter((i) => within([i, 0]));
  const panels = new Set([from, to].map((p) => (typeof p === 'string' ? s.hidden.get(p)?.panel : undefined)));
  for (const [id, h] of s.hidden) if (panels.has(h.panel) && within(placeOf(s, id))) spots.push(id);
  const sorted = inGraphOrder(s, spots);
  return down ? sorted : sorted.reverse();
}

/**
 * The row of the commit that took worktree `worktree`'s vanished WIP row's place: its HEAD moved,
 * on the same branch, to a commit whose first parent is the old HEAD (a commit was made) or the
 * old HEAD's first parent (an amend). `null` for any other move (a checkout, a reset, a rebase)
 * or none (the changes were discarded or stashed).
 */
export function commitAfterWip(prev: GraphPayload, next: GraphPayload, nextIndex: Map<string, number>, worktree: string, repoPath: string): number | null {
  const wt = (g: GraphPayload) => g.worktrees.find((w) => w.path === worktree);
  // The open worktree's HEAD is also the graph's own, for a graph that lists no worktrees.
  const headOf = (g: GraphPayload) => wt(g)?.head ?? (worktree === openWorktree({ graph: g, repoPath }) ? g.head.target : null);
  // A WIP row's parent is its worktree's HEAD.
  const from = prev.rows.find((r) => r.wip?.worktreePath === worktree)?.parents[0] ?? headOf(prev);
  const to = headOf(next);
  if (!from || !to || from === to || wt(prev)?.branch !== wt(next)?.branch) return null;
  const i = nextIndex.get(to);
  if (i === undefined || (next.rows[i].kind !== 'commit' && next.rows[i].kind !== 'merge')) return null;
  const parent = next.rows[i].parents[0];
  const fromParent = prev.rows.find((r) => r.id === from)?.parents[0];
  return parent === from || (fromParent !== undefined && parent === fromParent) ? i : null;
}
