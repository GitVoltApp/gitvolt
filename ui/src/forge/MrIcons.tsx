import { CircleCheck, CircleDashed, CircleSlash, CircleX, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, Hand, LoaderCircle, type LucideIcon } from 'lucide-react';
import type { ForgeKind } from '../api/gen/ForgeKind';
import type { ForgeMr } from '../api/gen/ForgeMr';
import type { ForgePipeline } from '../api/gen/ForgePipeline';
import type { MrState } from '../api/gen/MrState';
import type { PipelineStatus } from '../api/gen/PipelineStatus';
import { MR_STATE_LABELS, pipelineText } from './mrText';
import './mr.css';

const STATE_ICONS: Record<MrState, LucideIcon> = { open: GitPullRequest, draft: GitPullRequestDraft, merged: GitMerge, merging: LoaderCircle, closed: GitPullRequestClosed };
const PIPELINE_ICONS: Record<PipelineStatus, LucideIcon> = { pending: CircleDashed, running: LoaderCircle, success: CircleCheck, failed: CircleX, canceled: CircleSlash, skipped: CircleSlash, manual: Hand };

/** The badge's icon: one per state, coloured by it (mr.css). Decorative: callers name it. */
export function MrStateIcon({ state, size = 12 }: { state: MrState; size?: number }) {
  const Icon = STATE_ICONS[state];
  return <Icon size={size} className={`mr-state-icon${state === 'merging' ? ' spin' : ''}`} data-state={state} aria-hidden />;
}

export function PipelineIcon({ pipeline, size = 12 }: { pipeline: ForgePipeline; size?: number }) {
  const Icon = PIPELINE_ICONS[pipeline.status];
  return <Icon size={size} className={`mr-pipeline-icon${pipeline.status === 'running' ? ' spin' : ''}`} data-status={pipeline.status} aria-hidden />;
}

/** The MR/PR's state as a coloured chip (icon and word): the view's header and the hover card. */
export function MrStateChip({ state }: { state: MrState }) {
  return <span className="mr-state" data-state={state}><MrStateIcon state={state} /> {MR_STATE_LABELS[state]}</span>;
}

const NOTABLE_PIPELINE = new Set<PipelineStatus>(['failed', 'running', 'pending']);

/** An MR/PR row's end (the sidebar's, the Stack panel's): its pipeline, only when it needs a look (failed,
 * running, pending), and its auto-merge, subtle marks; the hover card and the view say the rest. */
export function MrRowMarks({ kind, mr }: { kind: ForgeKind; mr: ForgeMr }) {
  return (
    <>
      {mr.pipeline && NOTABLE_PIPELINE.has(mr.pipeline.status) && <span className="mr-row-pipeline" role="img" aria-label={pipelineText(kind, mr.pipeline)}><PipelineIcon pipeline={mr.pipeline} size={12} /></span>}
      {mr.autoMerge && <span className="mr-row-automerge" role="img" aria-label="Set to auto-merge"><GitMerge size={12} aria-hidden /></span>}
    </>
  );
}
