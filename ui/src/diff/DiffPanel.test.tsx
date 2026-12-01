import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiffContentsPayload } from '../api/gen/DiffContentsPayload';
import type { FileChange } from '../api/gen/FileChange';
import { Loader } from '../data/loader';
import { Lru } from '../data/lru';
import { contentKey, isMutableKey } from '../repo/services';
import { contentsRequest, createRepoViewStore, fileViewTarget, RepoViewContext, targetFor, type DiffTarget } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { graph, spec, blob, sized, contents, change, text, renderPanel, button, hexSide } from './DiffPanelTesting';
import { DiffHeader, DiffPanel } from './DiffPanel';
import { DEFAULT_DIFF_PREFS, useDiffPrefs } from './diffPrefs';
import { useWorkingCopy } from './workingCopy';
import '../app/coreActions';
import { useRuntime } from '../app/runtime';
import { EMPTY_PROFILE, useAppState } from '../app/state';
import { useTabViews } from '../app/tabStores';
import { BUSY_DELAY_MS as BUSY_DELAY } from '../util/lateFlag';

const host = vi.hoisted(() => {
  // A binary's hex view (hex.tsx's HexView): what it was asked to show.
  const hexShow = vi.fn((_req: { path: string; file: boolean; old: unknown; new: unknown }) => {});
  return {
  hexShow, hexView: vi.fn((_el: HTMLElement) => ({ show: hexShow, dispose: vi.fn() })),
  attachDiff: vi.fn(), detachDiff: vi.fn(), showDiff: vi.fn(async (_req: { path: string }) => {}), setDiffPrefs: vi.fn(), goToChange: vi.fn(),
  attachFile: vi.fn(), detachFile: vi.fn(), showFile: vi.fn(async () => {}), setFileWordWrap: vi.fn(), focus: vi.fn(), setModifiedEditable: vi.fn(), onModifiedEdit: vi.fn(), modifiedText: vi.fn(() => null), setFileEditable: vi.fn(), onFileEdit: vi.fn(), fileText: vi.fn(() => null), keepViewOnNextShow: vi.fn(), fileScrollTop: vi.fn(() => null), setFileScrollTop: vi.fn(), leaveDiff: vi.fn(), keepDiff: vi.fn((_el: HTMLElement, _next: unknown) => false), keepFile: vi.fn((_el: HTMLElement, _next: unknown) => false),
  setContextMenuHandler: vi.fn(), layout: vi.fn(),
  };
});
vi.mock('./monaco/load', () => ({ loadMonacoHost: async () => host }));
// The header's "Open in…" loads the openers: none here, and no socket to a harness
// (DiffPanel.openIn.test.tsx covers the button).
// A binary's hex dumps (hex.tsx): `hexSide` (DiffPanelTesting.tsx).
const hexDump = vi.hoisted(() => vi.fn());
vi.mock('../api/client', async (actual) => ({ ...(await actual<typeof import('../api/client')>()), api: { listOpeners: async () => [], openIn: async () => null, hexDump } }));

