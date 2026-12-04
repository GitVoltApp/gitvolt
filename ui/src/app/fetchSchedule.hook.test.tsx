import { act, render } from '@testing-library/react';
import { Activity } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const api = vi.hoisted(() => ({ fetch: vi.fn(), switchRemoteToSsh: vi.fn(), switchRemoteBack: vi.fn(), journalState: vi.fn() }));
vi.mock('../api/client', () => ({
  api,
  errorMessage: (e: unknown) => (e && typeof e === 'object' && 'message' in e ? String((e as { message: unknown }).message) : String(e)),
  onEvent: () => () => {},
}));
const platform = vi.hoisted(() => ({ isMinimized: vi.fn(async () => false), onFocusChanged: vi.fn(() => () => {}) }));
vi.mock('./platform', () => ({ platform }));

const { FIRST_FETCH_SETTLE_MS, SWITCH_SETTLE_MS, runFetch, useFetchScheduler } = await import('./fetchSchedule');
const { useRuntime } = await import('./runtime');
const { useAppState, DEFAULT_SETTINGS } = await import('./state');
const { useOps } = await import('./ops');
const { LONG_TOAST_MS, useToast } = await import('../ui/toastStore');
const { useQueue } = await import('../queue/store');

const repo = { id: 4, path: '/r', name: 'r', worktree: '/r' };
const rt = () => useRuntime.getState().tabs.t!;

beforeEach(() => {
  vi.clearAllMocks();
  useRuntime.setState({ tabs: {} });
  useRuntime.getState().patch('t', { repo, status: 'ready' });
  useOps.setState({ ops: {}, prompts: [], errors: [], unread: 0 });
  useToast.setState({ message: null, action: null });
  useQueue.setState({ byRepo: {} });
  useAppState.setState({ settings: { ...DEFAULT_SETTINGS, fetchIntervalSecs: 60 } });
});

