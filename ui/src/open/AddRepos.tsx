import { FolderOpen } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { api, errorMessage } from '../api/client';
import type { GroupedRepo } from '../api/gen/GroupedRepo';
import { basename } from '../app/osPath';
import { useAppState } from '../app/state';
import { RefPicker, type PickItem } from '../ui/RefPicker';
import { useToast } from '../ui/toastStore';
import { addRepoToGroup, byName, repoGroups, setRepoInGroup } from './groupModel';

/** The group whose repositories are being chosen, the box the list opens under, and what opened it. */
export interface Adding { id: string; anchor: DOMRect; opener: Element | null }

/** The folder a repository is in, to tell two of the same name apart. */
const folderName = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-2);

const show = (e: unknown) => useToast.getState().show(errorMessage(e), { error: true });

/** A directory from the system's picker: the worktree it's in goes in group `id`, as Open directory… would open it. */
async function addDirectory(id: string, start: string | null): Promise<void> {
  try {
    const picked = await api.pickFolder(start);
    if (!picked) return;
    const path = await api.worktreeAt(picked);
    useAppState.getState().updateProfile((p) => addRepoToGroup(p, id, { path, name: basename(path) }));
  } catch (e) {
    show(e);
  }
}

/**
 * The repositories to put in a group: those in it, in Recent and under Your repos' directories, a check on the ones in
 * it. A pick puts one in or takes it out and the list stays for the next. One that isn't listed comes from a directory.
 */
export function AddRepos({ adding, folders, onClose }: { adding: Adding; folders: string[]; onClose(): void }) {
  const recent = useAppState((s) => s.profile.recent);
  const stored = useAppState((s) => s.profile.repoGroups);
  const update = useAppState((s) => s.updateProfile);
  const group = repoGroups({ repoGroups: stored }).find((g) => g.id === adding.id);
  const [scanned, setScanned] = useState<GroupedRepo[]>([]);
  // Those in it at first: one taken out keeps its row, to put back.
  const [had] = useState(() => group?.repos ?? []);
  useEffect(() => {
    let gone = false;
    // Your repos' own box says why a scan failed.
    if (folders.length) void api.scanFolders(folders, false).then((r) => { if (!gone) setScanned(r); }, () => undefined);
    return () => { gone = true; };
  }, [folders]);
  const repos = useMemo(() => {
    const by = new Map<string, GroupedRepo>();
    for (const { path, name } of [...had, ...recent, ...scanned]) if (!by.has(path)) by.set(path, { path, name });
    return [...by.values()].sort((a, b) => byName(a, b) || a.path.localeCompare(b.path));
  }, [had, recent, scanned]);
  const inside = group?.repos;
  const items = useMemo((): PickItem[] => {
    const on = new Set(inside?.map((r) => r.path));
    return repos.map((r) => ({ id: r.path, label: r.name, detail: folderName(r.path), checked: on.has(r.path), tooltip: r.path }));
  }, [repos, inside]);
  if (!group) return null;
  return (
    <RefPicker
      anchor={adding.anchor} ignore={adding.opener} items={items} placeholder={`Repositories in ${group.name}`} onClose={onClose}
      onPick={(i) => update((p) => (i.checked ? setRepoInGroup(p, group.id, { path: i.id, name: i.label }, false) : addRepoToGroup(p, group.id, { path: i.id, name: i.label })))}
      actions={[{ id: 'directory', label: 'Choose a directory…', icon: FolderOpen, tooltip: "Add a repository that isn't listed here", run: () => void addDirectory(group.id, folders.at(-1) ?? null) }]}
    />
  );
}