describe('DiffPanel', () => {
  beforeEach(() => {
    localStorage.clear();
    useDiffPrefs.setState({ prefs: DEFAULT_DIFF_PREFS });
    hexDump.mockImplementation(async (_repo: number, r: { path: string; old: { kind: string }; new: { kind: string } }) => ({ old: hexSide(r.old, 'old'), new: hexSide(r.new, 'new'), cap: 262144 }));
  });
  afterEach(() => vi.clearAllMocks());

  it('shows the path breadcrumb, the encoding and the text diff, and × closes it', async () => {
    const target = targetFor(change('src/app.php'), spec);
    const { store } = renderPanel(target, async () => contents(blob('<?php 1\n'), blob('<?php 2\n')));
    const region = screen.getByRole('region', { name: 'Diff' });
    expect(screen.getByTestId('diff-path')).toHaveTextContent('src/app.php');
    expect(screen.getByTestId('diff-path').querySelector('strong')).toHaveTextContent(/^app\.php$/);
    expect(await screen.findByTestId('diff-encoding')).toHaveTextContent('UTF-8');
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'src/app.php', original: '<?php 1\n', modified: '<?php 2\n', language: 'php' })));
    expect(region).toContainElement(screen.getByTestId('text-diff'));
    fireEvent.click(button('Close diff'));
    expect(store.getState().diff).toBeNull();
    expect(store.getState().focus).toBe('graph');
  });

  it("a target's line (a note's file:line) goes to the editor's show, again on each open, even of the same file", async () => {
    const line = { side: 'modified', line: 92 } as const;
    const { store } = renderPanel({ ...targetFor(change('src/app.php'), spec), line }, text);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'src/app.php', line })));
    const shows = host.showDiff.mock.calls.length;
    act(() => store.getState().openFile({ ...targetFor(change('src/app.php'), spec), line: { side: 'original', line: 7 } }));
    await waitFor(() => expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ line: { side: 'original', line: 7 } })));
    expect(host.showDiff).toHaveBeenCalledTimes(shows + 1);
  });

  it.each([
    ['A', 'Added'],
    ['M', 'Modified'],
    ['D', 'Deleted'],
    ['R', 'Renamed'],
    ['U', 'Unmerged'],
    ['X', 'Unknown'],
  ])('shows the %s change-kind icon at the top left, labelled %s (F21)', async (status, label) => {
    const target = targetFor(change('src/app.php', status), spec);
    renderPanel(target, text);
    const path = await screen.findByTestId('diff-path');
    const icon = path.previousElementSibling;
    expect(icon).toHaveAttribute('aria-label', label);
  });

  it('an unchanged file in File View shows a spacer, not an icon, so the path lines up', async () => {
    renderPanel(fileViewTarget('a.txt', spec.id, spec), async () => contents(null, blob('a\n')));
    const path = await screen.findByTestId('diff-path');
    const spacer = path.previousElementSibling;
    expect(spacer).toHaveClass('status-spacer');
    expect(spacer).toHaveAttribute('aria-hidden', 'true');
  });

  it('moving between prefetched files keeps the editor attached (no loading frame in between)', async () => {
    const a = targetFor(change('a.txt'), spec);
    const b = targetFor(change('b.txt'), spec);
    const loader = new Loader(async (k: string) => (k.includes('a.txt') ? contents(blob('a1\n'), blob('a2\n')) : contents(blob('b1\n'), blob('b2\n'))), new Lru<string, DiffContentsPayload>(10));
    await Promise.all([a, b].map((t) => loader.get(contentKey(contentsRequest(t)))));
    const store = createRepoViewStore(1, '/r', graph, fakeServices({ contents: loader }));
    const view = render(<RepoViewContext value={store}><DiffPanel target={a} /></RepoViewContext>);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt' })));
    const editor = screen.getByTestId('text-diff');
    view.rerender(<RepoViewContext value={store}><DiffPanel target={b} /></RepoViewContext>);
    await waitFor(() => expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'b.txt', original: 'b1\n', modified: 'b2\n' })));
    // A "Loading…" frame would have unmounted TextDiff, detaching and re-attaching the editor.
    expect(screen.getByTestId('text-diff')).toBe(editor);
    expect(host.detachDiff).not.toHaveBeenCalled();
    expect(host.attachDiff).toHaveBeenCalledTimes(1);
  });

  it('a file still loading keeps the previous one on screen, header included, and shows Loading only after a moment', async () => {
    const a = targetFor(change('a.txt'), spec);
    const b = targetFor(change('b.txt'), spec);
    const { store } = renderPanel(a, (k) => (k.includes('b.txt') ? new Promise<DiffContentsPayload>(() => {}) : Promise.resolve(contents(blob('a1\n'), blob('a2\n')))));
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt' })));
    const editor = screen.getByTestId('text-diff');
    act(() => store.getState().openFile(b));
    // The whole panel switches when b is ready, in one render: no "Loading…" frame in between.
    expect(screen.getByTestId('diff-path')).toHaveTextContent('a.txt');
    expect(screen.getByTestId('text-diff')).toBe(editor);
    expect(screen.queryByText('Loading…')).toBeNull();
    expect(button('Next change')).toBeEnabled();
    // A slow load says so, rather than leaving a stale file under the new selection.
    expect(await screen.findByText('Loading…', undefined, { timeout: 2000 })).toBeInTheDocument();
    expect(screen.getByTestId('diff-path')).toHaveTextContent('b.txt');
    expect(host.showDiff).toHaveBeenCalledTimes(1);
  });

  it('header and toolbar switch together with the editor: the previous path stays until the new diff is on screen', async () => {
    const a = targetFor(change('a.txt'), spec);
    const b = targetFor(change('b.bin'), spec);
    let release!: () => void;
    host.showDiff.mockImplementation(async (req: { path: string }) => {
      if (req.path === 'b.bin') await new Promise<void>((r) => { release = r; });
    });
    const { store } = renderPanel(a, async (k) => (k.includes('b.bin') ? contents(blob('b1\n', 'ISO-8859-1'), blob('b2\n', 'ISO-8859-1')) : contents(blob('a1\n'), blob('a2\n'))));
    await waitFor(() => expect(screen.getByTestId('diff-encoding')).toHaveTextContent('UTF-8'));
    act(() => store.getState().openFile(b));
    await waitFor(() => expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'b.bin' })));
    expect(screen.getByTestId('diff-path')).toHaveTextContent('a.txt');
    expect(screen.getByTestId('diff-encoding')).toHaveTextContent('UTF-8');
    await act(async () => release());
    expect(screen.getByTestId('diff-path')).toHaveTextContent('b.bin');
    expect(screen.getByTestId('diff-encoding')).toHaveTextContent('ISO-8859-1');
    host.showDiff.mockImplementation(async () => {});
  });

  // The header waits for the editor only while the editor is what still
  // shows the header's file. From a message (a large file, a binary, an image, a failed load) or
  // across Diff/File View, the body has already moved on: the header goes with it at once,
  // instead of naming the previous file over the next one's (hidden, still loading) editor.
  it('switching from a file the editor does not show, the header follows the body at once', async () => {
    const big = targetFor(change('big.txt'), spec);
    const b = targetFor(change('b.txt'), spec);
    const c = targetFor(change('c.txt'), spec);
    const released: (() => void)[] = [];
    host.showDiff.mockImplementation(() => new Promise<void>((r) => { released.push(r); }));
    host.showFile.mockImplementation(() => new Promise<void>((r) => { released.push(r); }));
    const { store } = renderPanel(big, async (k) => (k.includes('big.txt') ? contents(sized({ size: 3_000_000, text: null }), sized({ size: 3_000_001, text: null }), { tooLarge: true }) : contents(blob('1\n'), blob(`${k}\n`))));
    expect(await screen.findByText('Large file — load anyway?')).toBeInTheDocument();
    act(() => store.getState().openFile(b));
    await waitFor(() => expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'b.txt' })));
    expect(screen.getByTestId('diff-path')).toHaveTextContent('b.txt');
    await act(async () => released.forEach((r) => r()));
    // Diff View of b to File View of c: a different editor, so nothing of b stays on screen.
    act(() => store.getState().openFile({ ...c, view: 'file' }));
    await waitFor(() => expect(host.showFile).toHaveBeenCalled());
    expect(screen.getByTestId('diff-path')).toHaveTextContent('c.txt');
    await act(async () => released.forEach((r) => r()));
    host.showDiff.mockImplementation(async () => {});
    host.showFile.mockImplementation(async () => {});
  });

  it("the next file's line-endings banner waits with the header, over the previous file's diff", async () => {
    const a = targetFor(change('a.txt'), spec);
    const crlf = targetFor(change('crlf.txt'), spec);
    let release!: () => void;
    host.showDiff.mockImplementation(async (req: { path: string }) => {
      if (req.path === 'crlf.txt') await new Promise<void>((r) => { release = r; });
    });
    const { store } = renderPanel(a, async (k) => (k.includes('crlf') ? contents({ ...blob('x\r\n'), eol: 'crlf' }, blob('x\n'), { eolOnly: true }) : text()));
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledTimes(1));
    act(() => store.getState().openFile(crlf));
    await waitFor(() => expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'crlf.txt' })));
    expect(screen.getByTestId('diff-path')).toHaveTextContent('a.txt');
    expect(screen.queryByRole('note')).toBeNull();
    await act(async () => release());
    expect(screen.getByTestId('diff-path')).toHaveTextContent('crlf.txt');
    expect(screen.getByRole('note')).toHaveTextContent('Only line endings changed');
    host.showDiff.mockImplementation(async () => {});
  });

  it('a thin progress line shows after ~150 ms while a diff computes or loads, and goes once it is on screen', async () => {
    // Fake timers (setTimeout only), so "~150 ms" is exact and no real clock or machine load matters.
    // RTL's waitFor/findBy poll on setTimeout, so this test advances the fake clock by hand instead.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
      let release!: () => void;
      host.showDiff.mockImplementationOnce(() => new Promise<void>((r) => { release = r; }));
      const { store } = renderPanel(targetFor(change('a.txt'), spec), (k) => (k.includes('slow.txt') ? new Promise<DiffContentsPayload>(() => {}) : text()));
      for (let i = 0; i < 50 && !host.showDiff.mock.calls.length; i++) await tick(0);
      expect(host.showDiff).toHaveBeenCalled();
      await tick(BUSY_DELAY - 10);
      expect(screen.queryByRole('progressbar')).toBeNull();
      await tick(10);
      expect(screen.getByRole('progressbar', { name: 'Loading diff' })).toBeInTheDocument();
      await act(async () => release());
      await tick(0);
      expect(screen.queryByRole('progressbar')).toBeNull();
      // A slow switch (contents still loading) shows it too, while the previous file stays.
      act(() => store.getState().openFile(targetFor(change('slow.txt'), spec)));
      await tick(BUSY_DELAY - 10);
      expect(screen.queryByRole('progressbar')).toBeNull();
      await tick(10);
      expect(screen.getByRole('progressbar', { name: 'Loading diff' })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a failed showDiff releases the header, shows the error with Retry, and leaves no unhandled rejection', async () => {
    const a = targetFor(change('a.txt'), spec);
    const b = targetFor(change('b.txt'), spec);
    const { store } = renderPanel(a, async (k) => (k.includes('b.txt') ? contents(blob('b1\n'), blob('b2\n')) : contents(blob('a1\n'), blob('a2\n'))));
    // Generous waits (3 s, not the 1 s default): this failed once in a full run on a loaded machine.
    await waitFor(() => expect(button('Next change')).toBeEnabled(), { timeout: 3000 });
    // The toolbar enables once a.txt's contents are in, which can be before the editor host has
    // loaded and asked for a.txt's show: the rejection below is for b.txt's show, so wait for a's.
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt' })), { timeout: 3000 });
    host.showDiff.mockRejectedValueOnce(new Error('grammar failed'));
    act(() => store.getState().openFile(b));
    expect(await screen.findByRole('alert', undefined, { timeout: 3000 })).toHaveTextContent("Couldn't show this file: grammar failed");
    expect(screen.getByTestId('diff-path')).toHaveTextContent('b.txt');
    fireEvent.click(button('Retry'));
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull(), { timeout: 3000 });
    expect(host.showDiff).toHaveBeenLastCalledWith(expect.objectContaining({ path: 'b.txt' }));
    expect(host.showDiff.mock.calls.filter(([r]) => r.path === 'b.txt')).toHaveLength(2);
    expect(screen.getByTestId('text-diff')).toBeVisible();
  });

  it('a failed showFile shows the error too', async () => {
    host.showFile.mockRejectedValueOnce(new Error('model failed'));
    renderPanel(fileViewTarget('a.txt', spec.id, spec), async () => contents(null, blob('a\n')));
    expect(await screen.findByRole('alert')).toHaveTextContent("Couldn't show this file: model failed");
    fireEvent.click(button('Retry'));
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
    expect(host.showFile).toHaveBeenCalledTimes(2);
  });

  it('an unchanged file from View all files opens in File View, with Diff View disabled', async () => {
    const target = fileViewTarget('latin1.txt', spec.id, spec);
    renderPanel(target, async () => contents(null, blob('café crème brûlée\n', 'ISO-8859-1')));
    expect(await screen.findByTestId('file-view')).toBeInTheDocument();
    expect(screen.getByTestId('diff-encoding')).toHaveTextContent('ISO-8859-1');
    await waitFor(() => expect(host.showFile).toHaveBeenCalledWith(expect.objectContaining({ path: 'latin1.txt', text: 'café crème brûlée\n', language: 'plaintext' })));
    expect(host.attachFile.mock.invocationCallOrder[0]).toBeLessThan(host.showFile.mock.invocationCallOrder[0]);
    expect(host.showDiff).not.toHaveBeenCalled();
    expect(button('File View')).toHaveAttribute('aria-pressed', 'true');
    expect(button('Diff View')).toBeDisabled();
    // File View has no diff: what only a diff uses is hidden, not greyed out. Word wrap wraps the editor.
    for (const name of ['Previous change', 'Next change', 'Hunk', 'Inline', 'Split', /Ignore whitespace/]) expect(screen.queryByRole('button', { name })).toBeNull();
    expect(button('Word wrap')).toBeEnabled();
  });

  it('asks before loading a large file, then loads it with force', async () => {
    const big = (force: boolean) => contents(sized({ size: 3_000_000, text: force ? 'a\n' : null }), sized({ size: 3_000_001, text: force ? 'b\n' : null }), { tooLarge: !force });
    const { fetch } = renderPanel(targetFor(change('big.txt'), spec), async (key) => big(JSON.parse(key).force as boolean));
    expect(await screen.findByText('Large file — load anyway?')).toBeInTheDocument();
    expect(screen.getByText((_, el) => el?.tagName === 'P' && el.textContent === '2.9 MB → 2.9 MB').querySelector('svg.lucide-arrow-right')).not.toBeNull();
    expect(screen.queryByTestId('text-diff')).toBeNull();
    fireEvent.click(button('Load anyway'));
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ original: 'a\n', modified: 'b\n' })));
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('a side over the forced ceiling ends at a message: no second "Load anyway" that does nothing', async () => {
    const huge = contents(sized({ size: 70_000_000, text: null }), sized({ size: 70_000_001, text: null }), { tooLarge: true });
    const { fetch } = renderPanel(targetFor(change('huge.txt'), spec), async () => huge);
    fireEvent.click(await screen.findByRole('button', { name: 'Load anyway' }));
    expect(await screen.findByText('Too large to show — over 64 MB per side')).toBeInTheDocument();
    expect(screen.getByText((_, el) => el?.tagName === 'P' && el.textContent === '66.8 MB → 66.8 MB')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Load anyway' })).toBeNull();
    expect(fetch.mock.calls.map(([k]) => JSON.parse(k).force)).toEqual([false, true]);
  });

  it("G.2: a staged file's File View loads its working-tree file, editable; unsaved edits hold every reload", async () => {
    const f: FileChange = { ...change('a.txt'), new: { kind: 'object', oid: 'i'.repeat(40) } };
    const target: DiffTarget = { ...targetFor(f, { kind: 'wip', worktree: '/r', staged: true }), view: 'file' };
    const fetch = vi.fn(async (_k: string) => contents(blob('a\n'), { ...blob('wt\n'), hash: 'h0' }));
    // Working-tree contents are never cached (`isMutableKey`), as in `createServices`.
    const loader = new Loader(fetch, new Lru<string, DiffContentsPayload>(10), 4, (k) => !isMutableKey(k));
    const store = createRepoViewStore(1, '/r', graph, fakeServices({ contents: loader }));
    act(() => store.getState().openFile(target));
    render(<RepoViewContext value={store}><DiffPanel target={target} /></RepoViewContext>);
    await waitFor(() => expect(host.showFile).toHaveBeenCalledWith(expect.objectContaining({ text: 'wt\n' })));
    expect((JSON.parse(fetch.mock.calls[0]![0]) as { new: unknown }).new).toEqual({ kind: 'worktree', worktree: '/r' });
    await waitFor(() => expect(host.setFileEditable).toHaveBeenLastCalledWith(true));
    expect(useWorkingCopy.getState().copies['']).toMatchObject({ path: 'a.txt', worktree: '/r', base: 'h0', view: 'file', dirty: false });
    // Dirty: a reload (a watcher refresh, here the epoch) doesn't read the file again.
    act(() => useWorkingCopy.setState((s) => ({ copies: { ...s.copies, '': { ...s.copies['']!, dirty: true } } })));
    const calls = fetch.mock.calls.length;
    act(() => useWorkingCopy.setState({ epoch: { '': 1 } }));
    await act(async () => {});
    expect(fetch).toHaveBeenCalledTimes(calls);
    // Saved (clean again): the held reload goes.
    act(() => useWorkingCopy.setState((s) => ({ copies: { ...s.copies, '': { ...s.copies['']!, dirty: false } } })));
    await waitFor(() => expect(fetch).toHaveBeenCalledTimes(calls + 1));
    act(() => useWorkingCopy.setState({ copies: {}, epoch: {} }));
  });
});

