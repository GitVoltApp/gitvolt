import type { GroupedRepo } from '../api/gen/GroupedRepo';
import type { Profile } from '../api/gen/Profile';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { GROUP_COLORS, newGroupId } from '../app/tabGroups';

/**
 * Pure helpers over a profile's groups of repositories (the Open Repository screen's Groups view). The list is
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
  /** `opens`: what "Open all" on it opens. */
  | { kind: 'group'; key: string; depth: number; group: RepoGroup; open: boolean; opens: GroupToOpen[] }
  /** The same repository has a row in each of its groups. */
  | { kind: 'repo'; key: string; depth: number; group: RepoGroup; repo: GroupedRepo };

/**
 * The tree's rows, groups before repositories and each by name, as VS Code's explorer. With a filter: a group whose name
 * matches with all that's in it, and each matching repository with the groups it's in, all of it open, whatever `openIds`
 * (`Profile.openRepoGroups`) has.
 */
export function groupRows(groups: RepoGroup[], openIds: string[] | undefined, filter = ''): GroupRow[] {
  const opened = new Set(openIds);
  const q = filter.trim().toLowerCase();
  const matches = (r: GroupedRepo) => r.name.toLowerCase().includes(q) || r.path.toLowerCase().includes(q);
  const rowsOf = (g: RepoGroup, depth: number, all: boolean): GroupRow[] => {
    const whole = all || g.name.toLowerCase().includes(q);
    const open = !!q || opened.has(g.id);
    const inside: GroupRow[] = open ? [
      ...childrenOf(groups, g.id).flatMap((c) => rowsOf(c, depth + 1, whole)),
      ...g.repos.filter((r) => whole || matches(r)).sort(byName).map((repo): GroupRow => ({ kind: 'repo', key: `${g.id}:${repo.path}`, depth: depth + 1, group: g, repo })),
    ] : [];
    if (!whole && inside.length === 0) return [];
    return [{ kind: 'group', key: g.id, depth, group: g, open, opens: groupsToOpen(groups, g.id) }, ...inside];
  };
  return childrenOf(groups, null).flatMap((g) => rowsOf(g, 1, !q));
}

const edit = (p: Profile, id: string, fn: (g: RepoGroup) => RepoGroup): Profile => ({ ...p, repoGroups: repoGroups(p).map((g) => (g.id === id ? fn(g) : g)) });

export function setGroupOpen(p: Profile, id: string, open: boolean): Profile {
  const others = (p.openRepoGroups ?? []).filter((x) => x !== id);
  return { ...p, openRepoGroups: open ? [...others, id] : others };
}

export const setAllOpen = (p: Profile, open: boolean): Profile => ({ ...p, openRepoGroups: open ? repoGroups(p).map((g) => g.id) : [] });

/** A new group, open, in `parent`, which opens to show it (null: the top level), with the first colour no group uses, and `repo` in it if given. */
export function addRepoGroup(p: Profile, name: string, parent: string | null, repo?: GroupedRepo, id = newGroupId()): Profile {
  const groups = repoGroups(p);
  const color = GROUP_COLORS.find((c) => !groups.some((g) => g.color === c)) ?? GROUP_COLORS[groups.length % GROUP_COLORS.length];
  const added = setGroupOpen({ ...p, repoGroups: [...groups, { id, name: name.trim(), color, parent, repos: repo ? [repo] : [] }] }, id, true);
  return parent ? setGroupOpen(added, parent, true) : added;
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

/** `repo` in group `id`, which opens to show it. */
export const addRepoToGroup = (p: Profile, id: string, repo: GroupedRepo): Profile => setGroupOpen(setRepoInGroup(p, id, repo, true), id, true);
