import { useEffect, useMemo, useState } from 'react';
import { api } from '../api/client';
import type { GroupedRepo } from '../api/gen/GroupedRepo';
import type { RepoGroup } from '../api/gen/RepoGroup';
import type { WipCounts } from '../api/gen/WipCounts';
import { countsText, StatusCountsView } from '../files/FileList';
import { HoverTooltip } from '../ui/HoverTooltip';

/** Each repository's changes not committed yet, by its path; one git can't read isn't there. */
export type Changes = { [path in string]?: WipCounts };

/** The changes in the groups' repositories: read as the view is shown, as its repositories change, and when the window
 * gets the focus back. Nothing polls. */
export function useChanges(groups: RepoGroup[]): Changes {
  const [changes, setChanges] = useState<Changes>({});
  const paths = useMemo(() => [...new Set(groups.flatMap((g) => g.repos.map((r) => r.path)))].sort().join('\n'), [groups]);
  useEffect(() => {
    if (!paths) return;
    // The newest read's answer is the one shown.
    let newest = 0;
    const read = () => {
      const n = ++newest;
      void api.wipCounts(paths.split('\n')).then((c) => { if (n === newest) setChanges(c); }, () => undefined);
    };
    read();
    window.addEventListener('focus', read);
    return () => { newest = -1; window.removeEventListener('focus', read); };
  }, [paths]);
  return changes;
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
