import { describe, expect, it } from 'vitest';
import type { Profile } from '../api/gen/Profile';
import type { RemoteConnection } from '../api/gen/RemoteConnection';
import type { TabGroup } from '../api/gen/TabGroup';
import type { TabState } from '../api/gen/TabState';
import { EMPTY_PROFILE } from './state';
import {
  addToGroup, deleteGroup, deleteSavedGroup, GROUP_COLORS, groupOf, groupOnto, isTabHidden, moveGroup, newGroupWith, newTabInGroup, nextGroupColor,
  normalizeGroups, openAllTabs, placeTab, removeFromGroup, renameGroup, reopenSavedGroup, saveAndCloseGroup, setGroupColor, stripItems, toggleGroupCollapsed, ungroup,
} from './tabGroups';
import { closeTab, cycleTab, renameTab, setTabRepo, tabForPath } from './tabs';

const tab = (id: string) => ({ id, kind: 'repo' as const, path: `/${id}`, alias: null, worktree: null });
const group = (id: string, tabs: string[], extra: Partial<TabGroup> = {}): TabGroup => ({ id, name: '', color: 'blue', collapsed: false, tabs, ...extra });
const profile = (ids: string[], groups: TabGroup[] = [], active = ids[0]): Profile =>
  ({ ...EMPTY_PROFILE, id: 'default', tabs: ids.map(tab), activeTab: active, tabGroups: groups });
const order = (p: Profile) => p.tabs.map((t) => t.id).join('');
const members = (p: Profile) => Object.fromEntries(p.tabGroups.map((g) => [g.id, g.tabs.join('')]));
/** The strip as rendered: `[g]` for a chip, then the visible tabs. */
const strip = (p: Profile) => stripItems(p).map((i) => (i.kind === 'chip' ? `[${i.group.id}]` : i.tab.id)).join('');

describe('making a group: a tab dropped onto another', () => {
  it('the two become a new group with the next unused colour, the dragged tab beside the target', () => {
    const p = groupOnto(profile(['a', 'b', 'c', 'd']), 'a', 'c', 'g1');
    expect(order(p)).toBe('bacd'); // came from the left: lands just before the target
    expect(p.tabGroups).toEqual([group('g1', ['a', 'c'], { color: GROUP_COLORS[0] })]);
    const q = groupOnto(p, 'd', 'b', 'g2');
    expect(order(q)).toBe('bdac'); // came from the right: just after it
    expect(q.tabGroups[1]).toEqual(group('g2', ['b', 'd'], { color: GROUP_COLORS[1] }));
  });

  it('onto a grouped tab: joins that group (leaving its own)', () => {
    const p = groupOnto(profile(['a', 'b', 'c', 'd'], [group('g1', ['a', 'b']), group('g2', ['d'], { color: 'red' })]), 'd', 'a', 'x');
    expect(order(p)).toBe('adbc');
    expect(members(p)).toEqual({ g1: 'adb' });
  });

  it('the next colour skips the ones in use and wraps once all nine are', () => {
    expect(nextGroupColor(profile(['a'], [group('g', [], { color: 'blue' }), group('h', [], { color: 'cyan' })]))).toBe('purple');
    const all = GROUP_COLORS.map((c, i) => group(`g${i}`, [], { color: c }));
    expect(nextGroupColor(profile(['a'], all))).toBe(GROUP_COLORS[all.length % GROUP_COLORS.length]);
    expect(GROUP_COLORS).toHaveLength(9);
  });

  it('from the keyboard (the tab menu): a new group of one, or added to the end of a group', () => {
    let p = newGroupWith(profile(['a', 'b', 'c']), 'b', 'g1');
    expect(members(p)).toEqual({ g1: 'b' });
    p = addToGroup(p, 'a', 'g1');
    expect(order(p)).toBe('bac');
    expect(members(p)).toEqual({ g1: 'ba' });
  });
});

