import { act, fireEvent, render, screen } from '@testing-library/react';
import { Search } from 'lucide-react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { LocalBranch } from '../api/gen/LocalBranch';
import type { RowPayload } from '../api/gen/RowPayload';

const api = vi.hoisted(() => ({ fetch: vi.fn(async () => ({ status: 'done', changed: false })) }));
vi.mock('../api/client', () => ({ api, errorMessage: String, onEvent: () => () => {} }));
const checkoutLocal = vi.hoisted(() => vi.fn());
vi.mock('../branches/checkout', () => ({ checkoutLocal }));

await import('./feature');
const { Toolbar } = await import('./Toolbar');
const { registerToolbarButton, registerToolbarChip } = await import('./registry');
const { registerActions } = await import('../app/actions');
const { RepoContext } = await import('../app/repoContext');
const { useRuntime } = await import('../app/runtime');
const { EMPTY_PROFILE, useAppState } = await import('../app/state');
const { useOps } = await import('../app/ops');
const useQueueModule = await import('../queue/store');
const { useMenu } = await import('../menu/menuStore');
const { LONG_PRESS_MS } = await import('../menu/pressDrag');
const { mouseDown, mouseUp } = await import('../menu/pressTesting');
const { useToast } = await import('../ui/toastStore');
const { useTabViews } = await import('../app/tabStores');
const { createRepoViewStore } = await import('../repo/store');
const { fakeServices } = await import('../repo/testServices');

const branch = (name: string, target: string, over: Partial<LocalBranch> = {}): LocalBranch => ({
  name, fullName: `refs/heads/${name}`, target, upstream: null, ahead: 0, behind: 0, gone: false, tipTime: 0, summary: '', author: '', isHead: false, worktree: null, checkedOut: null, pushTarget: null, pushBehind: null, rewritten: null, ...over,
});

const ctx = { tabId: 't', repoId: 4, path: '/r', worktree: '/r', info: null };
const renderToolbar = () => render(<RepoContext value={ctx}><Toolbar /></RepoContext>);

