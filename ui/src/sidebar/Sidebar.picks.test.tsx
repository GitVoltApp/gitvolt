import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LocalBranch } from '../api/gen/LocalBranch';

const branchDeletePlan = vi.fn(async () => ({ locals: [], remotes: [] }));
vi.mock('../api/client', () => ({ api: { lastPush: vi.fn(async () => null), graph: vi.fn(async () => ({})), saveProfile: vi.fn(async () => null), branchDeletePlan: (...a: unknown[]) => branchDeletePlan(...(a as [])) }, errorMessage: String, onEvent: () => () => {} }));
vi.mock('../app/graphNav', () => ({ goToCommit: vi.fn(), selectCommit: vi.fn(() => true) }));

const { Sidebar } = await import('./Sidebar');
const { useMenu } = await import('../menu/menuStore');
const { EMPTY_GRAPH } = await import('../app/testShell');
const { createRepoViewStore, RepoViewContext } = await import('../repo/store');
const { fakeServices } = await import('../repo/testServices');
const { RepoContext } = await import('../app/repoContext');
const { useRuntime } = await import('../app/runtime');
const { EMPTY_PROFILE, useAppState } = await import('../app/state');
const { useSidebarPicks } = await import('./picks');

const branch = (name: string, isHead = false): LocalBranch => ({ name, fullName: `refs/heads/${name}`, target: name.padEnd(40, '0'), upstream: null, ahead: 0, behind: 0, gone: false, tipTime: 0, summary: '', author: '', isHead, worktree: null, checkedOut: null, pushTarget: null, pushBehind: null, rewritten: null });
const ctx = { tabId: 't', repoId: 4, path: '/r', worktree: '/r', info: null };
const local = () => within(screen.getByRole('region', { name: 'Local' }));
const row = (name: string) => local().getByRole('treeitem', { name });
const picked = () => local().getAllByRole('treeitem').filter((r) => r.getAttribute('aria-selected') === 'true').map((r) => r.getAttribute('aria-label') ?? r.textContent);
const rowsOpen = () => useMenu.getState().rows?.map((r) => (r.kind === 'separator' ? '---' : r.label)) ?? null;

// GPUI: sidebar/picks/tests.rs.
describe('the sidebar\'s branch selection', () => {
  beforeEach(() => {
    branchDeletePlan.mockClear();
    useSidebarPicks.setState({ byTab: {} });
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null }], activeTab: 't' } });
    useRuntime.setState({ tabs: {} });
    useRuntime.getState().patch('t', {
      status: 'ready',
      repo: { id: 4, path: '/r', name: 'r', worktree: '/r' } as never,
      sidebar: { locals: [branch('main', true), branch('dev'), branch('feature/a'), branch('feature/b'), branch('feature/deep/c')], remotes: [], worktrees: [], stashes: [], tags: [], submodules: {} },
    });
  });
  afterEach(() => act(() => useMenu.getState().close()));
  const renderIt = () => render(<RepoViewContext value={createRepoViewStore(4, '/r', EMPTY_GRAPH, fakeServices())}><RepoContext value={ctx}><Sidebar /></RepoContext></RepoViewContext>);

  it('Ctrl and Shift clicks pick, a picked folder takes what is under it, and a plain click clears', () => {
    renderIt();
    fireEvent.click(row('dev'));
    expect(picked()).toEqual([]);
    fireEvent.click(row('feature/b'), { ctrlKey: true });
    expect(picked()).toEqual(['dev', 'feature/b']);
    fireEvent.click(row('dev'), { shiftKey: true });
    expect(useSidebarPicks.getState().byTab.t.picks.local).toEqual(['refs/heads/dev', 'local:feature', 'refs/heads/feature/a', 'refs/heads/feature/b']);
    expect(picked()).toEqual(['dev', 'feature', 'feature/a', 'feature/b', 'deep', 'feature/deep/c']);
    fireEvent.click(row('dev'));
    expect(picked()).toEqual([]);
    fireEvent.click(row('deep'), { metaKey: true });
    expect(picked()).toEqual(['dev', 'deep', 'feature/deep/c']);
    expect(row('deep')).toHaveAttribute('aria-expanded', 'true');
  });

  it('the keyboard extends and toggles, and Delete asks for the plan', async () => {
    renderIt();
    fireEvent.click(row('dev'));
    const tree = local().getByRole('tree');
    fireEvent.keyDown(tree, { key: 'ArrowDown', shiftKey: true });
    fireEvent.keyDown(tree, { key: 'ArrowDown', shiftKey: true });
    expect(picked()).toEqual(['dev', 'feature', 'feature/a', 'feature/b', 'deep', 'feature/deep/c']);
    fireEvent.keyDown(tree, { key: 'ArrowUp', shiftKey: true });
    expect(picked()).toEqual(['dev', 'feature', 'feature/a', 'feature/b', 'deep', 'feature/deep/c']);
    expect(useSidebarPicks.getState().byTab.t.picks.local).toEqual(['refs/heads/dev', 'local:feature']);
    fireEvent.keyDown(tree, { key: 'ArrowDown' });
    fireEvent.keyDown(tree, { key: 'ArrowDown' });
    fireEvent.keyDown(tree, { key: ' ', ctrlKey: true });
    expect(useSidebarPicks.getState().byTab.t.picks.local).toEqual(['refs/heads/dev', 'local:feature', 'refs/heads/feature/b']);
    fireEvent.keyDown(tree, { key: ' ', ctrlKey: true });
    expect(useSidebarPicks.getState().byTab.t.picks.local).toEqual(['refs/heads/dev', 'local:feature']);
    await act(async () => { fireEvent.keyDown(tree, { key: 'Delete' }); });
    expect(branchDeletePlan).toHaveBeenCalledWith(4, '/r', ['dev', 'feature/a', 'feature/b', 'feature/deep/c'], []);
  });

  it('a picked row\'s menu is the selection\'s; a folder\'s ends with its bulk delete', () => {
    renderIt();
    fireEvent.contextMenu(row('feature'));
    expect(rowsOpen()?.slice(-2)).toEqual(['---', 'Delete 3 branches…']);
    act(() => useMenu.getState().close());
    fireEvent.click(row('dev'));
    fireEvent.click(row('feature/a'), { ctrlKey: true });
    fireEvent.contextMenu(row('feature/a'));
    expect(rowsOpen()).toEqual(['Delete 2 branches…']);
  });
});