describe('ungrouping and removing', () => {
  it('Ungroup keeps the tabs where they are', () => {
    const p = ungroup(profile(['a', 'b', 'c'], [group('g1', ['a', 'b'])]), 'g1');
    expect(order(p)).toBe('abc');
    expect(p.tabGroups).toEqual([]);
  });

  it('removing a middle tab moves it out, just after the group', () => {
    const p = removeFromGroup(profile(['a', 'b', 'c', 'd'], [group('g1', ['a', 'b', 'c'])]), 'b');
    expect(order(p)).toBe('acbd');
    expect(members(p)).toEqual({ g1: 'ac' });
  });

  it('closing a grouped tab drops it from its group; the last one drops the group', () => {
    let p = normalizeGroups(closeTab(profile(['a', 'b', 'c'], [group('g1', ['a', 'b'])]), 'a'));
    expect(members(p)).toEqual({ g1: 'b' });
    p = normalizeGroups(closeTab(p, 'b'));
    expect(p.tabGroups).toEqual([]);
  });

  it('Delete group closes its tabs (onto the closed stack) and hands the active tab on', () => {
    const p = deleteGroup(profile(['a', 'b', 'c', 'd'], [group('g1', ['b', 'c'])], 'b'), 'g1');
    expect(order(p)).toBe('ad');
    expect(p.tabGroups).toEqual([]);
    expect(p.activeTab).toBe('d');
    expect(p.closedTabs.map((c) => c.path)).toEqual(['/b', '/c']);
  });
});

describe('dragging a tab: where it lands and the group it lands in, in one update', () => {
  const base = () => profile(['a', 'b', 'c', 'd', 'e'], [group('g1', ['b', 'c', 'd'])]);

  it('into the span of a group joins it', () => {
    const p = placeTab(base(), 'a', { after: 'c' }, 'g1');
    expect(order(p)).toBe('bcade');
    expect(members(p)).toEqual({ g1: 'bcad' });
  });

  it('at a group\'s edge, either side: in it or out of it, as asked', () => {
    expect(members(placeTab(base(), 'a', { before: 'b' }, 'g1'))).toEqual({ g1: 'abcd' }); // its first tab
    expect(members(placeTab(base(), 'a', { before: 'b' }, null))).toEqual({ g1: 'bcd' });
    expect(members(placeTab(base(), 'e', { after: 'd' }, 'g1'))).toEqual({ g1: 'bcde' }); // its last tab
    expect(members(placeTab(base(), 'e', { after: 'd' }, null))).toEqual({ g1: 'bcd' });
  });

  it('a member leaves where it is (no move), or moved out of the span', () => {
    let p = placeTab(base(), 'd', null, null);
    expect(order(p)).toBe('abcde');
    expect(members(p)).toEqual({ g1: 'bc' });
    p = placeTab(base(), 'b', { after: 'e' }, null);
    expect(order(p)).toBe('acdeb');
    expect(members(p)).toEqual({ g1: 'cd' });
  });

  it('a member moved within its group stays in it', () => {
    const p = placeTab(base(), 'd', { before: 'b' }, 'g1');
    expect(order(p)).toBe('adbce');
    expect(members(p)).toEqual({ g1: 'dbc' });
  });

  it('a group of one goes when its tab leaves', () => {
    const p = placeTab(profile(['a', 'b', 'c'], [group('g1', ['c'])]), 'c', null, null);
    expect(order(p)).toBe('abc');
    expect(p.tabGroups).toEqual([]);
  });

  it('from one group into another: one update, with both memberships right', () => {
    const p = placeTab(profile(['a', 'b', 'c', 'd'], [group('g1', ['a', 'b']), group('g2', ['c', 'd'], { color: 'red' })]), 'b', { before: 'c' }, 'g2');
    expect(order(p)).toBe('abcd');
    expect(members(p)).toEqual({ g1: 'a', g2: 'bcd' });
  });
});

describe('moving a whole group', () => {
  const base = () => profile(['a', 'b', 'c', 'd', 'e', 'f'], [group('g1', ['b', 'c']), group('g2', ['e', 'f'])]);

  it('moves its tabs together, past single tabs', () => {
    expect(order(moveGroup(base(), 'g1', { after: 'd' }))).toBe('adbcef');
    expect(order(moveGroup(base(), 'g1', { before: 'a' }))).toBe('bcadef');
  });

  it('never lands inside another group: past it whole', () => {
    const p = moveGroup(base(), 'g1', { after: 'e' });
    expect(order(p)).toBe('adefbc');
    expect(members(p)).toEqual({ g1: 'bc', g2: 'ef' });
    expect(order(moveGroup(base(), 'g2', { before: 'c' }))).toBe('aefbcd');
  });
});