describe('Toolbar', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useOps.setState({ ops: {}, prompts: [], errors: [], unread: 0 });
    useMenu.getState().close();
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null }], activeTab: 't' } });
    useRuntime.setState({ tabs: {} });
    useRuntime.getState().patch('t', {
      status: 'ready',
      repo: { id: 4, path: '/r', name: 'gitvolt', worktree: '/r' },
      graph: { rows: [], labels: [], maxLanes: 0, pinnedRefs: [], head: { branch: 'refs/heads/main', target: 'aaaaaaaaaa', detached: false, unborn: false }, truncated: false, worktrees: [] },
      sidebar: { locals: [branch('main', 'aaaaaaaaaa', { isHead: true }), branch('feature/login', 'bbbbbbbbbb', { ahead: 2, behind: 1 })], remotes: [], worktrees: [], stashes: [], tags: [], submodules: {} },
    });
  });

  describe('the WIP button', () => {
    const commit = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
    const wip = (modified: number, added = 0): RowPayload => ({ ...commit('wip:/r'), kind: 'wip', wip: { worktreePath: '/r', worktreeName: null, modified, added, deleted: 0, renamed: 0, conflicted: 0 } });
    const graphOf = (rows: RowPayload[]) => ({ rows, labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: 'a', detached: false, unborn: false }, truncated: false, worktrees: [] } as unknown as GraphPayload);
    const withGraph = (rows: RowPayload[]) => {
      const services = fakeServices();
      const store = createRepoViewStore(4, '/r', graphOf(rows), services);
      useTabViews.setState({ views: { t: { repo: 4, services, store } } });
      return store;
    };
    const slot = () => document.querySelector('.toolbar .tb-end')!.firstElementChild as HTMLElement;

    it('sits left of Actions and Search, shows the change count, and keeps its place when there are none', async () => {
      const off = registerActions([{ id: 'edit.find', label: 'Find', group: 'Edit', icon: Search, tooltip: 'Find commits', run: vi.fn() }]);
      const store = withGraph([wip(2, 1), commit('a')]);
      renderToolbar();
      const b = screen.getByRole('button', { name: '3 changes' });
      expect([...document.querySelector('.toolbar .tb-end')!.children].map((c) => c.getAttribute('aria-label'))).toEqual(['3 changes', 'Search']);
      expect(b).toHaveAttribute('aria-pressed', 'false');
      fireEvent.mouseEnter(b);
      expect(await screen.findByRole('tooltip')).toHaveTextContent('Show the working directory changes (Ctrl+Shift+G)');
      act(() => store.getState().setGraph(graphOf([wip(1), commit('a')])));
      expect(screen.getByRole('button', { name: '1 change' })).toBe(slot());
      // Clean: hidden, out of the tab order, its place kept.
      act(() => store.getState().setGraph(graphOf([commit('a')])));
      expect(screen.queryByRole('button', { name: /change/ })).toBeNull();
      expect(slot()).toHaveClass('tb-hidden');
      expect(slot()).toHaveAttribute('tabindex', '-1');
      off();
      useTabViews.setState({ views: {} });
    });

    it('selects the WIP row on a click, then shows pressed, and a second click does nothing', () => {
      const store = withGraph([wip(1), commit('a')]);
      store.getState().selectRow(1);
      renderToolbar();
      fireEvent.click(screen.getByRole('button', { name: '1 change' }));
      expect(store.getState().selection).toMatchObject({ kind: 'wip', index: 0 });
      const b = screen.getByRole('button', { name: '1 change' });
      expect(b).toHaveAttribute('aria-pressed', 'true');
      const before = store.getState();
      fireEvent.click(b);
      expect(store.getState()).toBe(before);
      useTabViews.setState({ views: {} });
    });
  });

  it('a registered chip sits right of the branch picker', () => {
    const off = registerToolbarChip({ id: 'test.chip', order: 0, Component: () => <button type="button">Reviewing !12 · 1 pending</button> });
    renderToolbar();
    const branch = screen.getByRole('button', { name: 'Branch: main' });
    const chip = screen.getByRole('button', { name: 'Reviewing !12 · 1 pending' });
    expect(branch.compareDocumentPosition(chip) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(chip.closest('.tb-start')).not.toBeNull();
    off();
  });

  it('shows the repository and its current branch', () => {
    renderToolbar();
    expect(screen.getByRole('toolbar', { name: 'Repository toolbar' })).toHaveTextContent('gitvolt');
    expect(screen.getByRole('button', { name: 'Branch: main' })).toBeInTheDocument();
  });

  it('Fetch runs the default (Fetch All: a user fetch), and its caret opens the default picker', async () => {
    renderToolbar();
    useToast.getState().dismiss();
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, op: 1, server: { lines: 0, warning: null } } as never);
    fireEvent.click(screen.getByRole('button', { name: 'Fetch' }));
    expect(api.fetch).toHaveBeenCalledWith(4, false);
    await act(async () => { await Promise.resolve(); });
    expect(useToast.getState().message).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Fetch options' }));
    expect(screen.getByRole('menu', { name: 'Select a default pull/fetch operation to execute when clicking this button' })).toBeInTheDocument();
    expect(screen.getAllByRole('menuitemradio').map((r) => r.textContent)).toEqual(['Fetch All', 'Pull (fast-forward if possible)', 'Pull (fast-forward only)', 'Pull (rebase)']);
    expect(screen.getByRole('menuitemradio', { name: 'Fetch All' })).toHaveAttribute('aria-checked', 'true');
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Pull (rebase)' }));
    expect(useAppState.getState().settings.syncButton).toBe('pullRebase');
    expect(api.fetch).toHaveBeenCalledTimes(1);
    useAppState.getState().setSettings({ syncButton: 'fetchAll' });
  });

  it('Fetch is busy while the user\'s fetch runs for this repo, not another repo', () => {
    renderToolbar();
    act(() => useOps.getState().apply({ type: 'opStarted', op: 1, kind: 'fetch', repo: 9, label: 'other', interactive: true }));
    expect(screen.getByRole('button', { name: 'Fetch' })).toBeEnabled();
    act(() => useOps.getState().apply({ type: 'opStarted', op: 2, kind: 'fetch', repo: 4, label: 'gitvolt', interactive: true }));
    expect(screen.getByRole('button', { name: 'Fetch' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Fetch' })).toHaveAttribute('aria-busy', 'true');
  });

  it('a background fetch leaves Fetch alone, until a user\'s Fetch waits on it', () => {
    renderToolbar();
    act(() => useOps.getState().apply({ type: 'opStarted', op: 3, kind: 'fetch', repo: 4, label: 'gitvolt', interactive: false }));
    expect(screen.getByRole('button', { name: 'Fetch' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Fetch' })).not.toHaveAttribute('aria-busy');
    act(() => useOps.getState().showOp(3));
    expect(screen.getByRole('button', { name: 'Fetch' })).toHaveAttribute('aria-busy', 'true');
    act(() => useOps.getState().apply({ type: 'opFinished', op: 3, kind: 'fetch', repo: 4, outcome: 'ok', message: null, command: null }));
    expect(screen.getByRole('button', { name: 'Fetch' })).toBeEnabled();
  });

  it('renders buttons from registered action ids, and none for an action that does not exist', () => {
    const run = vi.fn();
    const offA = registerActions([{ id: 'test.search', label: 'Find commits', group: 'Edit', icon: Search, tooltip: 'Find in the graph', shortcuts: ['Ctrl+F'], run }]);
    const offB = registerToolbarButton({ action: 'test.search', label: 'Search', order: 30 });
    const offC = registerToolbarButton({ action: 'test.missing', label: 'Ghost', order: 40 });
    renderToolbar();
    expect(screen.queryByRole('button', { name: 'Ghost' })).toBeNull();
    const buttons = screen.getAllByRole('button').map((b) => b.getAttribute('aria-label'));
    expect(buttons.indexOf('Search')).toBeGreaterThan(buttons.indexOf('Fetch'));
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(run).toHaveBeenCalledTimes(1);
    offA(); offB(); offC();
  });

  it('end-placed buttons sit in the end group, centre ones in the centred group, in DOM order', () => {
    const run = vi.fn();
    const offA = registerActions([{ id: 'test.end', label: 'End thing', group: 'Edit', icon: Search, tooltip: 'x', run }, { id: 'test.mid', label: 'Mid thing', group: 'Edit', icon: Search, tooltip: 'y', run }]);
    const offB = registerToolbarButton({ action: 'test.end', label: 'EndBtn', placement: 'end', order: 1 });
    const offC = registerToolbarButton({ action: 'test.mid', label: 'MidBtn', order: 99 });
    const { container } = renderToolbar();
    const groups = [...container.querySelector('.toolbar')!.children];
    expect(groups.map((g) => g.className)).toEqual(['tb-group tb-start', 'tb-group tb-center', 'tb-group tb-end']);
    const [, centre, end] = groups;
    const names = (g: Element) => [...g.querySelectorAll('[aria-label]')].map((b) => b.getAttribute('aria-label'));
    expect(names(centre).indexOf('Fetch')).toBeLessThan(names(centre).indexOf('MidBtn'));
    // The WIP button's place is kept while there are no changes (no layout shift).
    expect(names(end)).toEqual(['EndBtn', '0 changes']);
    offA(); offB(); offC();
  });

  it('Search appears once find registers edit.find, and runs it', () => {
    const first = renderToolbar();
    expect(screen.queryByRole('button', { name: 'Search' })).toBeNull();
    first.unmount();
    const run = vi.fn();
    const off = registerActions([{ id: 'edit.find', label: 'Find', group: 'Edit', icon: Search, tooltip: 'Find commits', shortcuts: ['Ctrl+F'], run }]);
    renderToolbar();
    const names = screen.getAllByRole('button').map((b) => b.getAttribute('aria-label'));
    expect(names.indexOf('Search')).toBe(names.indexOf('Fetch options') + 1);
    const end = document.querySelector('.toolbar .tb-end')!;
    expect([...end.children].map((b) => b.getAttribute('aria-label'))).toEqual(['0 changes', 'Search']);
    fireEvent.click(screen.getByRole('button', { name: 'Search' }));
    expect(run).toHaveBeenCalledTimes(1);
    off();
  });

  it('a button\'s action registered after the toolbar mounted still appears, and goes when released', () => {
    renderToolbar();
    expect(screen.queryByRole('button', { name: 'Search' })).toBeNull();
    let off: () => void = () => {};
    act(() => { off = registerActions([{ id: 'edit.find', label: 'Find', group: 'Edit', icon: Search, tooltip: 'Find commits', run: vi.fn() }]); });
    expect(screen.getByRole('button', { name: 'Search' })).toBeInTheDocument();
    act(() => off());
    expect(screen.queryByRole('button', { name: 'Search' })).toBeNull();
  });

  it('the branch picker lists the local branches and checks out the picked one', () => {
    renderToolbar();
    fireEvent.click(screen.getByRole('button', { name: 'Branch: main' }));
    const options = screen.getAllByRole('option');
    // Alphabetical by default.
    // Then, under a separator, Open branch in browser (greyed: no upstream here).
    expect(options.map((o) => o.textContent)).toEqual(['feature/login2↑ 1↓', 'main', 'Open branch in browser']);
    fireEvent.click(screen.getByText('feature/login'));
    expect(checkoutLocal).toHaveBeenCalledWith('t', 'feature/login');
    expect(screen.queryByRole('listbox')).toBeNull();
  });

  it('shows a queued badge on a button whose op waits in the queue', () => {
    const { useQueue } = useQueueModule;
    act(() => useQueue.getState().set(4, { running: { id: 1, label: 'commit', kind: 'commit', op: 9 }, queued: [{ id: 2, label: 'fetch r', kind: 'fetch', op: 10 }], stopped: null }));
    renderToolbar();
    expect(screen.getByRole('button', { name: 'Fetch' }).querySelector('.tb-queued')).not.toBeNull();
    act(() => useQueue.getState().set(4, { running: null, queued: [], stopped: null }));
    expect(screen.getByRole('button', { name: 'Fetch' }).querySelector('.tb-queued')).toBeNull();
  });

  it('a button\'s view can disable it with a reason, keeping its tooltip reachable', async () => {
    const run = vi.fn();
    const offA = registerActions([{ id: 't.view', label: 'Undo', group: 'Edit', icon: Search, tooltip: 'Undo', run }]);
    const offB = registerToolbarButton({ action: 't.view', order: 99, useView: () => ({ tooltip: 'Nothing to undo', disabled: true }) });
    renderToolbar();
    const b = screen.getByRole('button', { name: 'Undo' });
    expect(b).toHaveAttribute('aria-disabled', 'true');
    fireEvent.click(b);
    expect(run).not.toHaveBeenCalled();
    fireEvent.mouseEnter(b);
    expect(await screen.findByRole('tooltip')).toHaveTextContent('Nothing to undo');
    offA();
    offB();
  });

  it('a picker button\'s caret opens its picker; menuRows build the caret\'s rows when it opens; a view sets the caption', async () => {
    const run = vi.fn();
    const offA = registerActions([{ id: 't.sync', label: 'Fetch', group: 'Repository', icon: Search, tooltip: 'Fetch every remote', run }, { id: 't.push', label: 'Push', group: 'Repository', icon: Search, tooltip: 'Push', run }]);
    let mode = 'fetchAll';
    const offB = registerToolbarButton({ action: 't.sync', order: 98, picker: { title: 'Pick one', options: [{ value: 'fetchAll', label: 'Fetch All' }, { value: 'pullFfOnly', label: 'Pull (fast-forward only)' }], useValue: () => mode, set: (v) => { mode = v; } }, useView: () => ({ tooltip: 'Pull origin/main into main (fast-forward only)', disabled: false, label: 'Pull' }) });
    const rows = vi.fn(() => [{ kind: 'action' as const, id: 'up', label: 'origin/main', icon: Search, tooltip: 'Track origin/main', run }]);
    const offC = registerToolbarButton({ action: 't.push', order: 99, menuRows: rows });
    renderToolbar();
    expect(screen.getByRole('button', { name: 'Pull' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Pull options' }));
    expect(await screen.findByText('Pick one')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Pull (fast-forward only)' }));
    expect(mode).toBe('pullFfOnly');
    expect(run).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Push options' }));
    expect(rows).toHaveBeenCalled();
    offA();
    offB();
    offC();
  });
  it('the caret toggles: a second press closes the menu even when the caret awaits prepareMenu', async () => {
    const run = vi.fn();
    const offA = registerActions([{ id: 't.undo', label: 'Undo', group: 'Repository', icon: Search, tooltip: 'Undo', run }]);
    const offB = registerToolbarButton({ action: 't.undo', order: 97, prepareMenu: async () => { await Promise.resolve(); }, menuRows: () => [{ kind: 'action' as const, id: 'u', label: 'one', icon: Search, tooltip: 'one', run }] });
    const { ContextMenu } = await import('../menu/ContextMenu');
    render(<RepoContext value={ctx}><Toolbar /><ContextMenu /></RepoContext>);
    const caret = screen.getByRole('button', { name: 'Undo options' });
    const press = () => { fireEvent.pointerDown(caret); fireEvent.pointerUp(caret); fireEvent.click(caret); };
    press();
    await vi.waitFor(() => expect(useMenu.getState().rows).not.toBeNull());
    press();
    await new Promise((r) => setTimeout(r, 20));
    expect(useMenu.getState().rows).toBeNull();
    expect(caret.getAttribute('aria-expanded')).toBe('false');
    offA();
    offB();
  });
  describe('split buttons (the ▾ attached; a hold opens its menu)', () => {
    const run = vi.fn();
    const pick = vi.fn();
    let offs: Array<() => void> = [];
    beforeEach(() => {
      run.mockClear();
      pick.mockClear();
      offs = [
        registerActions([{ id: 't.undo', label: 'Undo', group: 'Repository', icon: Search, tooltip: 'Undo', run }, { id: 't.plain', label: 'Plain', group: 'Repository', icon: Search, tooltip: 'Plain', run }]),
        registerToolbarButton({ action: 't.undo', order: 97, menuRows: () => [{ kind: 'action' as const, id: 'u', label: 'Undo the commit', icon: Search, tooltip: 'one', run: pick }] }),
        registerToolbarButton({ action: 't.plain', order: 98 }),
      ];
    });
    afterEach(() => {
      vi.useRealTimers();
      act(() => useMenu.getState().close());
      for (const off of offs) off();
    });
    const renderWithMenu = async () => {
      const { ContextMenu } = await import('../menu/ContextMenu');
      render(<RepoContext value={ctx}><Toolbar /><ContextMenu /></RepoContext>);
      return { main: screen.getByRole('button', { name: 'Undo' }), caret: screen.getByRole('button', { name: 'Undo options' }) };
    };

    it('pairs the button and its ▾ as two buttons in one split, each with its own name; a plain button is no split', async () => {
      const { main, caret } = await renderWithMenu();
      expect(main.parentElement).toHaveClass('tb-split');
      expect(caret.parentElement).toBe(main.parentElement);
      expect(main).toHaveClass('tb-btn', 'tb-split-main');
      expect(caret).toHaveClass('tb-btn', 'tb-caret');
      expect(main.nextElementSibling).toBe(caret);
      const plain = screen.getByRole('button', { name: 'Plain' });
      expect(plain).not.toHaveClass('tb-split-main');
      expect(plain.parentElement).toHaveClass('tb-group');
    });

    it('a press shorter than the hold is a click: the action runs and no menu opens', async () => {
      vi.useFakeTimers();
      const { main } = await renderWithMenu();
      mouseDown(main);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS - 1); });
      mouseUp(main, 10, 10, main);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS); });
      expect(useMenu.getState().rows).toBeNull();
      expect(run).toHaveBeenCalledOnce();
    });

    it('a hold opens the ▾ menu, anchored on the ▾; its release on the button runs nothing and the menu stays', async () => {
      vi.useFakeTimers();
      const { main, caret } = await renderWithMenu();
      mouseDown(main);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS); });
      expect(useMenu.getState().rows).not.toBeNull();
      expect(useMenu.getState().anchor).toBe(caret);
      expect(caret).toHaveAttribute('aria-expanded', 'true');
      mouseUp(main, 11, 10, main);
      expect(run).not.toHaveBeenCalled();
      expect(useMenu.getState().rows).not.toBeNull();
    });

    it('after a hold, dragging onto a row and releasing picks it, and the button does not run', async () => {
      vi.useFakeTimers();
      const { main } = await renderWithMenu();
      mouseDown(main);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS); });
      mouseUp(screen.getByText('Undo the commit'), 40, 70, document.body);
      expect(pick).toHaveBeenCalledOnce();
      expect(run).not.toHaveBeenCalled();
      expect(useMenu.getState().rows).toBeNull();
    });

    it('leaving the button before the hold cancels it: no menu, and nothing is left running', async () => {
      vi.useFakeTimers();
      const { main } = await renderWithMenu();
      mouseDown(main);
      fireEvent.pointerLeave(main);
      expect(vi.getTimerCount()).toBe(0);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS * 2); });
      expect(useMenu.getState().rows).toBeNull();
      // A release clears its timer too.
      mouseDown(main);
      mouseUp(main, 10, 10, main);
      expect(vi.getTimerCount()).toBeLessThanOrEqual(1); // only the click swallow's own end tick
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS * 2); });
      expect(useMenu.getState().rows).toBeNull();
    });

    it('the ▾ opens on the press; dragging onto a row and releasing picks it', async () => {
      const { caret } = await renderWithMenu();
      mouseDown(caret);
      expect(useMenu.getState().rows).not.toBeNull();
      mouseUp(screen.getByText('Undo the commit'), 40, 70, document.body);
      expect(pick).toHaveBeenCalledOnce();
      expect(run).not.toHaveBeenCalled();
    });

    it('a picker button: a hold opens its picker, and a release on a row sets it without running the button', async () => {
      vi.useFakeTimers();
      let mode = 'a';
      offs.push(
        registerActions([{ id: 't.pick', label: 'Sync', group: 'Repository', icon: Search, tooltip: 'Sync', run }]),
        registerToolbarButton({ action: 't.pick', order: 99, picker: { title: 'Pick one', options: [{ value: 'a', label: 'Mode A' }, { value: 'b', label: 'Mode B' }], useValue: () => mode, set: (v) => { mode = v; } } }),
      );
      await renderWithMenu();
      const main = screen.getByRole('button', { name: 'Sync' });
      mouseDown(main);
      act(() => { vi.advanceTimersByTime(LONG_PRESS_MS); });
      expect(screen.getByRole('button', { name: 'Sync options' })).toHaveAttribute('aria-expanded', 'true');
      mouseUp(screen.getByText('Mode B'), 40, 80, document.body);
      expect(mode).toBe('b');
      expect(run).not.toHaveBeenCalled();
      expect(screen.queryByText('Pick one')).toBeNull();
    });

    it('the ▾ toggles: pressed again, its menu closes and stays closed', async () => {
      const { caret } = await renderWithMenu();
      mouseDown(caret);
      mouseUp(caret, 10, 10, caret);
      expect(useMenu.getState().rows).not.toBeNull();
      mouseDown(caret);
      mouseUp(caret, 10, 10, caret);
      expect(useMenu.getState().rows).toBeNull();
      expect(caret).toHaveAttribute('aria-expanded', 'false');
    });
  });
});
