import { GitPullRequest, Workflow } from 'lucide-react';
import type { ForgeMr } from '../api/gen/ForgeMr';
import { activeTab, registerActions } from '../app/actions';
import { useRuntime } from '../app/runtime';
import { tabStore } from '../app/tabStores';
import type { BranchRef, CommitTarget, MenuEnv } from '../menu/menuEnv';
import { registerMenu } from '../menu/registry';
import type { MenuRow } from '../menu/types';
import { mrName, mrNoun, mrRef } from './labels';
import { forgeOf, mrForLabel, mrForUpstream, type TabForge } from './mrStore';
import { pipelineUrl } from './pipelines';
import { openMrView } from './poll';
import { visit } from './visit';

/** The MRs/PRs of some branches, once each. */
export function mrsForBranches(f: TabForge, branches: BranchRef[]): ForgeMr[] {
  const out = new Map<number, ForgeMr>();
  for (const b of branches) {
    const hit = mrForLabel(f, b);
    if (hit) out.set(hit.mr.number, hit.mr);
  }
  return [...out.values()];
}

/** "Open MR !12" (branch menus, and the branch's last commit), before the
 * message's own `Open !n` rows, which open the browser. */
const offMenu = registerMenu<CommitTarget, MenuEnv>({
  id: 'commit.forge.openMr',
  kind: 'commit',
  group: 'forge',
  order: -1,
  when: (t) => !t.isWip && !t.isStash,
  rows: (t, env) => {
    const tabId = env.write?.tabId;
    if (!tabId) return [];
    const f = forgeOf(tabId);
    const kind = f.kind;
    if (!kind) return [];
    const branches: BranchRef[] = t.branch ? [t.branch] : env.labelsAt(t.sha).filter((l) => !l.tag).map((l) => ({ name: l.name, local: l.local, remotes: l.remotes }));
    return mrsForBranches(f, branches).map((mr): MenuRow => ({
      kind: 'action',
      id: `commit.openMr.${mr.number}`,
      label: `Open ${mrNoun(kind)} ${mrRef(kind, mr.number)}`,
      icon: GitPullRequest,
      tooltip: `Show ${mrName(kind).toLowerCase()} ${mrRef(kind, mr.number)} (${mr.title}) in GitVolt`,
      run: () => openMrView(tabId, mr.number),
      variants: [{ id: 'copyLink', label: 'Copy link', tooltip: `Copy ${mrRef(kind, mr.number)}'s web address`, run: () => env.act.copy(mr.webUrl) }],
    }));
  },
});

const OPEN_PIPELINE_TIP = "Open the commit's pipeline or checks on its forge in the browser";

/** "Open pipeline": a commit whose Pipeline status shows, after the MR/PR rows and the message's. */
const offPipeline = registerMenu<CommitTarget, MenuEnv>({
  id: 'commit.forge.openPipeline',
  kind: 'commit',
  group: 'forge',
  order: 0.5,
  when: (t) => !t.isWip && !t.isStash,
  rows: (t, env) => {
    const url = env.write?.tabId ? pipelineUrl(env.write.tabId, t.sha) : null;
    return url ? [{ kind: 'action', id: 'commit.openPipeline', label: 'Open pipeline', icon: Workflow, tooltip: OPEN_PIPELINE_TIP, run: () => env.act.openUrl(url) }] : [];
  },
});

/** The selected commit's pipeline's page. */
function selectedPipelineUrl(): string | null {
  const tab = activeTab();
  const sel = tab && tabStore(tab.id)?.getState().selection;
  return tab && sel?.kind === 'commit' ? pipelineUrl(tab.id, sel.id) : null;
}

/** The active tab's checked-out branch's MR/PR, if it has one. */
export function currentBranchMr(): { tabId: string; mr: ForgeMr } | null {
  const tab = activeTab();
  if (!tab) return null;
  const head = useRuntime.getState().tabs[tab.id]?.sidebar?.locals.find((l) => l.isHead);
  const f = forgeOf(tab.id);
  const mr = head && f.kind ? mrForUpstream(f, head.upstream) : null;
  return mr ? { tabId: tab.id, mr } : null;
}

const offActions = registerActions([
  {
    id: 'forge.openMr',
    label: 'Open MR/PR for the current branch',
    group: 'Repository',
    icon: GitPullRequest,
    tooltip: "Show the current branch's merge request or pull request",
    when: () => currentBranchMr() !== null,
    run: () => {
      const c = currentBranchMr();
      if (c) openMrView(c.tabId, c.mr.number);
    },
  },
  {
    id: 'commit.openPipeline',
    label: 'Open pipeline',
    group: 'Repository',
    icon: Workflow,
    tooltip: OPEN_PIPELINE_TIP,
    when: () => selectedPipelineUrl() !== null,
    run: () => {
      const url = selectedPipelineUrl();
      if (url) visit(url);
    },
  },
]);

import.meta.hot?.dispose(() => {
  offMenu();
  offPipeline();
  offActions();
});