describe('runFetch', () => {
  it('a done fetch records the time and clears an earlier skip', async () => {
    useRuntime.getState().patch('t', { fetchSkipped: 'x' });
    api.fetch.mockResolvedValue({ status: 'done', changed: true, server: { lines: 0, warning: null }, op: 1 });
    await runFetch('t', false);
    expect(api.fetch).toHaveBeenCalledWith(4, false);
    expect(rt().lastFetchAt).toBeGreaterThan(0);
    expect(rt().fetchSkipped).toBeNull();
  });

  it('Use SSH instead switches the remote and fetches again; a failure then offers Switch back to HTTPS', async () => {
    const origin = { remote: 'origin', url: 'git@gitlab.example.com:group/project.git' };
    const useSsh = { kind: 'Cancelled', message: 'Cancelled', commandId: null, stderr: null, detail: { kind: 'useSsh', remotes: [origin] } };
    api.switchRemoteToSsh.mockResolvedValue({ outcome: null, journal: {}, staging: {}, wip: null });
    api.fetch.mockRejectedValueOnce(useSsh).mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 0, warning: null }, op: 2 });
    await runFetch('t', false);
    expect(api.switchRemoteToSsh).toHaveBeenCalledWith(4, '/r', 'origin', origin.url);
    expect(api.fetch.mock.calls).toEqual([[4, false], [4, false]]);
    expect(useToast.getState().message).toBeNull();
    api.fetch.mockRejectedValueOnce(useSsh).mockRejectedValueOnce({ kind: 'AuthFailed', message: 'Permission denied (publickey).', commandId: null, stderr: null });
    await runFetch('t', false);
    expect(useToast.getState().message).toBe('Fetch failed after switching origin to SSH: Permission denied (publickey).');
    expect(useToast.getState().actions.map((a) => a.label)).toEqual(['Switch back to HTTPS', 'Details']);
  });

  it("a one-remote fetch clears or sets only that remote's error, and leaves the schedule's time and skip alone", async () => {
    const old = { reason: "couldn't reach the remote", at: 1 };
    useRuntime.getState().patch('t', { lastFetchAt: 5, fetchSkipped: 'x', remoteFetchErrors: { origin: old, alice: old } });
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 0, warning: null }, op: 1 });
    await runFetch('t', false, 'alice');
    expect(api.fetch).toHaveBeenCalledWith(4, false, 'alice');
    expect(rt().remoteFetchErrors).toEqual({ origin: old });
    expect(rt().lastFetchAt).toBe(5);
    expect(rt().fetchSkipped).toBe('x');
    api.fetch.mockRejectedValueOnce({ kind: 'Other', message: 'boom', detail: { kind: 'fetchFailed', remotes: [{ name: 'bob', reason: 'repository not found' }] } });
    await runFetch('t', false, 'bob');
    expect(rt().remoteFetchErrors).toEqual({ origin: old, bob: { reason: 'repository not found', at: expect.any(Number) } });
    expect(rt().lastFetchAt).toBe(5);
    api.fetch.mockRejectedValueOnce({ kind: 'AuthFailed', message: 'denied' });
    await runFetch('t', false, 'carol');
    expect(Object.keys(rt().remoteFetchErrors ?? {})).toEqual(['origin', 'bob', 'carol']);
    expect(rt().remoteFetchErrors?.carol?.reason).toBe('authentication failed');
  });

  it('a user fetch with server output links it; a background one toasts only a warning', async () => {
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 1, warning: null }, op: 4 });
    await runFetch('t', false);
    expect(useToast.getState().actions.map((a) => a.label)).toEqual(['Server output (1 line)']);
    useToast.getState().dismiss();
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 1, warning: null }, op: 5 });
    await runFetch('t', true);
    expect(useToast.getState().message).toBeNull();
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 1, warning: 'fatal: mirror out of sync' }, op: 6 });
    await runFetch('t', true);
    expect(useToast.getState().message).toBe('Background fetch of r: the server reported a problem');
  });

  it('a fetch that worked shows no toast, user-initiated or background', async () => {
    for (const [background, changed] of [[true, false], [false, false], [false, true]] as const) {
      api.fetch.mockResolvedValueOnce({ status: 'done', changed, server: { lines: 0, warning: null }, op: 1 });
      await runFetch('t', background);
      expect(useToast.getState().message).toBeNull();
    }
  });

  it("a user fetch's failure toast stays to be read and links to the activity log", async () => {
    vi.useFakeTimers();
    try {
      api.fetch.mockRejectedValueOnce({ kind: 'AuthFailed', message: 'git@h: Permission denied (publickey).' });
      await runFetch('t', false);
      const s = useToast.getState();
      expect(s.message).toBe('Fetch failed: Authentication failed (git@h: Permission denied (publickey).)');
      expect(s.action?.label).toBe('Activity log');
      // A quick retry that works doesn't hide the failure still on screen.
      api.fetch.mockResolvedValueOnce({ status: 'done', changed: false, server: { lines: 0, warning: null }, op: 1 });
      await runFetch('t', false);
      expect(useToast.getState().message).toBe('Fetch failed: Authentication failed (git@h: Permission denied (publickey).)');
      vi.advanceTimersByTime(5000);
      expect(useToast.getState().message).not.toBeNull();
      vi.advanceTimersByTime(LONG_TOAST_MS);
      expect(useToast.getState().message).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a background fetch skipped for credentials shows as skipped, and never prompts or toasts', async () => {
    api.fetch.mockResolvedValue({ status: 'skipped', reason: 'authRequired' });
    await runFetch('t', true);
    expect(api.fetch).toHaveBeenCalledWith(4, true);
    expect(rt().fetchSkipped).toBe('Fetch skipped: authentication required');
    expect(useToast.getState().message).toBeNull();
    expect(useOps.getState().prompts).toEqual([]);
  });

  it('background errors go to the bell, user errors to a toast; a cancel is quiet', async () => {
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: false, server: { lines: 0, warning: null }, op: 1 });
    await runFetch('t', true);
    api.fetch.mockRejectedValueOnce({ kind: 'Other', message: 'boom' });
    await runFetch('t', true);
    expect(useOps.getState().errors[0].message).toBe('Fetch failed (r): boom');
    expect(useToast.getState().message).toBeNull();
    api.fetch.mockRejectedValueOnce({ kind: 'AuthFailed', message: 'remote: authentication required' });
    await runFetch('t', false);
    expect(useToast.getState().message).toBe('Fetch failed: Authentication failed (remote: authentication required)');
    useToast.setState({ message: null, action: null });
    api.fetch.mockRejectedValueOnce({ kind: 'Cancelled', message: 'Cancelled' });
    await runFetch('t', false);
    expect(useToast.getState().message).toBeNull();
    expect(useOps.getState().errors).toHaveLength(1);
  });

  it('a user fetch while one runs says so; a background one stays quiet', async () => {
    api.fetch.mockResolvedValue({ status: 'skipped', reason: 'busy' });
    await runFetch('t', true);
    expect(useToast.getState().message).toBeNull();
    await runFetch('t', false);
    expect(useToast.getState().message).toBe('A fetch is already running');
  });

  it('a user fetch that finds a background one running waits on it: the button shows it', async () => {
    useOps.getState().apply({ type: 'opStarted', op: 7, kind: 'fetch', repo: 4, label: 'r', interactive: false });
    expect(useOps.getState().ops[7].shown).toBe(false);
    api.fetch.mockResolvedValue({ status: 'skipped', reason: 'busy' });
    await runFetch('t', false);
    expect(useOps.getState().ops[7].shown).toBe(true);
    expect(useToast.getState().message).toBeNull();
  });

  it('an outage reaches the bell once, not on every background tick', async () => {
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: false, server: { lines: 0, warning: null }, op: 1 });
    await runFetch('t', true);
    for (let i = 0; i < 3; i++) {
      api.fetch.mockRejectedValueOnce({ kind: 'Other', message: 'Could not resolve host: h' });
      await runFetch('t', true);
    }
    expect(useOps.getState().errors.map((e) => e.message)).toEqual(['Fetch failed (r): Could not resolve host: h']);
    expect(useOps.getState().unread).toBe(1);
    // Back, then down again: that's news.
    api.fetch.mockResolvedValueOnce({ status: 'done', changed: true, server: { lines: 0, warning: null }, op: 1 });
    await runFetch('t', true);
    api.fetch.mockRejectedValueOnce({ kind: 'Other', message: 'boom' });
    await runFetch('t', true);
    expect(useOps.getState().errors).toHaveLength(2);
    // A user's fetch always says how it went.
    api.fetch.mockRejectedValueOnce({ kind: 'Other', message: 'boom' });
    await runFetch('t', false);
    expect(useToast.getState().message).toBe('Fetch failed: boom');
  });
});

