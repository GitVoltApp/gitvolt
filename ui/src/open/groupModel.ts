import type { GroupedRepo } from '../api/gen/GroupedRepo';
import type { Profile } from '../api/gen/Profile';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { GROUP_COLORS, newGroupId } from '../app/tabGroups';

/**
 * Pure helpers over a profile's groups of repositories (the Open screen's Groups view). The list is
 * flat, each group naming the one it's in (`parent`), as deep as wanted; a repository can be in any
 * number of them. The core sends a group whose parent is gone, or inside it, to the top level.
 */
export const repoGroups = (p: Pick<Profile, 'repoGroups'>): RepoGroup[] => p.repoGroups ?? [];

export const byName = (a: { name: string }, b: { name: string }) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' });

/** The groups right inside `parent` (null: the top level), by name. */
const childrenOf = (groups: RepoGroup[], parent: string | null): RepoGroup[] => groups.filter((g) => (g.parent ?? null) === parent).sort(byName);

/** `id` and every group under it. */
export function groupTree(groups: RepoGroup[], id: string): Set<string> {
  const out = new Set([id]);
  for (const at of out) for (const g of groups) if (g.parent === at) out.add(g.id);
  return out;
}

/** "Work / Backend": the group's name after those it's in. */
export function groupPath(groups: RepoGroup[], id: string): string {
  const names: string[] = [];
  for (let g = groups.find((x) => x.id === id); g; g = groups.find((x) => x.id === g!.parent)) names.unshift(g.name);
  return names.join(' / ');
}

/** Every group in the order the tree shows them all open. */
export function groupsInOrder(groups: RepoGroup[]): RepoGroup[] {
  const under = (parent: string | null): RepoGroup[] => childrenOf(groups, parent).flatMap((g) => [g, ...under(g.id)]);
  return under(null);
}

/** A group "Open all" makes a tab group of, and the repositories in it. */
export interface GroupToOpen { group: RepoGroup; repos: GroupedRepo[] }

/**
 * What "Open all" on group `id` opens: it and the groups under it, each after the one it's in, with its repositories by
 * name. One in several of them is in the first alone; a group left with none isn't listed.
 */
export function groupsToOpen(groups: RepoGroup[], id: string): GroupToOpen[] {
  const seen = new Set<string>();
  const under = (g: RepoGroup): GroupToOpen[] => {
    const repos = g.repos.filter((r) => !seen.has(r.path) && seen.add(r.path)).sort(byName);
    return [...(repos.length ? [{ group: g, repos }] : []), ...childrenOf(groups, g.id).flatMap(under)];
  };
  return groups.filter((g) => g.id === id).flatMap(under);
}

export const repoCount = (opens: GroupToOpen[]): number => opens.reduce((n, o) => n + o.repos.length, 0);

export type GroupRow =
  /** `opens`: what "Open all" on it opens. `inside`: on a nested group's own row at the top level, the path of the group it's in. */
  | { kind: 'group'; key: string; depth: number; group: RepoGroup; open: boolean; opens: GroupToOpen[]; inside: string | null }
  /** The same repository has a row in each of its groups. */
  | { kind: 'repo'; key: string; depth: number; group: RepoGroup; repo: GroupedRepo };

/**
 * The tree's rows, groups before repositories and each by name, as VS Code's explorer; a nested group is at the top level
 * too, by itself. With a filter: a group whose name matches with all that's in it, and each matching repository with the
 * groups it's in, all of it open, whatever `openRows` (`Profile.openRepoGroups`) has.
 */
