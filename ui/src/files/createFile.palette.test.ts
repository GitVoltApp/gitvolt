// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useRuntime } from '../app/runtime';
import { useTabViews } from '../app/tabStores';
import { DEFAULT_WIP_PANEL, saveWipPanel } from '../details/wipPanelPrefs';
import { useWorkingCopy } from '../diff/workingCopy';
import { useNameBox } from '../names/store';
import { filesKey } from '../repo/services';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { closeCreateFileInput, createFileFromPalette, useCreateFileInput } from './createFile';

const A = 'a'.repeat(40);
const row = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
const wip: RowPayload = { ...row('wip:/r'), kind: 'wip', parents: [A], wip: { worktreePath: '/r', worktreeName: null, modified: 1, added: 0, deleted: 0, renamed: 0, conflicted: 0 } };
const graph = (rows: RowPayload[]) => ({ rows, labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, openWorktree: '/r', worktrees: [{ path: '/r', isMain: true }] }) as unknown as GraphPayload;

function open(rows: RowPayload[]) {
  const store = createRepoViewStore(1, '/r', graph(rows), fakeServices());
  useTabViews.setState({ views: { t: { repo: 1, services: fakeServices(), store } as never } });
  store.getState().selectCommitById(A);
  return store;
}
const placed = () => [useCreateFileInput.getState().open?.listKey ?? null, useNameBox.getState().box?.place.kind ?? null];
const UNSTAGED = `${filesKey({ kind: 'wip', worktree: '/r', staged: false })}|Unstaged`;

describe('Create file… from the palette', () => {
  beforeEach(() => useRuntime.setState({ tabs: { t: { repo: { id: 1 }, worktree: '/r' } as never } }));
  afterEach(() => {
    closeCreateFileInput();
    useNameBox.setState({ box: null });
    useWorkingCopy.setState({ copies: {} });
    useTabViews.setState({ views: {} });
    useRuntime.setState({ tabs: {} });
    saveWipPanel(DEFAULT_WIP_PANEL);
  });

  it('is on the Unstaged list, its WIP row selected first', () => {
    const store = open([wip, row(A)]);
    createFileFromPalette(store);
    expect(placed()).toEqual([UNSTAGED, null]);
    expect(store.getState().selection).toMatchObject({ kind: 'wip', index: 0 });
  });
  it('is in a panel with nothing changed, the section folded, or edits to lose; never both', () => {
    createFileFromPalette(open([row(A)]));
    expect(placed()).toEqual([null, 'float']);
    const store = open([wip, row(A)]);
    createFileFromPalette(store);
    expect(placed()).toEqual([UNSTAGED, null]);
    saveWipPanel({ ...DEFAULT_WIP_PANEL, collapsed: { ...DEFAULT_WIP_PANEL.collapsed, unstaged: true } });
    createFileFromPalette(store);
    expect(placed()).toEqual([null, 'float']);
    saveWipPanel(DEFAULT_WIP_PANEL);
    store.getState().selectCommitById(A);
    useWorkingCopy.setState({ copies: { t: { dirty: true } as never } });
    createFileFromPalette(store);
    expect(placed()).toEqual([null, 'float']);
    expect(store.getState().selection.kind).toBe('commit');
  });
});
