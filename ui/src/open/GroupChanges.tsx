import { useEffect, useMemo } from 'react';
import { create } from 'zustand';
import { api } from '../api/client';
import type { GroupedRepo } from '../api/gen/GroupedRepo';
import type { RepoGroup } from '../api/gen/RepoGroup';
import type { WipCounts } from '../api/gen/WipCounts';
import { countsText, StatusCountsView } from '../files/FileList';
import { HoverTooltip } from '../ui/HoverTooltip';

/** Each repository's changes not committed yet, by its path; one git can't read isn't there. */
export type Changes = { [path in string]?: WipCounts };

/** Read less than this long ago, a repository's changes are shown as they were. */
const FRESH_MS = 5_000;
/** As many asked for at once; the others wait here, where leaving the view drops them. */
const AT_ONCE = 4;

/** The app's, so the next page shows at once what the last one read. */
const useStore = create<{ changes: Changes }>(() => ({ changes: {} }));
const readAt = new Map<string, number>();
const reading = new Set<string>();
let waiting: string[] = [];

/** For the tests: as if nothing had been read yet. */
export const forgetChanges = (): void => { readAt.clear(); useStore.setState({ changes: {} }); };

function readNext(): void {
  while (reading.size < AT_ONCE && waiting.length) {
    const path = waiting.shift()!;
    reading.add(path);
    void api.wipCounts(path).catch(() => undefined).then((c) => {
      reading.delete(path);
      readAt.set(path, performance.now());
      useStore.setState((s) => ({ changes: { ...s.changes, [path]: c } }));
      readNext();
    });
  }
}

function read(paths: string[]): void {
  const now = performance.now();
  waiting = paths.filter((p) => !reading.has(p) && now - (readAt.get(p) ?? -Infinity) >= FRESH_MS);
  readNext();
}

/** The changes in the groups' repositories, each as it's read: while the view is `shown`, as it comes up, as its
 * repositories change, and when the window gets the focus back. Nothing polls. */
export function useChanges(groups: RepoGroup[], shown: boolean): Changes {
  // One text, so a group renamed or moved reads nothing again; no path has a NUL.
  const paths = useMemo(() => [...new Set(groups.flatMap((g) => g.repos.map((r) => r.path)))].sort().join('\0'), [groups]);
  useEffect(() => {
    if (!shown || !paths) return;
    const readAll = () => read(paths.split('\0'));
    readAll();
    window.addEventListener('focus', readAll);
    return () => { waiting = []; window.removeEventListener('focus', readAll); };
  }, [paths, shown]);
  return useStore((s) => s.changes);
}

/** `repos`' changes added up, by kind; nothing with none. */
export function ChangesView({ repos, changes }: { repos: GroupedRepo[]; changes: Changes }) {
  const sum = { modified: 0, added: 0, deleted: 0, renamed: 0, conflicted: 0 };
  let changed = 0;
  for (const { path } of repos) {
    const c = changes[path];
    if (!c || !countsText(c)) continue;
    changed++;
    for (const k of Object.keys(sum) as Array<keyof WipCounts>) sum[k] += c[k];
  }
  if (!changed) return null;
  const where = repos.length > 1 ? ` in ${changed} of ${repos.length} repositories` : '';
  return (
    <HoverTooltip content={`Not committed yet${where}: ${countsText(sum)}`}>
      <span className="open-changes"><StatusCountsView counts={sum} testId="open-changes" size={12} /></span>
    </HoverTooltip>
  );
}
