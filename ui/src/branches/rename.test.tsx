import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api/client';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useRuntime } from '../app/runtime';
import { useTabViews } from '../app/tabStores';
import { NameBoxField } from '../names/NameBox';
import { useNameBox } from '../names/store';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { registerSidebarRows } from '../sidebar/sidebarNav';
import { renameBranch } from './rename';

const ctx = { tabId: 't', repoId: 1, worktree: '/r' };
const ok = { outcome: null, journal: { undo: null, redo: null, undoBlocked: null, redoBlocked: null, banners: [], paused: null }, staging: { undo: null, redo: null, off: null }, wip: null };
const [A, B] = ['a'.repeat(40), 'b'.repeat(40)];
const row = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
const graph = { rows: [row(A)], labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, worktrees: [] } as unknown as GraphPayload;
const FULL = 'refs/heads/feature/lights';
const place = () => useNameBox.getState().box?.place;
let off = () => {};

beforeEach(() => {
  useTabViews.setState({ views: { t: { repo: 1, services: fakeServices(), store: createRepoViewStore(1, '/r', graph, fakeServices()) } as never } });
  useRuntime.setState({ tabs: { t: { sidebar: { locals: [{ name: 'feature/lights', target: A }, { name: 'dev', target: A }] } } as never } });
  off = registerSidebarRows('t', (full, key) => key ?? full);
});
afterEach(() => {
  off();
  cleanup();
  vi.restoreAllMocks();
  useNameBox.setState({ box: null });
  useTabViews.setState({ views: {} });
  useRuntime.setState({ tabs: {} });
});

async function rename(sideKey?: string, oid = A) {
  const done = renameBranch(ctx, 'feature/lights', oid, sideKey);
  render(<NameBoxField />);
  await act(async () => { await done; });
  return screen.getByRole<HTMLInputElement>('textbox', { name: 'New name' });
}

describe('Rename', () => {
  it('is where it was asked, else where the branch shows, else a box of its own', async () => {
    await rename(`gitflow:${FULL}`);
    expect(place()).toEqual({ kind: 'side', key: `gitflow:${FULL}` });
    cleanup();
    await rename();
    expect(place()).toEqual({ kind: 'row', rowId: A });
    cleanup();
    await rename(undefined, B);
    expect(place()).toEqual({ kind: 'side', key: FULL });
    cleanup();
    off();
    await rename(FULL);
    expect(place()).toEqual({ kind: 'row', rowId: A });
    cleanup();
    await rename(undefined, B);
    expect(place()?.kind).toBe('float');
    expect(useNameBox.getState().box?.spec.title).toBe('Rename feature/lights');
  });
  it('has the whole name, folders too; a taken one says so; Enter renames where the branch is now', async () => {
    const send = vi.spyOn(api, 'renameBranch').mockResolvedValue(ok as never);
    const input = await rename(FULL);
    expect(input).toHaveValue('feature/lights');
    fireEvent.change(input, { target: { value: 'dev' } });
    expect(screen.getByRole('alert')).toHaveTextContent('A branch named dev already exists');
    act(() => useRuntime.setState({ tabs: { t: { sidebar: { locals: [{ name: 'feature/lights', target: B }] } } as never } }));
    expect(screen.queryByRole('alert')).toBeNull();
    fireEvent.change(input, { target: { value: 'feature/lamps' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(send).toHaveBeenCalledWith(1, '/r', 'feature/lights', 'feature/lamps', { head: null, refs: { [FULL]: B, 'refs/heads/feature/lamps': null } });
    expect(useNameBox.getState().box).toBeNull();
  });
  it('a write that fails stays in the box', async () => {
    vi.spyOn(api, 'renameBranch').mockRejectedValue({ kind: 'InvalidInput', message: 'A branch named x already exists', commandId: null, stderr: null });
    const input = await rename(FULL);
    fireEvent.change(input, { target: { value: 'x' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(screen.getByRole('alert')).toHaveTextContent('A branch named x already exists');
    expect(input).toHaveValue('x');
  });
});
