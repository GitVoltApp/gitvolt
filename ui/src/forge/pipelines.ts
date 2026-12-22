import { api } from '../api/client';
import type { CommitPipeline } from '../api/gen/CommitPipeline';
import type { ForgeKind } from '../api/gen/ForgeKind';
import type { PipelineAsk } from '../api/gen/PipelineAsk';
import type { PipelineColumn } from '../api/gen/PipelineColumn';
import type { RateLimitState } from '../api/gen/RateLimitState';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RemoteInfo } from '../api/gen/RemoteInfo';
import type { RowPayload } from '../api/gen/RowPayload';
import { useRuntime } from '../app/runtime';
import { useAppState } from '../app/state';
import { tabStore } from '../app/tabStores';
import { useColumnPrefs } from '../graph/columns';
import { labelsByRowOf } from '../graph/graphIndex';
import { hostName } from '../remotes/match';
import { forgeOf, keepSame, patchForge, type TabForge } from './mrStore';

/**
 * The graph's Pipeline status column: which rows have one, and when the forge is asked. Only commits
 * the forge has are asked about, only those on screen, once the scrolling has settled
 * (`usePipelineColumn`); following a running one is the poller's (`poll.ts`). The core answers the
 * rest from what it kept.
 */

/** Whether a tab has the column at all: its forge project was read with an account. Before the first
 * poll says so, a remote on an account's host does, so the columns needn't move once it has. */
export function pipelinesOffered(f: Pick<TabForge, 'kind' | 'project'>, polled: boolean, remotes: readonly RemoteInfo[] | undefined, accountHosts: readonly string[]): boolean {
  if (polled || f.project) return f.kind !== null && f.project !== null;
  return (remotes ?? []).some((r) => r.host !== null && accountHosts.some((h) => hostName(h) === hostName(r.host)));
}

/**
 * Which rows have a status: commits on the forge, that is, reachable from a branch of one of its
 * remotes (`mapped`) or an open MR's/PR's head (`heads`). `all`: every one; else the branch tips and
 * those heads. A stash, a WIP row or a ⋮ row has none.
 */
export function statusRows(rows: readonly RowPayload[], labelsByRow: ReadonlyMap<number, readonly RefLabel[]>, mapped: readonly string[], heads: ReadonlySet<string>, all: boolean): boolean[] {
  // Children come before their parents.
  const pushed = new Set<string>();
  return rows.map((r, i) => {
    if (r.kind !== 'commit' && r.kind !== 'merge') return false;
    const branches = (labelsByRow.get(i) ?? []).filter((l) => !l.tag);
    const head = heads.has(r.id);
    const on = pushed.has(r.id) || head || branches.some((l) => l.remotes.some((x) => mapped.includes(x.remote)));
    if (on) for (const p of r.parents) pushed.add(p);
    return on && (all || head || branches.some((l) => l.local !== null || l.remotes.length > 0));
  });
}

/** The open MRs'/PRs' heads the tab knows of. */
export function openHeads(f: Pick<TabForge, 'byRef' | 'list'>): ReadonlySet<string> {
  const out = new Set<string>();
  for (const m of [...Object.values(f.byRef), ...(f.list?.mrs ?? [])]) if ((m.state === 'open' || m.state === 'draft') && m.headSha) out.add(m.headSha);
  return out;
}

/** Forgejo's API has a request per commit: the tips, whatever the setting. */
export const everyCommit = (mode: PipelineColumn, kind: ForgeKind | null): boolean => mode === 'all' && kind !== 'forgejo';

/** What a tab's pipelines were read for: another project's are dropped. */
export const pipelinesOf = (f: Pick<TabForge, 'kind' | 'project'>): string | null => (f.kind && f.project ? `${f.kind}:${f.project.host}:${f.project.id}` : null);
const NONE: Record<string, CommitPipeline> = {};
/** The pipelines read for the tab's project, by commit. */
export const knownPipelines = (f: Pick<TabForge, 'kind' | 'project' | 'pipelines'>): Record<string, CommitPipeline> => (f.pipelines.of !== null && f.pipelines.of === pipelinesOf(f) ? f.pipelines.known : NONE);

/** Per tab, the commits on screen that may have a status (`usePipelineColumn` keeps it). */
const onScreen = new Map<string, readonly string[]>();
export function showPipelines(tabId: string, shas: readonly string[]): void {
  if (shas.length > 0) onScreen.set(tabId, shas);
  else onScreen.delete(tabId);
}

/** The commits on screen whose pipeline runs or waits (`c:<sha>`…): worth a fast poll. */
export function runningOnScreen(tabId: string): string[] {
  const known = knownPipelines(forgeOf(tabId));
  return (onScreen.get(tabId) ?? []).filter((s) => known[s]?.status === 'running' || known[s]?.status === 'pending').map((s) => `c:${s}`);
}

/** Commits kept per tab before what's no longer in the graph goes. */
const KEPT = 800;

/** Asks about the commits on screen; `ask` says which may cost a request. The budget the answer came
 * out of; null: nothing to ask, or it failed (what's shown stays). */
export async function askPipelines(tabId: string, ask: PipelineAsk): Promise<RateLimitState | null> {
  const repo = useRuntime.getState().tabs[tabId]?.repo?.id;
  const shas = onScreen.get(tabId);
  const of = pipelinesOf(forgeOf(tabId));
  if (repo === undefined || !shas || of === null) return null;
  let answer: Awaited<ReturnType<typeof api.forgeCommitPipelines>>;
  try {
    answer = await api.forgeCommitPipelines(repo, [...shas], ask);
  } catch {
    return null;
  }
  if (useRuntime.getState().tabs[tabId]?.repo === undefined || pipelinesOf(forgeOf(tabId)) !== of) return null;
  patchForge(tabId, (f) => {
    const had = knownPipelines(f);
    const known = { ...had };
    if (Object.keys(known).length > KEPT) {
      const rows = tabStore(tabId)?.getState().indexById;
      if (rows) for (const s of Object.keys(known)) if (!rows.has(s)) delete known[s];
    }
    for (const s of shas) {
      const p = answer.pipelines[s];
      if (p) known[s] = had[s] ? keepSame(had[s], p) : p;
      // One that couldn't ask says nothing of the commits it has nothing for.
      else if (answer.error === null) delete known[s];
    }
    return { pipelines: keepSame(f.pipelines, { of, known }) };
  });
  return answer.rateLimit;
}

/** The page of a commit's pipeline, when its row shows the status. */
export function pipelineUrl(tabId: string, sha: string): string | null {
  const f = forgeOf(tabId);
  const found = knownPipelines(f)[sha];
  const mode = useAppState.getState().settings.pipelineColumn;
  const s = tabStore(tabId)?.getState();
  if (!found?.webUrl || mode === 'off' || !s || useColumnPrefs.getState().hidden.has('pipeline')) return null;
  const { rows, labels } = s.graph;
  const shown = statusRows(rows, labelsByRowOf(labels), f.mapped, openHeads(f), everyCommit(mode, f.kind));
  return shown[s.indexById.get(sha) ?? -1] ? found.webUrl : null;
}