describe('collapsing', () => {
  it('a collapsed group shows only its chip; the active tab stays visible in it', () => {
    let p = profile(['a', 'b', 'c', 'd'], [group('g1', ['b', 'c'])], 'a');
    expect(strip(p)).toBe('a[g1]bcd');
    p = toggleGroupCollapsed(p, 'g1');
    expect(p.tabGroups[0].collapsed).toBe(true);
    expect(strip(p)).toBe('a[g1]d');
    expect(isTabHidden(p, 'b')).toBe(true);
    p = { ...p, activeTab: 'c' };
    expect(strip(p)).toBe('a[g1]cd');
    expect(isTabHidden(p, 'c')).toBe(false);
    expect(strip(toggleGroupCollapsed(p, 'g1'))).toBe('a[g1]bcd');
  });

  it('Ctrl+Tab skips the tabs of a collapsed group, except the active one', () => {
    const p = profile(['a', 'b', 'c', 'd'], [group('g1', ['b', 'c'], { collapsed: true })], 'a');
    expect(cycleTab(p, 1).activeTab).toBe('d');
    expect(cycleTab({ ...p, activeTab: 'd' }, -1).activeTab).toBe('a');
    // Its active tab is in the cycle, the others still aren't.
    const q = { ...p, activeTab: 'b' };
    expect(cycleTab(q, 1).activeTab).toBe('d');
    expect(cycleTab(q, -1).activeTab).toBe('a');
  });
});

describe('the group menu', () => {
  it('names, recolours, and opens a new tab at the group\'s end (expanding it)', () => {
    let p = profile(['a', 'b', 'c'], [group('g1', ['a', 'b'], { collapsed: true })]);
    p = renameGroup(setGroupColor(p, 'g1', 'green'), 'g1', '  Backend ');
    expect(p.tabGroups[0]).toMatchObject({ name: 'Backend', color: 'green' });
    const r = newTabInGroup(p, 'g1', 'n');
    expect(order(r.profile)).toBe('abnc');
    expect(r.profile.tabs[2].kind).toBe('open');
    expect(r.profile.activeTab).toBe('n');
    expect(r.profile.tabGroups[0]).toMatchObject({ tabs: ['a', 'b', 'n'], collapsed: false });
  });
});