export function groupRows(groups: RepoGroup[], openRows: string[] | undefined, filter = ''): GroupRow[] {
  const opened = new Set(openRows);
  const q = filter.trim().toLowerCase();
  const matches = (r: GroupedRepo) => r.name.toLowerCase().includes(q) || r.path.toLowerCase().includes(q);
  // `at` starts the keys of what's under a nested group's own row: those in its place have them without.
  const rowsOf = (g: RepoGroup, depth: number, all: boolean, at: string): GroupRow[] => {
    const whole = all || g.name.toLowerCase().includes(q);
    const key = at + g.id;
    const open = !!q || opened.has(key);
    const inside: GroupRow[] = open ? [
      ...childrenOf(groups, g.id).flatMap((c) => rowsOf(c, depth + 1, whole, at)),
      ...g.repos.filter((r) => whole || matches(r)).sort(byName).map((repo): GroupRow => ({ kind: 'repo', key: `${key}:${repo.path}`, depth: depth + 1, group: g, repo })),
    ] : [];
    if (!whole && inside.length === 0) return [];
    return [{ kind: 'group', key, depth, group: g, open, opens: groupsToOpen(groups, g.id), inside: depth === 1 && g.parent ? groupPath(groups, g.parent) : null }, ...inside];
  };
  return [...groups].sort(byName).flatMap((g) => rowsOf(g, 1, !q, g.parent ? `${g.id}/` : ''));
}

const edit = (p: Profile, id: string, fn: (g: RepoGroup) => RepoGroup): Profile => ({ ...p, repoGroups: repoGroups(p).map((g) => (g.id === id ? fn(g) : g)) });

/** The group whose row's key is `row`. */
export const groupOfRow = (row: string): string => row.slice(row.lastIndexOf('/') + 1);

/** Opens or closes one row: a nested group's other one stays as it is. */
export function setRowOpen(p: Profile, row: string, open: boolean): Profile {
  const others = (p.openRepoGroups ?? []).filter((x) => x !== row);
  return { ...p, openRepoGroups: open ? [...others, row] : others };
}

/** Every group in its place and, nested, its own row with those under it. */
export function setAllOpen(p: Profile, open: boolean): Profile {
  const groups = repoGroups(p);
  const rows = (g: RepoGroup) => [g.id, ...(g.parent ? [...groupTree(groups, g.id)].map((id) => `${g.id}/${id}`) : [])];
  return { ...p, openRepoGroups: open ? groups.flatMap(rows) : [] };
}

/** A new group, open, in that of `row`, which opens to show it (null: the top level), with the first colour no group uses, and `repo` in it if given. */
export function addRepoGroup(p: Profile, name: string, row: string | null, repo?: GroupedRepo, id = newGroupId()): Profile {
  const groups = repoGroups(p);
  const color = GROUP_COLORS.find((c) => !groups.some((g) => g.color === c)) ?? GROUP_COLORS[groups.length % GROUP_COLORS.length];
  const made: RepoGroup = { id, name: name.trim(), color, parent: row && groupOfRow(row), repos: repo ? [repo] : [] };
  const added = { ...p, repoGroups: [...groups, made] };
  // Beside `row`'s others: under a nested group's own row, their keys start with that group's.
  const at = row ? row.slice(0, row.lastIndexOf('/') + 1) : '';
  return setRowOpen(row ? setRowOpen(added, row, true) : added, at + id, true);
}

export const renameRepoGroup = (p: Profile, id: string, name: string): Profile => edit(p, id, (g) => ({ ...g, name: name.trim() }));
export const setRepoGroupColor = (p: Profile, id: string, color: string): Profile => edit(p, id, (g) => ({ ...g, color }));

/** `id` into `parent` (null: the top level); into itself or a group under it, nothing changes. */
export function moveRepoGroup(p: Profile, id: string, parent: string | null): Profile {
  if (parent !== null && groupTree(repoGroups(p), id).has(parent)) return p;
  return edit(p, id, (g) => ({ ...g, parent }));
}

/** The group and those under it go; the repositories themselves are untouched. */
export function deleteRepoGroup(p: Profile, id: string): Profile {
  const gone = groupTree(repoGroups(p), id);
  return { ...p, repoGroups: repoGroups(p).filter((g) => !gone.has(g.id)) };
}

/** `repo` in group `id` or out of it; its other groups keep it. */
export const setRepoInGroup = (p: Profile, id: string, repo: GroupedRepo, on: boolean): Profile => edit(p, id, (g) => {
  const others = g.repos.filter((r) => r.path !== repo.path);
  return { ...g, repos: on ? [...others, { path: repo.path, name: repo.name }] : others };
});

/** `repo` in the group of `row`, which opens to show it. */
export const addRepoToGroup = (p: Profile, row: string, repo: GroupedRepo): Profile => setRowOpen(setRepoInGroup(p, groupOfRow(row), repo, true), row, true);
