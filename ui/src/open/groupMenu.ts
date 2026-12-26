import { FolderGit2, FolderPlus, FolderTree, Layers, Palette, Trash2, type LucideIcon } from 'lucide-react';
import type { GroupedRepo } from '../api/gen/GroupedRepo';
import type { Profile } from '../api/gen/Profile';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { create } from 'zustand';
import { errorMessage } from '../api/client';
import { copyText } from '../api/transport';
import { useAppState } from '../app/state';
import { GROUP_COLORS } from '../app/tabGroups';
import { anchorNow } from '../branches/menus';
import { ICONS } from '../menu/icons';
import type { MenuRow } from '../menu/types';
import { colorLabel } from '../tabs/groupUi';
import { confirmAction } from '../ui/ConfirmDialog';
import { promptText } from '../ui/PromptDialog';
import { useToast } from '../ui/toastStore';
import { addRepoGroup, deleteRepoGroup, groupPath, groupsInOrder, groupsToOpen, groupTree, moveRepoGroup, renameRepoGroup, repoCount, repoGroups, setRepoGroupColor, setRepoInGroup, type GroupToOpen } from './groupModel';

const update = (fn: (p: Profile) => Profile) => useAppState.getState().updateProfile(fn);
const groupsNow = () => repoGroups(useAppState.getState().profile);

/** A group's colour as CSS; a name outside the palette (a hand-edited file) shows gray. */
export const groupColour = (color: string): string => `var(--tg-${GROUP_COLORS.includes(color as never) ? color : 'gray'})`;

type ActionRow = Extract<MenuRow, { kind: 'action' }>;
const row = (id: string, label: string, icon: LucideIcon, tooltip: string, run: () => void, extra: Partial<ActionRow> = {}): MenuRow =>
  ({ kind: 'action', id, label, icon, tooltip, run, ...extra });

const named = (value: string) => (value.trim() ? null : 'A group needs a name');

/** Asks for a name, then makes the group in that of `row` (null: the top level), with `repo` in it if given. */
export async function newGroup(row: string | null, repo?: GroupedRepo): Promise<void> {
  const a = await promptText({ title: 'New group', label: 'Group name', confirmLabel: 'Create', validate: named });
  if (a) update((p) => addRepoGroup(p, a.value, row, repo));
}

async function renameGroup(g: RepoGroup): Promise<void> {
  const a = await promptText({ title: 'Rename group', label: 'Group name', initial: g.name, confirmLabel: 'Rename', validate: named, requireChange: true });
  if (a) update((p) => renameRepoGroup(p, g.id, a.value));
}

/** The repository whose groups are being chosen, and the box the list opens under (`GroupsPicker`). */
export const useGroupsPicker = create<{ req: { repo: GroupedRepo; anchor: DOMRect } | null }>(() => ({ req: null }));

/** A repository's row, in Recent, Your repos or (`group`) one of its groups. */
export function repoRowMenu(repo: GroupedRepo, open: () => void, group?: RepoGroup): MenuRow[] {
  return [
    row('openRepo.open', 'Open', ICONS.reveal, `Open ${repo.path}`, open),
    row('openRepo.groups', 'Groups…', Layers, 'Choose the groups this repository is in', () => useGroupsPicker.setState({ req: { repo, anchor: anchorNow() } })),
    row('openRepo.copyPath', 'Copy repo path', ICONS.copy, `Copy "${repo.path}"`, () => {
      void copyText(repo.path).then(() => useToast.getState().show('Copied'), (e: unknown) => useToast.getState().show(errorMessage(e)));
    }),
    ...(group ? [
      { kind: 'separator' as const },
      row('openRepo.ungroup', `Remove from ${group.name}`, ICONS.close, 'Take it out of this group (the repository is untouched)', () => update((p) => setRepoInGroup(p, group.id, repo, false))),
    ] : []),
  ];
}

/** What "Open all" does on group `name`, where it opens `opens`. */
export function openAllText(name: string, opens: GroupToOpen[]): string {
  const n = repoCount(opens);
  if (n === 1) return `Open the repository in ${name}`;
  return `Open all ${n} repositories in ${name}, ${opens.length > 1 ? 'each group in its own tab group' : 'in a tab group'}`;
}

/** A group's row; `openAll` opens the repositories in it, `addRepos` the list of those to put in it, under `anchor`. */
export function groupRowMenu({ key, group: g }: { key: string; group: RepoGroup }, openAll: () => void, addRepos: (anchor: DOMRect) => void): MenuRow[] {
  const groups = groupsNow();
  const opens = groupsToOpen(groups, g.id);
  const inside = groupTree(groups, g.id);
  const parent = g.parent ?? null;
  const under = inside.size - 1;
  const moveTo = (to: string | null, label: string, extra: Partial<ActionRow> = {}) =>
    row(`repoGroup.move.${to ?? 'top'}`, label, to ? Layers : FolderTree, to ? `Put ${g.name} in ${label}` : `Take ${g.name} out of the group it's in`, () => update((p) => moveRepoGroup(p, g.id, to)), { ...extra, ...(to === parent ? { disabledReason: `${g.name} is already there` } : {}) });
  const subgroups = `${under} group${under === 1 ? '' : 's'}`;
  return [
    row('repoGroup.openAll', 'Open all', ICONS.reveal, openAllText(g.name, opens), openAll, opens.length ? {} : { disabledReason: `${g.name} has no repositories yet` }),
    row('repoGroup.addRepos', 'Add repositories…', FolderGit2, `Choose the repositories in ${g.name}`, () => addRepos(anchorNow())),
    row('repoGroup.newInside', 'New group inside…', FolderPlus, `Make a group in ${g.name}`, () => { void newGroup(key); }),
    row('repoGroup.rename', 'Rename…', ICONS.rename, 'Give this group another name', () => { void renameGroup(g); }),
    {
      kind: 'submenu', id: 'repoGroup.colour', label: 'Colour', icon: Palette, tooltip: "Choose the group's colour",
      rows: GROUP_COLORS.map((c) => row(`repoGroup.colour.${c}`, colorLabel(c), Palette, `Make the group ${c}`, () => update((p) => setRepoGroupColor(p, g.id, c)), { swatch: groupColour(c), ...(g.color === c ? { disabledReason: `${g.name} is already ${c}` } : {}) })),
    },
    {
      kind: 'submenu', id: 'repoGroup.move', label: 'Move to', icon: FolderTree, tooltip: 'Put this group in another, or at the top level',
      rows: [moveTo(null, 'Top level'), ...groupsInOrder(groups).filter((x) => !inside.has(x.id)).map((x) => moveTo(x.id, groupPath(groups, x.id), { swatch: groupColour(x.color) }))],
    },
    { kind: 'separator' },
    row('repoGroup.delete', 'Delete group', Trash2, 'Delete this group and those in it (the repositories are untouched)', () => {
      void confirmAction({
        arm: under ? `Click again to delete it and ${subgroups} in it` : 'Click again to delete the group', danger: true,
        title: `Delete ${g.name}?`, body: `${under ? `Deletes ${subgroups} in it too. ` : ''}The repositories are untouched.`, confirmLabel: 'Delete group',
      }).then((ok) => { if (ok) update((p) => deleteRepoGroup(p, g.id)); });
    }),
  ];
}