describe('save and close, then reopen', () => {
  it('saves the group (name, colour, repos in order) and closes its tabs, not onto the closed stack', () => {
    const start = profile(['a', 'b', 'c', 'd'], [group('g1', ['b', 'c'], { name: 'Web', color: 'pink' })], 'c');
    const withAlias = { ...start, tabs: start.tabs.map((t) => (t.id === 'c' ? { ...t, alias: 'Site', worktree: '/c-wt' } : t)) };
    const p = saveAndCloseGroup(withAlias, 'g1');
    expect(order(p)).toBe('ad');
    expect(p.activeTab).toBe('d');
    expect(p.tabGroups).toEqual([]);
    expect(p.closedTabs).toEqual([]);
    expect(p.savedGroups).toEqual([{ id: 'g1', name: 'Web', color: 'pink', tabs: [{ path: '/b', alias: null, worktree: null }, { path: '/c', alias: 'Site', worktree: '/c-wt' }] }]);
  });

  it('reopening puts the tabs back as the group at the end, active on its first tab, and forgets the saved copy', () => {
    const saved = saveAndCloseGroup(profile(['a', 'b', 'c', 'd'], [group('g1', ['b', 'c'], { name: 'Web', color: 'pink', collapsed: true })]), 'g1');
    let n = 0;
    const p = reopenSavedGroup(saved, 'g1', () => `n${++n}`);
    expect(order(p)).toBe('adn1n2');
    expect(p.tabs.slice(2).map((t) => t.path)).toEqual(['/b', '/c']);
    expect(p.tabGroups).toEqual([group('g1', ['n1', 'n2'], { name: 'Web', color: 'pink' })]);
    expect(p.activeTab).toBe('n1');
    expect(p.savedGroups).toEqual([]);
  });

  it('a repo that\'s open again meanwhile isn\'t opened twice', () => {
    const saved = saveAndCloseGroup(profile(['a', 'b', 'c'], [group('g1', ['b', 'c'])]), 'g1');
    const p = reopenSavedGroup({ ...saved, tabs: [...saved.tabs, tab('b')] }, 'g1', () => 'n');
    expect(order(p)).toBe('abn');
    expect(members(p)).toEqual({ g1: 'n' });
  });

  it("another machine's tab (the desktop app's) keeps how it's reached, and is never a repository of this one", () => {
    const remote: RemoteConnection = { transport: 'ssh', target: 'devbox', user: null, path: '/b', folder: 'tmp', keep: true, openedAt: 1 };
    const far: TabState = { id: 'far', kind: 'open', path: null, alias: 'Far', remote };
    const p = profile(['a', 'b'], [group('g1', ['b', 'far'])]);
    const saved = saveAndCloseGroup({ ...p, tabs: [...p.tabs, far] }, 'g1');
    expect(saved.savedGroups[0].tabs[1]).toEqual({ path: '/b', alias: 'Far', worktree: '/b', remote });
    let n = 0;
    const back = reopenSavedGroup({ ...saved, tabs: [...saved.tabs, tab('b')] }, 'g1', () => `n${++n}`);
    expect(back.tabs.at(-1)).toEqual({ ...far, id: 'n1' });
    expect(tabForPath({ ...back, activeTab: 'n1' }, '/c', 'new').tabId, "a folder opened doesn't take its place").toBe('new');
    expect(setTabRepo(back, 'n1', '/c').tabs.at(-1)?.remote).toBeUndefined();
    expect(renameTab(back, 'n1', '').tabs.at(-1)).toEqual({ ...far, id: 'n1', alias: null });
  });
  it('a saved group can be deleted', () => {
    const saved = saveAndCloseGroup(profile(['a', 'b'], [group('g1', ['b'])]), 'g1');
    expect(deleteSavedGroup(saved, 'g1').savedGroups).toEqual([]);
  });
});

