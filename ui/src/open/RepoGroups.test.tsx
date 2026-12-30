import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { EMPTY_PROFILE, useAppState } from '../app/state';
import { ContextMenu } from '../menu/ContextMenu';
import { useMenu } from '../menu/menuStore';
import { ArmLayer } from '../ui/arm/ArmLayer';
import { useToast } from '../ui/toastStore';
import { TooltipHost } from '../ui/TooltipHost';
import { useTooltip } from '../ui/tooltipStore';
import { useGroupsPicker } from './groupMenu';
import { repoGroups, setAllOpen, setGroupOpen } from './groupModel';
import { forgetChanges } from './GroupChanges';
import { GroupsPicker } from './GroupsPicker';
import { RepoGroups } from './RepoGroups';

const api = vi.hoisted(() => ({ pickFolder: vi.fn(), scanFolders: vi.fn(), worktreeAt: vi.fn(), wipCounts: vi.fn() }));
vi.mock('../api/client', () => ({ api, errorMessage: (e: unknown) => String((e as { message?: string }).message ?? e) }));

const repo = (name: string) => ({ path: `/r/${name}`, name });
const group = (id: string, parent: string | null, repos: string[]): RepoGroup => ({ id, name: id, color: 'blue', parent, repos: repos.map(repo) });
const groups = () => repoGroups(useAppState.getState().profile);
const onOpen = vi.fn();
const onOpenAll = vi.fn();
const FOLDERS = ['/r'];

/** Every row open but `shut`. */
let shut: string[] = [];
function show(...list: RepoGroup[]) {
  const all = setAllOpen({ ...EMPTY_PROFILE, id: 'p', repoGroups: list }, true);
  useAppState.setState({ loaded: true, profile: shut.reduce((p, row) => setGroupOpen(p, row, false), all) });
  render(<><RepoGroups shown folders={FOLDERS} onOpen={onOpen} onOpenAll={onOpenAll} /><GroupsPicker /><ContextMenu /><ArmLayer /><TooltipHost /></>);
}
const rows = () => screen.queryAllByRole('treeitem').map((r) => `${'.'.repeat(Number(r.getAttribute('aria-level')) - 1)}${r.getAttribute('aria-label')}`);
const row = (name: string) => screen.getByRole('treeitem', { name });
const active = () => document.querySelector('[role="treeitem"][data-active="true"]')?.getAttribute('aria-label');
const key = (k: string, extra = {}) => fireEvent.keyDown(screen.getByRole('tree', { name: 'Groups' }), { key: k, ...extra });

