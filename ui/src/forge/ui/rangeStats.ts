import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../../api/client';
import type { RowPayload } from '../../api/gen/RowPayload';
import { useRuntime } from '../../app/runtime';

export interface RangeCommit { sha: string; summary: string }

/** What a branch brings over its target: BranchFlow's footer. */
export interface RangeStats {
  /** Oldest first, from the loaded graph or else the repository; null when neither could list them. */
  commits: RangeCommit[] | null;
  /** More than `MAX_WALK`: `commits` are the newest of them. */
  more?: boolean;
  files: number;
  added: number;
  deleted: number;
}

/** `loading`, the stats, or `none`: the repository lacks the tip or the base (not fetched). */
export type RangeState = { status: 'loading' } | { status: 'ready'; stats: RangeStats } | { status: 'none' };

const MAX_WALK = 1000;

/**
 * The commits `tip` has that `base` hasn't (git's `base..tip`, what the forge lists), oldest
 * first, from the graph's rows, so a branch that merged its target in still lists its own; null
 * when that range leaves the loaded graph (a truncated one) or passes MAX_WALK commits.
 */
export function commitsBetween(rows: readonly RowPayload[], tip: string, base: string): RangeCommit[] | null {
  if (tip === base) return [];
  const byId = new Map<string, RowPayload>();
  for (const r of rows) if (!r.wip) byId.set(r.id, r);
  // What the base reaches, unloaded parents included by name: the tip's walk stops at any of them.
  const behind = new Set<string>();
  for (const stack = [base]; stack.length > 0;) {
    const id = stack.pop()!;
    if (behind.has(id)) continue;
    behind.add(id);
    stack.push(...(byId.get(id)?.parents ?? []));
  }
  const ahead = new Set<string>();
  for (const stack = [tip]; stack.length > 0;) {
    const id = stack.pop()!;
    if (behind.has(id) || ahead.has(id)) continue;
    const row = byId.get(id);
    // Unloaded, and not the base's: the range runs past what's loaded.
    if (!row) return null;
    ahead.add(id);
    if (ahead.size > MAX_WALK) return null;
    stack.push(...row.parents);
  }
  const out: RangeCommit[] = [];
  for (let i = rows.length - 1; i >= 0; i--) if (ahead.has(rows[i].id) && !rows[i].wip) out.push({ sha: rows[i].id, summary: rows[i].summary });
  return out;
}

/**
 * `base..tip`'s commits: the loaded graph's when it holds the whole range (instant), else the
 * repository's (`rangeCommits`: a branch preset hiding the branch, a graph window that stops short
 * of the base, a range past MAX_WALK). Null when neither has them.
 */
export async function rangeCommitsOf(repoId: number, rows: readonly RowPayload[], tip: string, base: string): Promise<{ commits: RangeCommit[] | null; more: boolean }> {
  const shown = commitsBetween(rows, tip, base);
  if (shown) return { commits: shown, more: false };
  try {
    const read = await api.rangeCommits(repoId, base, tip, MAX_WALK);
    if (read) return { commits: read.commits, more: read.truncated };
  } catch { /* the counts without a list */ }
  return { commits: null, more: false };
}

/**
 * The commits, files and line totals from `tip` (an oid) over its merge base with `baseRef` (a
 * full ref, the target branch's remote-tracking ref): local reads only (`mergeBase`, then the
 * compare file list and `rangeCommitsOf`). Asked again when the tip or the base changes.
 */
/** The last stats per repo, tip and base (a bounded cache, kept across tab switches): a view shown
 * again starts with them instead of a loading state, and refreshes them quietly. */
const seen = new Map<string, RangeState>();
const SEEN_MAX = 200;
const keyOf = (repoId: number, tip: string, baseRef: string) => `${repoId}\0${tip}\0${baseRef}`;
function remember(key: string, state: RangeState) {
  seen.delete(key);
  seen.set(key, state);
  if (seen.size > SEEN_MAX) seen.delete(seen.keys().next().value!);
}

// One per graph object: the store's selector runs on every store change, and a big graph's walk
// and labels aren't free.
const prints = new WeakMap<object, string>();
function graphFingerprint(g: { rows: readonly RowPayload[]; labels: readonly unknown[] } | null | undefined): string {
  if (!g) return '';
  const known = prints.get(g);
  if (known !== undefined) return known;
  const print = walk(g);
  prints.set(g, print);
  return print;
}
function walk(g: { rows: readonly RowPayload[]; labels: readonly unknown[] }): string {
  let n = 0;
  let first = '';
  for (const r of g.rows) if (!r.wip) { if (!n) first = r.id; n++; }
  return `${n}\0${first}\0${JSON.stringify(g.labels)}`;
}

export function useRangeStats(tabId: string, tip: string | null, baseRef: string | null): RangeState {
  return useRangeStatsRecheck(tabId, tip, baseRef)[0];
}

/**
 * `useRangeStats` plus `recheck`: asks again at once and resolves with the answer. Also asked
 * again (quietly, the shown state kept) whenever the tab's commits or refs change (a fetch, a push,
 * a checkout; not a status reload), so commits that a fetch brought in replace a cached `none` by themselves.
 */
export function useRangeStatsRecheck(tabId: string, tip: string | null, baseRef: string | null): [RangeState, () => Promise<RangeState>] {
  const repoId = useRuntime((s) => s.tabs[tabId]?.repo?.id);
  // What a fetch changes and a status reload doesn't: the commit rows (not the WIP row) and the
  // ref labels. A string, so the selector's result compares by value.
  const graph = useRuntime((s) => graphFingerprint(s.tabs[tabId]?.graph));
  const key = repoId !== undefined && tip && baseRef ? keyOf(repoId, tip, baseRef) : null;
  const [state, setState] = useState<RangeState>(() => (key && seen.get(key)) || { status: 'loading' });
  const [nonce, setNonce] = useState(0);
  const waiting = useRef<Array<(s: RangeState) => void>>([]);
  useEffect(() => {
    if (repoId === undefined || !tip || !baseRef || !key) { setState({ status: 'none' }); return; }
    let live = true;
    // Seen before: show it at once (no loading flash), then refresh it quietly.
    setState((cur) => seen.get(key) ?? (cur.status === 'loading' ? cur : { status: 'loading' }));
    (async () => {
      const base = await api.mergeBase(repoId, baseRef, tip);
      if (!base) return { status: 'none' } as const;
      const list = await api.fileList(repoId, { kind: 'compare', from: base, to: tip });
      const rows = useRuntime.getState().tabs[tabId]?.graph?.rows ?? [];
      const { commits, more } = await rangeCommitsOf(repoId, rows, tip, base);
      return { status: 'ready', stats: { commits, more, files: list.files.length, added: list.added, deleted: list.deleted } } as const;
    })().then(
      (s): RangeState => { remember(key, s); if (live) setState(s); return s; },
      (): RangeState => { const s = seen.get(key) ?? { status: 'none' }; if (live) setState(s); return s; },
    ).then((s) => { const w = waiting.current; waiting.current = []; for (const f of w) f(s); });
    return () => { live = false; };
  }, [tabId, repoId, tip, baseRef, key, graph, nonce]);
  const recheck = useCallback(() => new Promise<RangeState>((done) => { waiting.current.push(done); setNonce((n) => n + 1); }), []);
  return [state, recheck];
}

/** For tests: forget the cached stats. */
export function clearRangeStats(): void {
  seen.clear();
}
