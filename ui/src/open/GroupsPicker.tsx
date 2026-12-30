import { FolderPlus } from 'lucide-react';
import { useMemo } from 'react';
import { registerAppSlot } from '../app/slots';
import { useAppState } from '../app/state';
import { RefPicker, type PickAction, type PickItem } from '../ui/RefPicker';
import { useGroupsPicker } from './groupMenu';
import { addRepoGroup, groupPath, groupsInOrder, isGroupName, repoGroups, setRepoInGroup } from './groupModel';

const close = () => useGroupsPicker.setState({ req: null });

/** The groups a repository is in, to choose, from its row's menu: a check on each it's in, and the list stays for the next. What's typed names a new one. */
export function GroupsPicker() {
  const req = useGroupsPicker((s) => s.req);
  const stored = useAppState((s) => s.profile.repoGroups);
  const update = useAppState((s) => s.updateProfile);
  const repo = req?.repo;
  const items = useMemo((): PickItem[] => {
    const groups = repoGroups({ repoGroups: stored });
    return repo ? groupsInOrder(groups).map((g) => {
      const [label, checked] = [groupPath(groups, g.id), g.repos.some((r) => r.path === repo.path)];
      return { id: g.id, label, checked, tooltip: checked ? `Take ${repo.name} out of ${label}` : `Add ${repo.name} to ${label}` };
    }) : [];
  }, [repo, stored]);
  if (!req || !repo) return null;
  const newGroup = (typed: string): PickAction => {
    const name = typed.trim();
    const why = !name ? 'Type its name above' : isGroupName(repoGroups({ repoGroups: stored }), name) ? `A group named ${name} already exists` : undefined;
    return {
      id: 'new', label: why ? 'New group…' : `New group "${name}"`, icon: FolderPlus, tooltip: `Make a group with ${repo.name} in it`,
      disabledReason: why, run: () => update((p) => addRepoGroup(p, name, null, repo)),
    };
  };
  return (
    <RefPicker
      anchor={req.anchor} items={items} placeholder={`Groups of ${repo.name}`} onClose={close} onPick={(g) => update((p) => setRepoInGroup(p, g.id, repo, !g.checked))}
      typed={newGroup}
    />
  );
}

export const offGroupsPicker = registerAppSlot('overlay', 'repoGroupsPicker', GroupsPicker);
