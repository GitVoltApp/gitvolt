import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CommitPipeline } from '../api/gen/CommitPipeline';
import type { CommitPipelines } from '../api/gen/CommitPipelines';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RefLabel } from '../api/gen/RefLabel';

const api = vi.hoisted(() => ({ forgeCommitPipelines: vi.fn(), openUrl: vi.fn(async () => null) }));
vi.mock('../api/client', async (orig) => ({ ...(await orig<object>()), api }));
vi.mock('../avatars/Avatar', () => ({ Avatar: () => null }));

import { RepoContext } from '../app/repoContext';
import { useRuntime } from '../app/runtime';
import { DEFAULT_SETTINGS, useAppState } from '../app/state';
import { useForge, patchForge } from '../forge/mrStore';
import { projectOf } from '../forge/testMrs';
import { PIPELINE_SETTLE_MS } from '../forge/usePipelineColumn';
import { useMenu } from '../menu/menuStore';
import { PIPELINE_W, useColumnPrefs } from './columns';
import { GraphView } from './GraphView';

beforeAll(() => {
  HTMLCanvasElement.prototype.getContext = (() => null) as never;
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, value: 1200 });
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 600 });
});

const id = (i: number) => String(i).padStart(40, '0');
const row = (i: number) => ({ id: id(i), kind: 'commit' as const, lane: 0, color: 0, segments: [], summary: `c${i}`, bodyFirstLine: '', authorName: 'Ada Lovelace', authorEmail: 'ada@example.com', authorTime: 0, committerTime: 0, parents: [id(i + 1)], mrRefs: [], wip: null });
const label = (r: number, name: string, over: Partial<RefLabel>): RefLabel => ({ row: r, name, local: null, remotes: [], tag: false, isHead: false, worktree: null, checkedOut: null, ...over });
const remote = (name: string) => ({ remotes: [{ remote: 'origin', fullName: `refs/remotes/origin/${name}` }] as never });
// An unpushed branch (rows 0 and 1), main pushed to origin at 2, a tag at 5.
const graph: GraphPayload = {
  rows: Array.from({ length: 12 }, (_, i) => row(i)),
  labels: [label(0, 'topic', { local: 'refs/heads/topic', isHead: true }), label(2, 'main', { local: 'refs/heads/main', ...remote('main') }), label(5, 'v1', { tag: true })],
  maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/topic', target: id(0), detached: false, unborn: false }, truncated: false, worktrees: [],
};
const passed: CommitPipeline = { status: 'success', webUrl: 'https://gitlab.example.com/group/project/-/pipelines/7', name: 'Nightly', source: 'schedule', at: null, checks: null };
const answer = (pipelines: Record<string, CommitPipeline>, error: string | null = null): CommitPipelines => ({ pipelines, error, rateLimit: null });

const cells = () => [...document.querySelectorAll<HTMLElement>('.graph-row [data-col="pipeline"]')];
const show = () => render(<RepoContext.Provider value={{ tabId: 't', repoId: 4, path: '/r', worktree: '/r', info: null }}><GraphView graph={graph} repoId="/r" /></RepoContext.Provider>);
const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(PIPELINE_SETTLE_MS); });
const set = (pipelineColumn: 'off' | 'branchTips' | 'all') => act(() => useAppState.setState((s) => ({ settings: { ...s.settings, pipelineColumn } })));

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  api.forgeCommitPipelines.mockResolvedValue(answer({ [id(2)]: passed }));
  useColumnPrefs.getState().reset();
  useAppState.setState({ settings: { ...DEFAULT_SETTINGS } });
  useRuntime.setState({ tabs: { t: { status: 'ready', repo: { id: 4 } } as never } });
  useForge.setState({ byTab: {} });
  patchForge('t', { kind: 'gitlab', remote: 'origin', project: projectOf(), mapped: ['origin'], updatedAt: 1 });
});
afterEach(() => { act(() => useMenu.getState().close()); vi.useRealTimers(); });

