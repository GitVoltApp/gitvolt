import { useMemo } from 'react';
import { useStore } from 'zustand';
import { createStore } from 'zustand/vanilla';
import { goToCommit } from '../../app/graphNav';
import { useTabView } from '../../app/tabStores';
import { recordPlace } from '../../nav/history';
import { useToast } from '../../ui/toastStore';
import type { RepoViewStore } from '../../repo/store';

/** BranchFlow's commit rows as links into the graph. */
export interface CommitJump {
  /** Selects it in the graph, scrolled into view ("Show in graph"), as a navigation place; one a
   * branch preset hides is revealed first. */
  open(sha: string): void;
}

/** Stands in for a tab with no view store yet: nothing is in its graph. */
const NO_STORE = createStore(() => ({ indexById: new Map<string, number>() })) as unknown as RepoViewStore;

/** Tab `tabId`'s commit jump, following its graph as it reloads. */
export function useCommitJump(tabId: string): CommitJump {
  const index = useStore(useTabView(tabId)?.store ?? NO_STORE, (s) => s.indexById);
  return useMemo(() => ({
    open: (sha) => {
      // Recorded before the jump, so the view being left saves its scroll (as a SHA link does).
      if (index.has(sha)) recordPlace(tabId, { kind: 'commit', sha });
      goToCommit(tabId, sha, { focus: true }, () => useToast.getState().show('Not in the loaded history'));
    },
  }), [tabId, index]);
}
