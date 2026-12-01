import type { DiffSpec } from '../api/gen/DiffSpec';
import type { FileListPayload } from '../api/gen/FileListPayload';
import type { GraphPayload } from '../api/gen/GraphPayload';
import { filesKey, type RepoServices } from './services';
import { openWipIndex, openWorktree } from './selection';
import type { Loadable, RepoViewState, Selection } from './storeTypes';

/** A keyed, cached source: a `Loader` or the `CommitMessageCache`. */
export interface Source<T> { peek(key: string): T | undefined; get(key: string): Promise<T> }

/** The file lists a selection shows, in order. */
export function sectionSpecs(selection: Selection, parent: number): { title: string | null; spec: DiffSpec }[] {
  switch (selection.kind) {
    case 'commit':
      return [{ title: null, spec: { kind: 'commit', id: selection.id, parent } }];
    case 'wip':
      return [
        { title: 'Unstaged', spec: { kind: 'wip', worktree: selection.worktree, staged: false } },
        { title: 'Staged', spec: { kind: 'wip', worktree: selection.worktree, staged: true } },
      ];
    case 'compare':
      return [{ title: null, spec: { kind: 'compare', from: selection.from, to: selection.to } }];
    case 'compareWorktree':
      return [{ title: null, spec: { kind: 'worktree', from: selection.from, worktree: selection.worktree } }];
    default:
      return [];
  }
}

const settled = (l: Loadable<unknown>) => l.status === 'ready' || l.status === 'error';
const settledFor = (l: Loadable<{ id: string }>, id: string) => l.status === 'error' || (l.status === 'ready' && l.data.id === id);

/** The panel for state `s` (whose `panel` is the one shown so far): `s`'s own content once all
 * of it has settled, else the one shown so far. */
export function panelFor(s: RepoViewState): Pick<RepoViewState, 'panel' | 'panelPending'> {
  const { selection, parent, details, message, sections } = s;
  if (selection.kind === 'none' || selection.kind === 'collapsed') return { panel: null, panelPending: false };
  const want = sectionSpecs(selection, parent).map((x) => filesKey(x.spec));
  const complete = sections.length === want.length
    && sections.every((x, i) => filesKey(x.spec) === want[i] && settled(x.list))
    && (selection.kind !== 'commit' || (settledFor(details, selection.id) && settledFor(message, selection.id)));
  if (!complete) return { panel: s.panel, panelPending: true };
  const p = s.panel;
  if (p && p.selection === selection && p.parent === parent && p.details === details && p.message === message && p.sections === sections) return { panel: p, panelPending: false };
  return { panel: { selection, parent, details, message, sections }, panelPending: false };
}

/** Where a section's list comes from: WIP lists are held apart. */
export const sourceFor = (services: RepoServices, spec: DiffSpec): Source<FileListPayload> => (spec.kind === 'wip' ? services.wip : services.files);

/** The open worktree, when it has a WIP row: the one whose lists are loaded ahead. Another
 * worktree's are read when its WIP row is selected (the backend keeps only its counts current,
 * so reading them ahead on every change would cost a status and numstat each time). */
export function openWip(g: GraphPayload, repoPath: string): string[] {
  return openWipIndex({ graph: g, repoPath }) >= 0 ? [openWorktree({ graph: g, repoPath })] : [];
}