describe('the Pipeline status column', () => {
  it("asks about the pushed branch tips on screen once they've settled, and shows the answer in place", async () => {
    show();
    expect(api.forgeCommitPipelines).not.toHaveBeenCalled();
    const widths = () => [...document.querySelectorAll<HTMLElement>('.graph-row')[2].children].map((c) => (c as HTMLElement).style.width);
    const before = widths();
    expect(cells()[2]).toBeEmptyDOMElement();
    await settle();
    expect(api.forgeCommitPipelines.mock.calls).toEqual([[4, [id(2)], 'due']]);
    expect(widths()).toEqual(before);
    expect(cells()[2].style.width).toBe(`${PIPELINE_W}px`);
    const mark = screen.getByRole('link', { name: 'Pipeline passed · Nightly · schedule' });
    expect(cells()[2]).toContainElement(mark);
    expect(cells().filter((c) => c.childElementCount > 0)).toHaveLength(1);
    // A click opens it; the row isn't selected. With Ctrl held too.
    fireEvent.mouseDown(mark);
    fireEvent.click(mark, { ctrlKey: true });
    expect(api.openUrl).toHaveBeenCalledWith(passed.webUrl);
    expect(screen.getAllByRole('row')[2]).toHaveAttribute('aria-selected', 'false');
    await settle();
    expect(api.forgeCommitPipelines).toHaveBeenCalledTimes(1);
  });

  it('every visible commit: what no remote has is never asked about; Forgejo takes the tips alone', async () => {
    set('all');
    show();
    await settle();
    expect(api.forgeCommitPipelines.mock.calls[0][1]).toEqual(Array.from({ length: 10 }, (_, i) => id(i + 2)));
    act(() => patchForge('t', { kind: 'forgejo' }));
    await settle();
    expect(api.forgeCommitPipelines.mock.calls.at(-1)![1]).toEqual([id(2)]);
  });

  it('off, hidden or without a forge project there is no column and nothing is asked', async () => {
    set('off');
    show();
    await settle();
    expect(cells()).toHaveLength(0);
    set('branchTips');
    act(() => useColumnPrefs.getState().toggleHidden('pipeline'));
    await settle();
    expect(cells()).toHaveLength(0);
    act(() => { useColumnPrefs.getState().toggleHidden('pipeline'); patchForge('t', { project: null }); });
    await settle();
    expect(cells()).toHaveLength(0);
    expect(api.forgeCommitPipelines).not.toHaveBeenCalled();
  });

  it('a failed ask keeps what is shown; an answer without a pipeline clears it', async () => {
    const { askPipelines } = await import('../forge/pipelines');
    show();
    await settle();
    api.forgeCommitPipelines.mockResolvedValueOnce(answer({}, 'offline'));
    await act(async () => { await askPipelines('t', 'running'); });
    expect(cells()[2].childElementCount).toBe(1);
    api.forgeCommitPipelines.mockResolvedValueOnce(answer({}));
    await act(async () => { await askPipelines('t', 'running'); });
    expect(cells()[2]).toBeEmptyDOMElement();
  });

  it("the header's menu chooses the commits, and shows a hidden column", async () => {
    show();
    const open = () => {
      fireEvent.contextMenu(document.querySelector('.graph-header')!);
      return useMenu.getState().rows!.flatMap((r) => (r.kind === 'action' ? [r] : []));
    };
    act(() => useColumnPrefs.getState().toggleHidden('pipeline'));
    let rows = open();
    expect(rows.map((r) => r.label)).toContain('Show Pipeline status');
    act(() => { void rows.find((r) => r.label === 'Pipeline status of all visible commits')!.run(); });
    expect(useAppState.getState().settings.pipelineColumn).toBe('all');
    expect(useColumnPrefs.getState().hidden.has('pipeline')).toBe(false);
    rows = open();
    act(() => { void rows.find((r) => r.label === 'No pipeline status')!.run(); });
    expect(open().map((r) => r.label)).not.toContain('Hide Pipeline status');
    act(() => patchForge('t', { kind: null, project: null }));
    expect(open().some((r) => /pipeline/i.test(r.label ?? ''))).toBe(false);
  });
});