describe('DiffHeader scope stripe (file colours)', () => {
  const scopes = [{ id: 's1', name: 'Docs', tint: 'green', patterns: ['docs/**'], startCollapsed: false }];
  const header = (path: string) => {
    const store = createRepoViewStore(1, '/r', graph, fakeServices());
    useTabViews.setState({ views: { t: { repo: 1, services: store.getState().services, store } } });
    useRuntime.setState({ tabs: { t: { info: { commonDir: '/r/.git' } } } as never });
    useAppState.setState({ profile: { ...EMPTY_PROFILE, fileColours: { '/r/.git': scopes } } });
    render(<RepoViewContext value={store}><DiffHeader target={targetFor(change(path), spec)} encoding="" onClose={() => {}} /></RepoViewContext>);
    return document.querySelector<HTMLElement>('.diff-header')!;
  };
  afterEach(() => {
    useTabViews.setState({ views: {} });
    useRuntime.setState({ tabs: {} });
    useAppState.setState({ profile: EMPTY_PROFILE });
  });

  it("the header carries its file's scope colour", () => {
    const h = header('docs/manual.txt');
    expect(h).toHaveAttribute('data-scope', 's1');
    expect(h.style.getPropertyValue('--scope-stripe')).toBe('#3fb950');
  });

  it('a file in no scope has no stripe', () => {
    const h = header('src/app.php');
    expect(h).not.toHaveAttribute('data-scope');
    expect(h.style.getPropertyValue('--scope-stripe')).toBe('');
  });
});
