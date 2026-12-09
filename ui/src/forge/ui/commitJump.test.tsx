import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { create } from 'zustand';

// The tab's graph: what it has loaded, and its selection.
const graph = vi.hoisted(() => ({ selectCommitById: vi.fn((_id: string) => true), setFocus: vi.fn() }));
const view = create(() => ({ indexById: new Map<string, number>([['a1f3c9e00', 3]]), ...graph }));
graph.selectCommitById.mockImplementation((id) => view.getState().indexById.has(id));
// A branch preset hiding a commit: revealing it unfolds what hides it.
const reveal = vi.hoisted(() => ({ revealCommit: vi.fn(async (_tab: string, _sha: string) => true) }));
vi.mock('../../presets/reveal', () => reveal);
vi.mock('../../app/tabStores', () => ({ useTabView: () => ({ store: view }), tabStore: () => view }));
const history = vi.hoisted(() => ({ recordPlace: vi.fn() }));
vi.mock('../../nav/history', () => history);

const { useCommitJump } = await import('./commitJump');
const { useToast } = await import('../../ui/toastStore');

beforeEach(() => vi.clearAllMocks());

describe('useCommitJump', () => {
  it('selects a loaded commit in the graph (the focus goes there), recorded as a navigation place first', () => {
    const { result } = renderHook(() => useCommitJump('t'));
    result.current.open('a1f3c9e00');
    expect(history.recordPlace).toHaveBeenCalledWith('t', { kind: 'commit', sha: 'a1f3c9e00' });
    expect(graph.selectCommitById).toHaveBeenCalledWith('a1f3c9e00');
    expect(graph.setFocus).toHaveBeenCalledWith('graph');
    expect(history.recordPlace.mock.invocationCallOrder[0]).toBeLessThan(graph.selectCommitById.mock.invocationCallOrder[0]!);
  });

  it("reveals one the graph doesn't show (a preset hides its branch), says so when it can't, and follows the graph as it reloads", async () => {
    const { result } = renderHook(() => useCommitJump('t'));
    await act(async () => result.current.open('7be2d1000'));
    expect(reveal.revealCommit).toHaveBeenCalledWith('t', '7be2d1000');
    expect(graph.setFocus).toHaveBeenCalledWith('graph');
    expect(history.recordPlace).not.toHaveBeenCalled();
    reveal.revealCommit.mockResolvedValueOnce(false);
    await act(async () => result.current.open('7be2d1000'));
    expect(useToast.getState()).toMatchObject({ message: 'Not in the loaded history' });
    act(() => view.setState({ indexById: new Map([['7be2d1000', 0]]) }));
    reveal.revealCommit.mockClear();
    result.current.open('7be2d1000');
    expect(reveal.revealCommit).not.toHaveBeenCalled();
    expect(history.recordPlace).toHaveBeenCalledWith('t', { kind: 'commit', sha: '7be2d1000' });
  });
});
