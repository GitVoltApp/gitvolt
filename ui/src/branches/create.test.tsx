import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api/client';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useRuntime } from '../app/runtime';
import { useTabViews } from '../app/tabStores';
import { useColumnPrefs } from '../graph/columns';
import { NameBoxField } from '../names/NameBox';
import { useNameBox } from '../names/store';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { createBranchAt } from './create';

const ctx = { tabId: 't', repoId: 1, worktree: '/r' };
const ok = { outcome: null, journal: { undo: null, redo: null, undoBlocked: null, redoBlocked: null, banners: [] }, staging: { undo: null, redo: null, off: null }, wip: null };
const A = 'a'.repeat(40);
const row = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
const graph: GraphPayload = { rows: [row(A)], labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, worktrees: [] } as unknown as GraphPayload;

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useTabViews.setState({ views: {} });
  useNameBox.setState({ box: null });
  useColumnPrefs.setState({ hidden: new Set() });
});

const box = () => useNameBox.getState().box;
const place = () => box()?.place;
const settle = () => act(async () => { await new Promise((r) => requestAnimationFrame(() => r(null))); });

describe('Create branch', () => {
  let store: ReturnType<typeof createRepoViewStore>;
  beforeEach(() => {
    store = createRepoViewStore(1, '/r', graph, fakeServices());
    useTabViews.setState({ views: { t: { repo: 1, services: fakeServices(), store } as never } });
  });
  /** Starts the create, renders its box (as the graph's row would), and waits it out. */
  async function open(start = { sha: A, ref: null as string | null }) {
    const done = createBranchAt(ctx, start);
    render(<NameBoxField />);
    await act(async () => { await done; });
    return screen.getByRole('textbox', { name: 'Branch name' });
  }

  it('is on the commit\'s row, selected; Enter creates and checks out, the box there until it\'s done', async () => {
    let answer!: (v: unknown) => void;
    const create = vi.spyOn(api, 'createBranch').mockImplementation(() => new Promise((r) => { answer = r as never; }));
    const input = await open();
    expect(place()).toEqual({ kind: 'row', rowId: A });
    expect(store.getState().selection).toMatchObject({ kind: 'commit', index: 0 });
    expect(input).toHaveAttribute('placeholder', 'enter branch name');
    fireEvent.change(input, { target: { value: 'topic' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(create).toHaveBeenCalledWith(1, '/r', expect.objectContaining({ name: 'topic', checkout: true, start: A, expect: { head: null, refs: { 'refs/heads/topic': null } } }), false);
    expect(input).toHaveAttribute('aria-busy', 'true');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(create).toHaveBeenCalledTimes(1);
    await act(async () => answer(ok));
    expect(box()).toBeNull();
  });
  it('Ctrl+Enter creates without checking out', async () => {
    const create = vi.spyOn(api, 'createBranch').mockResolvedValue(ok as never);
    const input = await open();
    fireEvent.change(input, { target: { value: 'topic' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true }); });
    expect(create).toHaveBeenCalledWith(1, '/r', expect.objectContaining({ name: 'topic', checkout: false }), false);
  });
  it('an invalid or taken name shows its reason and Enter does nothing; Esc cancels', async () => {
    useRuntime.setState({ tabs: { t: { sidebar: { locals: [{ name: 'main' }] } } as never } });
    const create = vi.spyOn(api, 'createBranch');
    const input = await open();
    fireEvent.change(input, { target: { value: 'main' } });
    expect(screen.getByRole('alert')).toHaveTextContent('A branch named main already exists');
    fireEvent.change(input, { target: { value: 'a..b' } });
    expect(screen.getByRole('alert')).toHaveTextContent("A branch name can't contain ..");
    expect(input).toHaveAttribute('aria-invalid', 'true');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(create).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(box()).toBeNull();
    useRuntime.setState({ tabs: {} });
  });
  it('waits for a row that renders a few frames late (a loaded machine)', async () => {
    // Frames and the clock are faked, so a loaded test machine can't spend the wait's budget.
    vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'performance'] });
    try {
      const done = createBranchAt(ctx, { sha: A, ref: null });
      for (let i = 0; i < 4; i++) await act(async () => { vi.advanceTimersToNextFrame(); });
      render(<NameBoxField />);
      await act(async () => { vi.advanceTimersToNextFrame(); await done; });
      expect(place()).toEqual({ kind: 'row', rowId: A });
    } finally {
      vi.useRealTimers();
    }
  });
  it('keepSelection: the WIP it was started from comes back once the box closes', async () => {
    const wip: RowPayload = { ...row('wip:/r'), kind: 'wip', parents: [A], wip: { worktreePath: '/r', worktreeName: null, modified: 1, added: 0, deleted: 0, renamed: 0, conflicted: 0 } };
    store.getState().setGraph({ ...graph, rows: [wip, row(A)] });
    store.getState().selectCommitById('wip:/r');
    const selected = () => { const s = store.getState().selection; return s.kind === 'wip' || s.kind === 'commit' ? `${s.kind}:${s.index}` : s.kind; };
    expect(selected()).toBe('wip:0');
    const create = vi.spyOn(api, 'createBranch').mockResolvedValue(ok as never);
    const start = async () => {
      const done = createBranchAt(ctx, { sha: A, ref: 'refs/heads/main' }, { keepSelection: true });
      expect(selected()).toBe('commit:1');
      render(<NameBoxField />);
      await act(async () => { await done; });
      return screen.getByRole('textbox', { name: 'Branch name' });
    };
    fireEvent.keyDown(await start(), { key: 'Escape' });
    expect(selected()).toBe('wip:0');
    cleanup();
    const input = await start();
    fireEvent.change(input, { target: { value: 'topic' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(create).toHaveBeenCalledWith(1, '/r', expect.objectContaining({ name: 'topic', start: A, startRef: 'refs/heads/main', checkout: true }), false);
    expect(selected()).toBe('wip:0');
  });
  it('with no row for it, it\'s a box of its own that says where the branch starts', async () => {
    const create = vi.spyOn(api, 'createBranch').mockResolvedValue(ok as never);
    // Not loaded.
    const input = await open({ sha: 'b'.repeat(40), ref: 'refs/remotes/origin/x' });
    expect(place()).toEqual({ kind: 'float', from: { el: null, rect: null } });
    expect(box()!.spec.title).toBe('Create a branch from origin/x');
    fireEvent.change(input, { target: { value: 'other' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(create).toHaveBeenLastCalledWith(1, '/r', expect.objectContaining({ startRef: 'refs/remotes/origin/x', checkout: true }), false);
    // Branch / Tag hidden.
    useColumnPrefs.setState({ hidden: new Set(['labels']) });
    await createBranchAt(ctx, { sha: A, ref: null });
    expect(place()?.kind).toBe('float');
    expect(box()!.spec.title).toBe('Create a branch at aaaaaaa');
    useColumnPrefs.setState({ hidden: new Set() });
    // The row never renders.
    cleanup();
    await createBranchAt(ctx, { sha: A, ref: null });
    expect(place()?.kind).toBe('float');
    await settle();
  });
});