function Scheduled({ repoId }: { repoId?: number }) {
  useFetchScheduler('t', repoId);
  return null;
}

describe('useFetchScheduler', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    api.fetch.mockResolvedValue({ status: 'done', changed: false, server: { lines: 0, warning: null }, op: 1 });
  });
  afterEach(() => vi.useRealTimers());

  it('runs only while its tab is visible: a hidden <Activity> has no timer', async () => {
    const { rerender } = render(<Activity mode="visible"><Scheduled repoId={4} /></Activity>);
    await act(() => vi.advanceTimersByTimeAsync(FIRST_FETCH_SETTLE_MS));
    expect(api.fetch).toHaveBeenCalledTimes(1);
    expect(api.fetch).toHaveBeenLastCalledWith(4, true);
    expect(platform.onFocusChanged).toHaveBeenCalledTimes(1);
    rerender(<Activity mode="hidden"><Scheduled repoId={4} /></Activity>);
    await act(() => vi.advanceTimersByTimeAsync(10 * 60_000));
    expect(api.fetch).toHaveBeenCalledTimes(1);
    expect(platform.isMinimized).toHaveBeenCalledTimes(1);
    // Shown again: the last fetch is 10 minutes old, so one fetch once it has stayed shown, then the timer runs.
    rerender(<Activity mode="visible"><Scheduled repoId={4} /></Activity>);
    await act(() => vi.advanceTimersByTimeAsync(SWITCH_SETTLE_MS - 1));
    expect(api.fetch).toHaveBeenCalledTimes(1);
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(api.fetch).toHaveBeenCalledTimes(2);
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(api.fetch).toHaveBeenCalledTimes(3);
  });

  it("a just-opened tab's first fetch waits for its first graph, then a few seconds", async () => {
    useRuntime.getState().patch('t', { status: 'loading' });
    render(<Scheduled repoId={4} />);
    await act(() => vi.advanceTimersByTimeAsync(30_000));
    expect(api.fetch).not.toHaveBeenCalled();
    act(() => useRuntime.getState().patch('t', { status: 'ready' }));
    await act(() => vi.advanceTimersByTimeAsync(FIRST_FETCH_SETTLE_MS - 1));
    expect(api.fetch).not.toHaveBeenCalled();
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(api.fetch).toHaveBeenCalledTimes(1);
  });

  it("a background fetch a user's op cancelled runs again once the repo's queue is idle", async () => {
    api.fetch.mockResolvedValueOnce({ status: 'skipped', reason: 'busy' });
    render(<Scheduled repoId={4} />);
    await act(() => vi.advanceTimersByTimeAsync(FIRST_FETCH_SETTLE_MS));
    expect(api.fetch).toHaveBeenCalledTimes(1);
    const item = { id: 1, label: 'rebase main onto feature/x', kind: 'rebase' as const, op: 9 };
    act(() => useQueue.getState().set(4, { running: item, queued: [], stopped: null }));
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(api.fetch).toHaveBeenCalledTimes(1);
    act(() => useQueue.getState().set(4, { running: null, queued: [], stopped: null }));
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(api.fetch).toHaveBeenCalledTimes(2);
    expect(api.fetch).toHaveBeenLastCalledWith(4, true);
    // Another repo's queue going idle, or this one's with nothing owed: nothing.
    act(() => useQueue.getState().set(5, { running: item, queued: [], stopped: null }));
    act(() => useQueue.getState().set(5, { running: null, queued: [], stopped: null }));
    act(() => useQueue.getState().set(4, { running: item, queued: [], stopped: null }));
    act(() => useQueue.getState().set(4, { running: null, queued: [], stopped: null }));
    await act(() => vi.advanceTimersByTimeAsync(0));
    expect(api.fetch).toHaveBeenCalledTimes(2);
  });

  it('does nothing without a repo, or with the interval off', async () => {
    const { rerender } = render(<Scheduled />);
    await act(() => vi.advanceTimersByTimeAsync(120_000));
    expect(api.fetch).not.toHaveBeenCalled();
    act(() => useAppState.setState({ settings: { ...DEFAULT_SETTINGS, fetchIntervalSecs: 0 } }));
    rerender(<Scheduled repoId={4} />);
    await act(() => vi.advanceTimersByTimeAsync(120_000));
    expect(api.fetch).not.toHaveBeenCalled();
  });
});
