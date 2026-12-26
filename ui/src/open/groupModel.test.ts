import { describe, expect, it } from 'vitest';
import type { Profile } from '../api/gen/Profile';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { EMPTY_PROFILE } from '../app/state';
import {
  addRepoGroup, deleteRepoGroup, groupPath, groupRows, groupsInOrder, groupsToOpen, moveRepoGroup, renameRepoGroup, repoCount, repoGroups, setAllOpen, setRepoInGroup, setRowOpen,
} from './groupModel';

const repo = (name: string) => ({ path: `/r/${name}`, name });
const group = (id: string, parent: string | null, repos: string[] = [], extra: Partial<RepoGroup> = {}): RepoGroup => ({ id, name: id, color: 'blue', parent, repos: repos.map(repo), ...extra });
/** Every row open. */
const profile = (...groups: RepoGroup[]): Profile => setAllOpen({ ...EMPTY_PROFILE, repoGroups: groups }, true);
/** The tree as drawn: a level a dot, `+`/`-` for a closed or open group with its count. */
const drawn = (p: Profile, filter = '') => groupRows(repoGroups(p), p.openRepoGroups, filter).map((r) => '.'.repeat(r.depth - 1) + (r.kind === 'group' ? `${r.open ? '-' : '+'}${r.group.name} ${repoCount(r.opens)}${r.inside ? ` in ${r.inside}` : ''}` : r.repo.name));

const sample = () => profile(group('work', null, ['zephyr', 'Atlas']), group('home', null, ['atlas-notes']), group('api', 'work', ['harbor']), group('v2', 'api', ['harbor', 'Atlas']));

describe('the groups tree', () => {
  it('groups before repositories, each by name; a repository in several has a row in each and counts once', () => {
    const work = ['-work 3', '.-api 2', '..-v2 2', '...Atlas', '...harbor', '..harbor', '.Atlas', '.zephyr'];
    const nested = ['-v2 2 in work / api', '.Atlas', '.harbor'];
    expect(drawn(sample()), 'a nested one by itself too').toEqual(['-api 2 in work', '.-v2 2', '..Atlas', '..harbor', '.harbor', '-home 1', '.atlas-notes', ...nested, ...work]);
    const keys = groupRows(repoGroups(sample()), sample().openRepoGroups).map((r) => r.key);
    expect(new Set(keys).size).toBe(keys.length);
  });

  it("a closed row hides what is under it alone: a nested group's other one, and those under it, stay as they were", () => {
    const p = setRowOpen(setRowOpen(sample(), 'v2', false), 'work', false);
    expect(drawn(p)).toEqual(['-api 2 in work', '.-v2 2', '..Atlas', '..harbor', '.harbor', '-home 1', '.atlas-notes', '-v2 2 in work / api', '.Atlas', '.harbor', '+work 3']);
    expect(drawn(setRowOpen(p, 'work', true))).toContain('..+v2 2');
    expect(drawn(setRowOpen(sample(), 'api/v2', false)).slice(0, 3)).toEqual(['-api 2 in work', '.+v2 2', '.harbor']);
  });

  it('all at once, at every level', () => {
    const shut = setAllOpen(sample(), false);
    expect(drawn(shut)).toEqual(['+api 2 in work', '+home 1', '+v2 2 in work / api', '+work 3']);
    expect(drawn(setAllOpen(shut, true))).toEqual(drawn(sample()));
  });

  it('a filter opens the way to a match, whatever is collapsed, and a group found by name shows all it has', () => {
    const shut = setAllOpen(sample(), false);
    expect(drawn(shut, ' HARB ')).toEqual(['-api 2 in work', '.-v2 2', '..harbor', '.harbor', '-v2 2 in work / api', '.harbor', '-work 3', '.-api 2', '..-v2 2', '...harbor', '..harbor']);
    expect(drawn(shut, 'home')).toEqual(['-home 1', '.atlas-notes']);
    expect(drawn(shut, 'nothing')).toEqual([]);
    expect(shut.openRepoGroups, 'as they were').toEqual([]);
  });

  it('a group opens as itself, then those under it, each repository in the first that has it', () => {
    const opens = (id: string) => groupsToOpen(repoGroups(setAllOpen(sample(), false)), id).map((o) => [o.group.id, ...o.repos.map((r) => r.name)]);
    expect(opens('work'), 'v2 has none left').toEqual([['work', 'Atlas', 'zephyr'], ['api', 'harbor']]);
    expect(opens('api')).toEqual([['api', 'harbor'], ['v2', 'Atlas']]);
    expect(opens('home')).toEqual([['home', 'atlas-notes']]);
    expect(opens('gone')).toEqual([]);
  });

  it('as deep as wanted', () => {
    let p = profile();
    for (let i = 0; i < 200; i++) p = addRepoGroup(p, `g${i}`, i ? `id${i - 1}` : null, undefined, `id${i}`);
    const deep = groupRows(repoGroups(p), p.openRepoGroups).filter((r) => !r.key.includes('/'));
    expect([deep[199].key, deep[199].depth]).toEqual(['id199', 200]);
  });
});