describe('the Groups view', () => {
  beforeEach(() => { vi.clearAllMocks(); shut = []; api.scanFolders.mockResolvedValue([]); api.wipCounts.mockRejectedValue(new Error('unreadable')); forgetChanges(); });
  afterEach(() => { act(() => { useMenu.getState().close(); useGroupsPicker.setState({ req: null }); }); cleanup(); });

  it('a click folds a group and opens it again; a repository opens', () => {
    show(group('work', null, ['harbor']), group('api', 'work', ['harbor']));
    expect(rows(), 'a nested group only in its own').toEqual(['work', '.api', '..harbor', '.harbor']);
    fireEvent.click(row('api'));
    expect(rows()).toEqual(['work', '.api', '.harbor']);
    fireEvent.click(row('work'));
    expect(rows()).toEqual(['work']);
    expect(row('work').getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(row('work'));
    expect(rows(), 'api is still closed').toEqual(['work', '.api', '.harbor']);
    fireEvent.click(row('harbor'));
    expect(onOpen).toHaveBeenCalledExactlyOnceWith('/r/harbor');
  });

  it('Collapse all closes every group and Expand all opens them, some closed already or not', () => {
    show(group('work', null, ['harbor']), group('api', 'work', ['atlas']), group('home', null, []));
    fireEvent.click(screen.getByRole('button', { name: 'Collapse all' }));
    expect(rows()).toEqual(['home', 'work']);
    fireEvent.click(row('work'));
    expect(rows(), 'api is still closed').toEqual(['home', 'work', '.api', '.harbor']);
    fireEvent.click(screen.getByRole('button', { name: 'Expand all' }));
    expect(rows()).toEqual(['home', 'work', '.api', '..atlas', '.harbor']);
    fireEvent.click(row('home'));
    fireEvent.click(screen.getByRole('button', { name: 'Collapse all' }));
    expect(rows()).toEqual(['home', 'work']);
  });

  it('the arrows move, fold, and go up to the group and into it, as in VS Code', () => {
    show(group('work', null, ['harbor']), group('zeta', 'work', ['atlas']));
    expect(active()).toBe('work');
    key('ArrowDown'); key('ArrowDown');
    expect(active()).toBe('atlas');
    key('ArrowLeft');
    expect(active()).toBe('zeta');
    key('ArrowLeft');
    expect([active(), rows()]).toEqual(['zeta', ['work', '.zeta', '.harbor']]);
    key('ArrowLeft');
    expect(active()).toBe('work');
    key('ArrowRight');
    expect(active()).toBe('zeta');
    key('ArrowRight');
    expect([active(), rows().length]).toEqual(['zeta', 4]);
    key('ArrowDown'); key('ArrowDown');
    key('Enter');
    expect(onOpen).toHaveBeenCalledExactlyOnceWith('/r/harbor');
    key('Home');
    key(' ');
    expect([active(), rows()]).toEqual(['work', ['work']]);
  });

  it('a filter shows the matches open and folds nothing', () => {
    shut = ['work'];
    show(group('work', null, ['harbor', 'atlas']));
    fireEvent.change(screen.getByRole('textbox', { name: 'Filter groups' }), { target: { value: 'harb' } });
    expect(rows()).toEqual(['work', '.harbor']);
    fireEvent.click(row('work'));
    expect([rows().length, useAppState.getState().profile.openRepoGroups]).toEqual([2, []]);
    fireEvent.change(screen.getByRole('textbox', { name: 'Filter groups' }), { target: { value: 'zzz' } });
    expect(screen.getByText('No group or repository matches.')).toBeTruthy();
  });

  it("a repository's menu lists the groups, and puts it in several without closing", () => {
    show(group('all', null, ['harbor']), group('work', null, []), group('home', null, []));
    fireEvent.contextMenu(row('harbor'));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Groups…' }));
    const item = (name: string) => within(screen.getByRole('listbox', { name: 'Groups of harbor' })).getByRole('option', { name });
    expect(item('home').getAttribute('aria-checked')).toBe('false');
    fireEvent.click(item('home'));
    fireEvent.click(item('work'));
    expect([item('home'), item('work')].map((i) => i.getAttribute('aria-checked'))).toEqual(['true', 'true']);
    expect(groups().map((g) => g.repos)).toEqual([[repo('harbor')], [repo('harbor')], [repo('harbor')]]);
    expect(useTooltip.getState().tip, 'what a pick would have done').toBeNull();
    fireEvent.click(item('home'));
    expect(groups().map((g) => g.repos.length)).toEqual([1, 1, 0]);
  });

  it("a group's folder opens all in it and the groups under it, whatever is folded or filtered; an empty one has none", () => {
    shut = ['work'];
    show(group('work', null, ['harbor', 'atlas']), group('api', 'work', ['lantern', 'harbor']), group('empty', null, []));
    fireEvent.click(screen.getByRole('button', { name: 'Open all in work' }));
    expect(onOpenAll).toHaveBeenCalledExactlyOnceWith([{ group: groups()[0], repos: [repo('atlas'), repo('harbor')] }, { group: groups()[1], repos: [repo('lantern')] }]);
    expect(rows(), "not the row's own click").toEqual(['empty', 'work']);
    expect(screen.queryByRole('button', { name: 'Open all in empty' })).toBeNull();
    key('End'); key('ArrowUp');
    key('F10', { shiftKey: true });
    expect(screen.getByRole('menuitem', { name: 'Open all' }).getAttribute('aria-disabled')).toBe('true');
    act(() => useMenu.getState().close());
    key('ArrowDown');
    key('F10', { shiftKey: true });
    fireEvent.click(screen.getByRole('menuitem', { name: 'Open all' }));
    expect(onOpenAll).toHaveBeenCalledTimes(2);
  });

  it("a group's + lists the repositories known, and puts in and takes out each one pressed; the list stays", async () => {
    shut = ['empty'];
    show(group('work', null, ['atlas']), group('empty', null, []));
    act(() => useAppState.setState((s) => ({ profile: { ...s.profile, recent: [{ ...repo('harbor'), pinned: false, openedAt: 1 }, { ...repo('atlas'), pinned: false, openedAt: 2 }] } })));
    api.scanFolders.mockResolvedValue([{ ...repo('lantern'), branch: 'main', modified: 1 }, { ...repo('harbor'), branch: 'main', modified: 1 }]);
    const add = screen.getByRole('button', { name: 'Add repositories to empty' });
    expect(add.textContent, 'an empty group says what its + does').toBe('Add repositories');
    expect(screen.getByRole('button', { name: 'Add repositories to work' }).textContent).toBe('');
    fireEvent.click(add);
    expect(rows(), "not the row's own click").toEqual(['empty', 'work', '.atlas']);
    const list = await screen.findByRole('listbox', { name: 'Repositories in empty' });
    await within(list).findByRole('option', { name: /^lantern/ });
    const options = () => within(list).getAllByRole('option').map((o) => [o.querySelector('.picker-label')!.textContent, o.getAttribute('aria-checked')]);
    expect(options()).toEqual([['atlas', 'false'], ['harbor', 'false'], ['lantern', 'false']]);
    fireEvent.click(within(list).getByRole('option', { name: /^lantern/ }));
    fireEvent.click(within(list).getByRole('option', { name: /^harbor/ }));
    expect(options()).toEqual([['atlas', 'false'], ['harbor', 'true'], ['lantern', 'true']]);
    expect(rows(), 'it opened to show them').toEqual(['empty', '.harbor', '.lantern', 'work', '.atlas']);
    fireEvent.click(within(list).getByRole('option', { name: /^harbor/ }));
    expect(rows()).toEqual(['empty', '.lantern', 'work', '.atlas']);
    fireEvent.click(screen.getByRole('button', { name: 'Add repositories to empty' }));
    expect(screen.queryByRole('listbox'), 'the + closes it').toBeNull();
  });

  it("the group's menu has it too, and a repository that isn't listed comes from a directory", async () => {
    show(group('work', null, []));
    api.pickFolder.mockResolvedValue('/r/harbor/src');
    api.worktreeAt.mockResolvedValue('/r/harbor');
    key('F10', { shiftKey: true });
    fireEvent.click(screen.getByRole('menuitem', { name: 'Add repositories…' }));
    await act(async () => { fireEvent.click(screen.getByText('Choose a directory…')); });
    expect(api.pickFolder).toHaveBeenCalledExactlyOnceWith('/r');
    expect(rows(), 'the repository the directory is in').toEqual(['work', '.harbor']);
    api.worktreeAt.mockResolvedValue('/r/harbor-fix');
    fireEvent.click(screen.getByRole('button', { name: 'Add repositories to work' }));
    await act(async () => { fireEvent.click(screen.getByText('Choose a directory…')); });
    expect(groups()[0].repos, 'a linked worktree as itself').toEqual([repo('harbor'), repo('harbor-fix')]);
    api.worktreeAt.mockRejectedValue({ message: 'Not a git repository: /tmp/x' });
    fireEvent.click(screen.getByRole('button', { name: 'Add repositories to work' }));
    await act(async () => { fireEvent.click(screen.getByText('Choose a directory…')); });
    expect(useToast.getState().message).toBe('Not a git repository: /tmp/x');
    expect(rows()).toEqual(['work', '.harbor', '.harbor-fix']);
  });

  const counts = (modified: number, added = 0) => ({ modified, added, deleted: 0, renamed: 0, conflicted: 0 });
  /** Each `git status` asked for and not answered yet, by its repository. */
  const holdCounts = () => {
    const asked = new Map<string, (c: ReturnType<typeof counts> | null) => Promise<void>>();
    api.wipCounts.mockImplementation((path: string) => new Promise((ok, no) => {
      asked.set(path.slice(3), (c) => act(async () => { asked.delete(path.slice(3)); if (c) ok(c); else no(new Error('unreadable')); }));
    }));
    return asked;
  };
  const said = (name: string) => within(screen.getAllByRole('treeitem', { name })[0]).queryByRole('img')?.getAttribute('aria-label') ?? null;

  it('asks for a repository by its whole path, a newline in it too', async () => {
    show(group('work', null, ['one\ntwo']));
    await act(async () => {});
    expect(api.wipCounts.mock.calls).toEqual([['/r/one\ntwo']]);
  });

  it("says what is not committed in each repository as it's read, a slow one holding up nothing, and in a group added up, each once", async () => {
    const asked = holdCounts();
    show(group('work', null, ['harbor', 'lantern', 'gone']), group('api', 'work', ['harbor', 'atlas']), group('quiet', null, ['lantern']));
    expect([...asked.keys()]).toEqual(['atlas', 'gone', 'harbor', 'lantern']);
    await asked.get('harbor')!(counts(2));
    expect([said('work'), said('harbor'), said('atlas')]).toEqual(['2 modified', '2 modified', null]);
    await asked.get('gone')!(null);
    await asked.get('lantern')!(counts(0));
    await asked.get('atlas')!(counts(1, 3));
    expect(['work', 'api', 'quiet', 'gone', 'atlas'].map(said)).toEqual(['3 modified · 3 added', '3 modified · 3 added', null, null, '1 modified · 3 added']);
    fireEvent.mouseEnter(within(row('work')).getByRole('img').parentElement!);
    expect(await screen.findByText('Not committed yet in 2 of 4 repositories: 3 modified · 3 added')).toBeTruthy();
  });

  it("the window coming back reads them again, but not one still being read or read a moment ago", async () => {
    let now = 1_000_000;
    vi.spyOn(performance, 'now').mockImplementation(() => now);
    const asked = holdCounts();
    show(group('work', null, ['harbor', 'atlas']));
    await asked.get('harbor')!(counts(2));
    fireEvent.focus(window);
    expect([api.wipCounts.mock.calls.length, [...asked.keys()]]).toEqual([2, ['atlas']]);
    now += 6_000;
    fireEvent.focus(window);
    expect([api.wipCounts.mock.calls.length, [...asked.keys()]], 'atlas is still being read').toEqual([3, ['atlas', 'harbor']]);
    await asked.get('harbor')!(counts(1));
    expect(said('harbor')).toBe('1 modified');
    await asked.get('atlas')!(counts(0));
    vi.mocked(performance.now).mockRestore();
  });

  it('reads only while the view is shown, a few at once; leaving it drops the rest', async () => {
    const asked = holdCounts();
    const names = ['a', 'b', 'c', 'd', 'e', 'f'];
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'p', repoGroups: [group('work', null, names)] } });
    const view = (shown: boolean) => <RepoGroups shown={shown} folders={FOLDERS} onOpen={onOpen} onOpenAll={onOpenAll} />;
    const { rerender } = render(view(false));
    expect(asked.size).toBe(0);
    rerender(view(true));
    expect([...asked.keys()]).toEqual(['a', 'b', 'c', 'd']);
    await asked.get('b')!(counts(1));
    expect([...asked.keys()]).toEqual(['a', 'c', 'd', 'e']);
    rerender(view(false));
    for (const name of [...asked.keys()]) await asked.get(name)!(counts(1));
    expect(asked.size, 'f was never asked for').toBe(0);
    rerender(view(true));
    expect([...asked.keys()], 'the others were read a moment ago').toEqual(['f']);
    await asked.get('f')!(counts(0));
  });

  const box = () => screen.queryByRole<HTMLInputElement>('textbox', { name: 'Group name' });
  const newGroup = () => fireEvent.click(screen.getByRole('button', { name: 'New group' }));
  const fromMenu = (group: string, item: string) => { fireEvent.contextMenu(row(group)); fireEvent.click(screen.getByRole('menuitem', { name: item })); };
  const type = (value: string, k?: string) => { fireEvent.change(box()!, { target: { value } }); if (k) fireEvent.keyDown(box()!, { key: k }); };
  /** The keyboard's row, if the tree has it. */
  const keyRow = () => (document.activeElement === screen.queryByRole('tree', { name: 'Groups' }) ? active() : null);

  it('the first group is named under the sentence, an empty name refused, and the keyboard goes on from it', () => {
    show();
    expect(screen.queryByRole('tree')).toBeNull();
    newGroup();
    expect([rows(), document.activeElement]).toEqual([['New group'], box()]);
    expect(screen.queryByRole('dialog')).toBeNull();
    type(' ', 'Enter');
    expect([groups(), box()?.value], 'nothing made, the box stays').toEqual([[], ' ']);
    fireEvent.keyDown(box()!, { key: 'Escape' });
    expect([rows(), document.activeElement?.textContent]).toEqual([[], ' New group']);
    newGroup();
    type('Work ', 'Enter');
    expect([rows(), keyRow(), box()]).toEqual([['Work'], 'Work', null]);
    key('ArrowRight');
    key('F10', { shiftKey: true });
    fireEvent.click(screen.getByRole('menuitem', { name: 'New group inside…' }));
    type('Backend', 'Enter');
    expect([rows(), keyRow()]).toEqual([['Work', '.Backend'], 'Backend']);
  });

  it('one in a closed group is named as the first in it, in the colour it will get; Esc leaves it closed', () => {
    shut = ['work'];
    show(group('work', null, ['harbor']), group('api', 'work', []));
    fromMenu('work', 'New group inside…');
    expect(rows()).toEqual(['work', '.New group', '.api', '.harbor']);
    expect(row('New group').querySelector<HTMLElement>('.open-group-dot')!.style.background).toBe('var(--tg-purple)');
    type('Tools', 'Escape');
    expect([rows(), keyRow(), groups().length]).toEqual([['work'], 'work', 2]);
    fromMenu('work', 'New group inside…');
    type('Tools', 'Enter');
    expect([rows(), keyRow()]).toEqual([['work', '.api', '.Tools', '.harbor'], 'Tools']);
    expect(groups()[2]).toMatchObject({ name: 'Tools', color: 'purple', parent: 'work' });
  });

  it("Rename puts the box in the name's place, all of it selected", () => {
    show(group('work', null, ['harbor']), group('api', 'work', []));
    fromMenu('api', 'Rename…');
    expect([box()!.value, box()!.selectionStart, box()!.selectionEnd, row('api').contains(box())]).toEqual(['api', 0, 3, true]);
    fireEvent.click(row('api'));
    expect(row('api').getAttribute('aria-expanded'), 'the row is no target').toBe('true');
    fireEvent.keyDown(box()!, { key: ' ' });
    fireEvent.keyDown(box()!, { key: 'ArrowUp' });
    expect(active(), "the keys are the text's").toBe('api');
    type('Services', 'Escape');
    expect(rows()).toEqual(['work', '.api', '.harbor']);
    fromMenu('api', 'Rename…');
    type(' Services ', 'Enter');
    expect([rows(), keyRow()]).toEqual([['work', '.Services', '.harbor'], 'Services']);
    fromMenu('Services', 'Rename…');
    type('', 'Enter');
    expect(box(), 'a group has a name').not.toBeNull();
    fireEvent.blur(box()!);
    expect([rows(), box()]).toEqual([['work', '.Services', '.harbor'], null]);
  });

  it('leaving the box keeps a name and drops none; a press on the tree is for the row it was on', async () => {
    show(group('work', null, ['harbor']), group('api', 'work', []));
    newGroup();
    type('Zoo');
    fireEvent.blur(box()!);
    expect([rows(), box()]).toEqual([['work', '.api', '.harbor', 'Zoo'], null]);
    newGroup();
    fireEvent.pointerDown(row('api'));
    fireEvent.blur(box()!);
    expect(box(), 'the rows stay until the click').not.toBeNull();
    fireEvent.pointerUp(row('api'));
    fireEvent.click(row('api'));
    await vi.waitFor(() => expect(box()).toBeNull());
    expect([rows(), row('api').getAttribute('aria-expanded')]).toEqual([['work', '.api', '.harbor', 'Zoo'], 'false']);
  });

  it('the window losing the focus keeps the box; leaving the page or the profile drops it', () => {
    show(group('work', null, []));
    newGroup();
    type('Zoo');
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    fireEvent.blur(box()!);
    vi.mocked(document.hasFocus).mockRestore();
    expect(box()?.value).toBe('Zoo');
    act(() => useAppState.setState((s) => ({ profile: { ...s.profile, id: 'other' } })));
    expect([rows(), box()]).toEqual([['work'], null]);
    cleanup();
    const view = (shown: boolean) => <RepoGroups shown={shown} folders={FOLDERS} onOpen={onOpen} onOpenAll={onOpenAll} />;
    const { rerender } = render(view(true));
    newGroup();
    type('Zoo');
    rerender(view(false));
    rerender(view(true));
    expect([rows(), box()]).toEqual([['work'], null]);
  });

  it('a filter shows the new row, and goes if it would hide the group', () => {
    show(group('work', null, []));
    const filter = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Filter groups' });
    fireEvent.change(filter(), { target: { value: 'zzz' } });
    newGroup();
    expect(rows()).toEqual(['New group']);
    type('Home', 'Enter');
    expect([filter().value, rows(), keyRow()]).toEqual(['', ['Home', 'work'], 'Home']);
    fireEvent.change(filter(), { target: { value: 'work' } });
    fromMenu('work', 'New group inside…');
    type('Tools', 'Enter');
    expect([filter().value, rows()], 'shown with the one it is in').toEqual(['work', ['work', '.Tools']]);
  });

  it("a repository's Groups… list makes the group typed in its box, with the repository in it, and stays", () => {
    show(group('Work', null, ['harbor']), group('api', 'Work', []));
    fromMenu('harbor', 'Groups…');
    const search = screen.getByRole('combobox', { name: 'Groups of harbor' });
    const foot = () => { const el = document.querySelector('[data-action="new"]')!; return [el.textContent, el.getAttribute('aria-disabled'), el.getAttribute('aria-selected')]; };
    const press = (k: string) => fireEvent.keyDown(search, { key: k });
    const options = () => [...document.querySelectorAll('.picker-rows [role="option"]')].map((o) => [o.textContent, o.getAttribute('aria-checked'), o.getAttribute('aria-selected')]);
    expect(foot()).toEqual(['New group…', 'true', 'false']);
    fireEvent.change(search, { target: { value: 'API' } });
    expect(foot(), 'a group has it').toEqual(['New group…', 'true', 'false']);
    fireEvent.change(search, { target: { value: ' API docs ' } });
    expect(foot(), 'nothing matches: Enter runs it').toEqual(['New group "API docs"', null, 'true']);
    press('Enter');
    expect(options(), 'the cursor is on it').toEqual([['API docs', 'true', 'true']]);
    expect(foot()).toEqual(['New group…', 'true', 'false']);
    expect(groups()[2]).toMatchObject({ name: 'API docs', parent: null, repos: [repo('harbor')] });
    fireEvent.change(search, { target: { value: 'wor' } });
    expect(foot()).toEqual(['New group "wor"', null, 'false']);
    press('ArrowDown'); press('ArrowDown'); press('Enter');
    expect(options()).toEqual([['wor', 'true', 'true'], ['Work', 'true', 'false'], ['Work / api', 'false', 'false']]);
  });

  it("a group's menu, from the menu key: a group can't move into itself or where it is, or take the colour it has", () => {
    show(group('work', null, []), group('api', 'work', []), group('home', null, []));
    key('End'); key('ArrowLeft'); key('ArrowLeft');
    expect(active()).toBe('work');
    key('F10', { shiftKey: true });
    fireEvent.click(screen.getByRole('menuitem', { name: 'Colour' }));
    expect(screen.getByRole('menuitem', { name: 'Blue' }).getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(screen.getByRole('menuitem', { name: 'Move to' }));
    const sub = document.querySelector<HTMLElement>('[data-depth="1"]')!;
    const items = within(sub).getAllByRole('menuitem');
    expect(items.map((i) => [i.textContent, i.getAttribute('aria-disabled')])).toEqual([['Top level', 'true'], ['home', null]]);
    fireEvent.click(items[1]);
    expect(rows()).toEqual(['home', '.work', '..api']);
  });

  it('Delete group arms first, saying what else goes; the ✕ takes a repository out of that group alone', async () => {
    show(group('work', null, ['harbor']), group('api', 'work', ['harbor']));
    fireEvent.click(screen.getByRole('button', { name: 'Remove harbor from api' }));
    expect(rows()).toEqual(['work', '.api', '.harbor']);
    expect(onOpen, 'the row under it is not pressed').not.toHaveBeenCalled();
    fireEvent.contextMenu(row('work'));
    expect(active(), "the keyboard's row is the one pressed").toBe('work');
    fireEvent.click(screen.getByRole('menuitem', { name: 'Delete group' }));
    expect(groups()).toHaveLength(2);
    expect(screen.getByRole('menuitem', { name: 'Click again to delete it and 1 group in it' })).toBeTruthy();
  });
});
