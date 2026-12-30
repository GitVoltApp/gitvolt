import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api/client';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useTabViews } from '../app/tabStores';
import { NameBoxField } from '../names/NameBox';
import { useNameBox } from '../names/store';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { useToast } from '../ui/toastStore';
import { createTagAt } from './create';

const ctx = { tabId: 't', repoId: 1, worktree: '/r' };
const ok = { outcome: null, journal: { undo: null, redo: null, undoBlocked: null, redoBlocked: null, banners: [], paused: null }, staging: { undo: null, redo: null, off: null }, wip: null };
const A = 'a'.repeat(40);
const row = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
const graph = { rows: [row(A)], labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, worktrees: [] } as unknown as GraphPayload;

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useTabViews.setState({ views: {} });
  useNameBox.setState({ box: null });
});

describe('Create tag here', () => {
  beforeEach(() => {
    const store = createRepoViewStore(1, '/r', graph, fakeServices());
    useTabViews.setState({ views: { t: { repo: 1, services: fakeServices(), store } as never } });
  });
  async function open(annotated: boolean, sha = A) {
    const done = createTagAt(ctx, sha, annotated);
    render(<NameBoxField />);
    await act(async () => { await done; });
    return screen.getByRole('textbox', { name: 'Tag name' });
  }
  const place = () => useNameBox.getState().box?.place;

  it('lightweight: Enter creates it and says so; an invalid name says why and Enter does nothing', async () => {
    const create = vi.spyOn(api, 'createTag').mockResolvedValue(ok as never);
    const input = await open(false);
    expect(place()).toEqual({ kind: 'row', rowId: A });
    fireEvent.change(input, { target: { value: 'a..b' } });
    expect(screen.getByRole('alert')).toHaveTextContent("A tag name can't contain ..");
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(create).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: 'v1' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(create).toHaveBeenCalledWith(1, '/r', { name: 'v1', target: A, message: null });
    expect(useToast.getState().message).toBe('Created tag v1');
    expect(useNameBox.getState().box).toBeNull();
  });
  it.each([['on its row', A, 'row'], ['in a box of its own', 'b'.repeat(40), 'float']])('annotated, %s: the name, then the message in the same box', async (_, sha, kind) => {
    const create = vi.spyOn(api, 'createTag').mockResolvedValue(ok as never);
    const input = await open(true, sha);
    expect(place()?.kind).toBe(kind);
    fireEvent.change(input, { target: { value: 'v2' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    const message = screen.getByRole('textbox', { name: 'Tag message' });
    expect(message).toHaveFocus();
    fireEvent.keyDown(message, { key: 'Enter' });
    expect(create).not.toHaveBeenCalled();
    fireEvent.change(message, { target: { value: 'Release two' } });
    fireEvent.keyDown(message, { key: 'Enter', shiftKey: true });
    expect(create).not.toHaveBeenCalled();
    // Enter on the name again goes back to the message, as it was.
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(message).toHaveValue('Release two');
    await act(async () => { fireEvent.keyDown(message, { key: 'Enter' }); });
    expect(create).toHaveBeenCalledWith(1, '/r', { name: 'v2', target: sha, message: 'Release two' });
    expect(useToast.getState().message).toBe('Created annotated tag v2');
  });
  it('Esc cancels, from either field', async () => {
    fireEvent.keyDown(await open(true), { key: 'Escape' });
    expect(useNameBox.getState().box).toBeNull();
    cleanup();
    const input = await open(true);
    fireEvent.change(input, { target: { value: 'v2' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.keyDown(screen.getByRole('textbox', { name: 'Tag message' }), { key: 'Escape' });
    expect(useNameBox.getState().box).toBeNull();
  });
});