describe('opening a group of repositories', () => {
  const WORK = { id: 'w', name: 'Work', color: 'pink' };
  const blank = (id: string) => ({ id, kind: 'open' as const, path: null, alias: null, worktree: null });
  /** `ids` with an Open tab, `o`, active. */
  const start = (ids: string[], groups: TabGroup[] = []): Profile => ({ ...profile(ids, groups, 'o'), tabs: ids.map((id) => (id === 'o' ? blank(id) : tab(id))) });
  const API = { id: 'i', name: 'API', color: 'cyan' };
  /** `inside`: those of a group in it. */
  const openAll = (p: Profile, paths: string[], inside: string[] = []) => {
    let n = 0;
    const opens = [{ group: WORK, repos: paths }, { group: API, repos: inside }].filter((o) => o.repos.length);
    return openAllTabs(p, opens.map((o) => ({ ...o, repos: o.repos.map((path) => ({ path })) })), 'o', () => `n${++n}`);
  };
  const shown = (p: Profile) => p.tabs.map((t) => t.path).join('');

  it("is a tab group with its name and colour in the Open tab's place, in order, the first shown", () => {
    const p = openAll(start(['a', 'o', 'b']), ['/c', '/d', '/e']);
    expect([shown(p), order(p), p.activeTab]).toEqual(['/a/c/d/e/b', 'an1n2n3b', 'n1']);
    expect(p.tabGroups).toEqual([group('w', ['n1', 'n2', 'n3'], { name: 'Work', color: 'pink' })]);
  });

  it('a group in it has a tab group of its own, next to it', () => {
    const p = openAll(start(['a', 'o', 'b']), ['/c', '/d'], ['/e', '/a']);
    expect([shown(p), p.activeTab]).toEqual(['/c/d/e/a/b', 'n1']);
    expect(p.tabGroups).toEqual([group('w', ['n1', 'n2'], { name: 'Work', color: 'pink' }), group('i', ['n3', 'a'], { name: 'API', color: 'cyan' })]);
    // Again, with one more repository in the first: it goes to that one's end.
    const again = openAll({ ...p, tabs: [blank('o'), ...p.tabs] }, ['/c', '/d', '/b'], ['/e', '/a']);
    expect([shown(again), again.activeTab]).toEqual(['/c/d/b/e/a', 'n1']);
  });

  it("a tab showing one already joins, in its place among them; one in another group stays there", () => {
    const p = openAll(start(['a', 'b', 'o', 'c'], [group('g1', ['a'])]), ['/d', '/c', '/a', '/b']);
    expect([shown(p), p.activeTab]).toEqual(['/a/d/c/b', 'n1']);
    expect(members(p)).toEqual({ g1: 'a', w: 'n1cb' });
  });

  it('again: its tab group opens and takes what it lacks at its end, keeping what was done to it', () => {
    const mine = group('w', ['a', 'b'], { name: 'Mine', color: 'red', collapsed: true });
    const p = openAll(start(['a', 'b', 'c', 'o'], [mine]), ['/b', '/d', '/a']);
    expect([shown(p), p.activeTab]).toEqual(['/a/b/d/c', 'b']);
    expect(p.tabGroups).toEqual([{ ...mine, collapsed: false, tabs: ['a', 'b', 'n1'] }]);
    const all = openAll(start(['a', 'b', 'o'], [mine]), ['/a', '/b']);
    expect([shown(all), all.activeTab], 'nothing left for the Open tab').toEqual(['/a/b', 'a']);
  });

  it("from an Open tab in a group, goes after that group", () => {
    const p = openAll(start(['a', 'o', 'b'], [group('g1', ['a', 'o', 'b'])]), ['/c']);
    expect([shown(p), members(p)]).toEqual(['/a/b/c', { g1: 'ab', w: 'n1' }]);
  });

  it("a tab on another worktree of a repository isn't that repository's", () => {
    const p = start(['a', 'o']);
    p.tabs[0] = { ...p.tabs[0], worktree: '/a-fix' };
    expect(members(openAll(p, ['/a', '/a-fix']))).toEqual({ w: 'n1a' });
  });

  it('saved before a linked worktree loaded, it leaves the tab open on that one where it is', () => {
    const saved = saveAndCloseGroup(openAll(start(['a', 'o']), ['/a-fix']), 'w');
    const p = { ...saved, tabs: [...saved.tabs, { ...tab('b'), path: '/a', worktree: '/a-fix' }] };
    expect(reopenSavedGroup(p, 'w').tabs).toEqual(p.tabs);
  });

  it('saved and closed again, it takes the place of the one saved before', () => {
    const once = saveAndCloseGroup(openAll(start(['a', 'o']), ['/c']), 'w');
    const twice = saveAndCloseGroup(openAll({ ...once, tabs: [...once.tabs, blank('o')] }, ['/d']), 'w');
    expect(twice.savedGroups.map((s) => [s.id, s.tabs.map((t) => t.path)])).toEqual([['w', ['/d']]]);
  });
});

describe('normalizeGroups: the invariants after any change', () => {
  it('drops unknown tab ids and empty groups, orders members as the strip, and pulls a group together', () => {
    const p = normalizeGroups(profile(['a', 'b', 'c', 'd'], [group('g1', ['d', 'zz', 'b']), group('g2', ['nope'])]));
    expect(members(p)).toEqual({ g1: 'bd' });
    expect(order(p)).toBe('abdc');
  });

  it('is the identity (same object) when nothing needs fixing', () => {
    const p = profile(['a', 'b'], [group('g1', ['a', 'b'])]);
    expect(normalizeGroups(p)).toBe(p);
  });

  it('an old profile, without groups, loads as having none', () => {
    const old = { ...profile(['a']) } as Partial<Profile>;
    delete old.tabGroups;
    delete old.savedGroups;
    const p = normalizeGroups(old as Profile);
    expect(p.tabGroups).toEqual([]);
    expect(p.savedGroups).toEqual([]);
    expect(groupOf(p, 'a')).toBeUndefined();
  });
});
