import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RepoViewState } from './storeTypes';

export function selectedIndex(s: RepoViewState): number {
  switch (s.selection.kind) {
    case 'commit':
    case 'wip':
    case 'collapsed':
      return s.selection.index;
    case 'compare':
    case 'compareWorktree':
    case 'multi':
      return s.picks.cursor ?? -1;
    default:
      return -1;
  }
}

/** One selected commit: what the selection's menu and the rebase editor preset use. */
export interface CommitRef { oid: string; summary: string; merge: boolean }

/** The selected commits in graph order (newest first): a single commit, a compare's two, a
 * multi-selection's. WIP rows and stash nodes are left out; empty when no commit is selected. */
export function selectedCommits(s: Pick<RepoViewState, 'selection' | 'picks' | 'graph'>): CommitRef[] {
  const k = s.selection.kind;
  const rows = k === 'commit' ? [s.selection.index] : k === 'compare' || k === 'compareWorktree' || k === 'multi' ? s.picks.rows : [];
  return [...rows]
    .sort((a, b) => a - b)
    .map((i) => s.graph.rows[i])
    .filter((r) => r !== undefined && (r.kind === 'commit' || r.kind === 'merge'))
    .map((r) => ({ oid: r.id, summary: r.summary, merge: r.parents.length > 1 }));
}

/** Whether commit `id`'s row is part of a selection holding two or more commits: a right-click
 * there opens the selection's menu. */
export function inCommitSelection(s: Pick<RepoViewState, 'selection' | 'picks' | 'graph' | 'indexById'>, id: string): boolean {
  const i = s.indexById.get(id);
  const k = s.selection.kind;
  if (i === undefined || (k !== 'compare' && k !== 'compareWorktree' && k !== 'multi') || !s.picks.rows.includes(i)) return false;
  return selectedCommits(s).length >= 2;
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

/** The selected rows, in pick order: a single selection's one row, or the picks. */
export function pickedRows(s: RepoViewState): readonly number[] {
  if (s.selection.kind === 'commit' || s.selection.kind === 'wip') return s.selection.index >= 0 ? [s.selection.index] : [];
  return s.picks.rows;
}

/** Where a Shift range starts: a single selection's row (a ⋮ row's too), else the picks'
 * anchor. */
export function anchorOf(s: RepoViewState): number | null {
  if (s.selection.kind === 'commit' || s.selection.kind === 'wip' || s.selection.kind === 'collapsed') return s.selection.index >= 0 ? s.selection.index : null;
  return s.picks.anchor ?? s.picks.cursor;
}

/** Rows `from` to `to`, inclusive, from `from` out. */
export const range = (from: number, to: number) => Array.from({ length: Math.abs(to - from) + 1 }, (_, k) => from + (to >= from ? k : -k));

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