describe('changing the groups', () => {
  it('a new one takes a colour no other has, opens the group it goes in, and may start with a repository', () => {
    const p = addRepoGroup(setAllOpen(profile(group('work', null)), false), '  Tools ', 'work', repo('harbor'), 'new');
    expect(repoGroups(p)).toEqual([group('work', null), { id: 'new', name: 'Tools', color: 'purple', parent: 'work', repos: [repo('harbor')] }]);
    expect(drawn(p)).toEqual(['+Tools 1 in work', '-work 1', '.-Tools 1', '..harbor']);
    const deep = drawn(addRepoGroup(p, 'Deep', 'new/new', undefined, 'deep'));
    expect(deep, 'from the row by itself, that one opens').toEqual(['+Deep 0 in work / Tools', '-Tools 1 in work', '.-Deep 0', '.harbor', '-work 1', '.-Tools 1', '..+Deep 0', '..harbor']);
  });

  it('a repository joins and leaves one group, its others untouched; joining twice changes nothing', () => {
    const p = setRepoInGroup(setRepoInGroup(sample(), 'home', repo('harbor'), true), 'home', repo('harbor'), true);
    const names = (q: Profile) => groupsInOrder(repoGroups(q)).filter((g) => g.repos.some((r) => r.path === '/r/harbor')).map((g) => g.id);
    expect(names(p)).toEqual(['home', 'api', 'v2']);
    expect(repoGroups(p).find((g) => g.id === 'home')!.repos).toHaveLength(2);
    expect(names(setRepoInGroup(p, 'api', repo('harbor'), false))).toEqual(['home', 'v2']);
  });

  it('a group moves with those in it, never into itself or one of them', () => {
    const p = moveRepoGroup(sample(), 'api', 'home');
    expect(groupPath(repoGroups(p), 'v2')).toBe('home / api / v2');
    expect(groupsInOrder(repoGroups(moveRepoGroup(sample(), 'api', null))).map((g) => g.id)).toEqual(['api', 'v2', 'home', 'work']);
    const same = sample();
    expect(moveRepoGroup(same, 'work', 'v2')).toBe(same);
    expect(moveRepoGroup(same, 'work', 'work')).toBe(same);
  });

  it('deleting one deletes those in it, and leaves Recent alone', () => {
    const p = deleteRepoGroup({ ...sample(), recent: [{ ...repo('harbor'), pinned: false, openedAt: 1 }] }, 'work');
    expect(repoGroups(p).map((g) => g.id)).toEqual(['home']);
    expect(p.recent).toHaveLength(1);
    expect(repoGroups(renameRepoGroup(p, 'home', ' House '))[0].name).toBe('House');
  });
});
