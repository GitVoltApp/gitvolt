import { useEffect, useMemo } from 'react';
import type { CommitPipeline } from '../api/gen/CommitPipeline';
import type { ForgeKind } from '../api/gen/ForgeKind';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RemoteInfo } from '../api/gen/RemoteInfo';
import type { RowPayload } from '../api/gen/RowPayload';
import { useAppState } from '../app/state';
import type { HideableColumn } from '../graph/columns';
import { EMPTY_FORGE, useForge, useTabForgeField } from './mrStore';
import { askPipelines, everyCommit, knownPipelines, openHeads, pipelinesOffered, showPipelines, statusRows } from './pipelines';
import { notifyPipelines } from './usePolling';

/** How long the rows on screen stay the same before they're asked about. */
export const PIPELINE_SETTLE_MS = 250;
const NO_ROWS: readonly boolean[] = [];

/**
 * The graph's Pipeline status column for a tab: whether it has one (`offered`), the hidden columns
 * with it among them when there's nothing to show, and each row's status. The commits among rows
 * `first`…`last` (the ones on screen) that may have a status are asked about once they've been the
 * same ones for PIPELINE_SETTLE_MS; hidden or off, nothing is asked.
 */
export function usePipelineColumn({ tabId, remotes, rows, labelsByRow, userHidden, first, last }: {
  tabId: string; remotes: readonly RemoteInfo[] | undefined; rows: readonly RowPayload[]; labelsByRow: ReadonlyMap<number, readonly RefLabel[]>;
  userHidden: ReadonlySet<HideableColumn>; first: number; last: number;
}): { offered: boolean; hidden: ReadonlySet<HideableColumn>; kind: ForgeKind | null; statusOf(index: number): CommitPipeline | null } {
  const mode = useAppState((s) => s.settings.pipelineColumn);
  // The profile as loaded lists its accounts (the store's own, so its type leaves them out).
  const accounts = useAppState((s) => (s.profile as { forgeAccounts?: readonly { host: string }[] }).forgeAccounts);
  const kind = useTabForgeField(tabId, 'kind');
  const project = useTabForgeField(tabId, 'project');
  const mapped = useTabForgeField(tabId, 'mapped');
  const byRef = useTabForgeField(tabId, 'byRef');
  const list = useTabForgeField(tabId, 'list');
  const pipelines = useTabForgeField(tabId, 'pipelines');
  const polled = useForge((s) => (s.byTab[tabId] ?? EMPTY_FORGE).updatedAt !== null);
  const offered = useMemo(() => tabId !== '' && pipelinesOffered({ kind, project }, polled, remotes, (accounts ?? []).map((a) => a.host)), [tabId, kind, project, polled, remotes, accounts]);
  const shown = offered && mode !== 'off' && !userHidden.has('pipeline');
  const hidden = useMemo(() => (shown || userHidden.has('pipeline') ? userHidden : new Set([...userHidden, 'pipeline' as const])), [shown, userHidden]);
  const heads = useMemo(() => openHeads({ byRef, list }), [byRef, list]);
  const reads = shown && project !== null;
  const status = useMemo(() => (reads ? statusRows(rows, labelsByRow, mapped, heads, everyCommit(mode, kind)) : NO_ROWS), [reads, rows, labelsByRow, mapped, heads, mode, kind]);
  const known = knownPipelines({ kind, project, pipelines });

  const wanted = useMemo(() => {
    const out: string[] = [];
    for (let i = Math.max(0, first); i < Math.min(last, status.length); i++) if (status[i]) out.push(rows[i].id);
    return out.join(' ');
  }, [status, rows, first, last]);
  useEffect(() => {
    if (wanted === '') return;
    showPipelines(tabId, wanted.split(' '));
    const t = setTimeout(() => void askPipelines(tabId, 'due').then(() => notifyPipelines(tabId)), PIPELINE_SETTLE_MS);
    return () => {
      clearTimeout(t);
      showPipelines(tabId, []);
    };
  }, [tabId, wanted]);

  return { offered, hidden, kind, statusOf: (i) => (status[i] ? known[rows[i].id] ?? null : null) };
}
