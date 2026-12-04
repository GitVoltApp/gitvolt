// @vitest-environment happy-dom
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { fresh, prefs, diffReq, menuEvent } from './hostTesting';

// The fake Monaco (hostTesting.ts). Mocked modules survive vi.resetModules, so `fresh()`'s
// `reset()` restores a pristine fake.
vi.mock('./setup', async () => (await import('./hostTesting')).fakeSetup());

// Monaco's diff internals (diffWork.ts has its own test against the real Monaco): what the host
// asks of them.
const work = vi.hoisted(() => ({ algorithms: new Map<unknown, string>(), restarts: 0 }));
vi.mock('./diffWork', () => ({
  installPairAlgorithms: () => {},
  setPairAlgorithm: (modified: unknown, algorithm: string) => void work.algorithms.set(modified, algorithm),
  restartEditorWorker: () => { work.restarts++; return true; },
}));
// Its lazy deleted-lines zones too (deletedZone.test.ts).
vi.mock('./deletedZone', () => ({ installLazyDeletedZones: () => true }));

// A grammar load the test can hold open (`gate.wait`), to reorder prefs changes around it.
const gate = vi.hoisted(() => ({ wait: null as Promise<void> | null }));
vi.mock('../highlight/client', () => ({
  highlightClient: async () => ({
    themes: [{ name: 'dark-plus', theme: { type: 'dark', colors: { 'editor.background': '#1e1e1e' }, settings: [] }, colors: [] }],
    loadLanguage: async (lang: string) => {
      if (gate.wait) await gate.wait;
      return [lang];
    },
  }),
}));
vi.mock('../highlight/modelTokens', () => ({ useWorkerTokens: () => {}, setTokenTheme: () => {} }));
const copyText = vi.hoisted(() => vi.fn(async (_text: string) => {}));
vi.mock('../../api/transport', () => ({ copyText }));

// The first import of the host's module graph (host.ts, shiki.ts, the theme registrations)
// is its transform: ~100 ms idle, 3 s and more under load, which the first test paid inside its own
// timeout. Paid once here, with the hook's budget; each test's fresh() then re-evaluates cached
// modules.
beforeAll(async () => { await fresh(); }, 60_000);
beforeEach(() => {
  vi.useRealTimers();
  gate.wait = null;
  work.algorithms.clear();
  work.restarts = 0;
});
afterEach(() => vi.useRealTimers());

describe('MonacoHost', () => {
  it('shows a plain-text file in the Shiki dark theme, defined before the editor exists', async () => {
    const { host, state } = await fresh();
    host.attachFile(document.createElement('div'));
    await host.showFile({ path: 'LICENSE', text: 'MIT\n', language: 'plaintext', wordWrap: false });
    expect(state.defined.has('dark-plus')).toBe(true);
    expect(state.themeAtCreate).toEqual(['dark-plus']);
    expect(state.applied).toBe('dark-plus');
  });

  it('creates the diff editor in the Shiki dark theme too, for plain text and highlighted files', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    await host.showDiff(diffReq('notes.txt'));
    await host.showDiff(diffReq('a.php', 'php'));
    expect(state.themeAtCreate).toEqual(['dark-plus']);
    expect(state.applied).toBe('dark-plus');
  });

  it('routes right-clicks to the app handler with its own path per editor, and blocks the native menu', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    host.attachFile(document.createElement('div'));
    await host.showDiff(diffReq('diffed.txt'));
    await host.showFile({ path: 'viewed.txt', text: 'x\n', language: 'plaintext', wordWrap: false });

    const unhandled = menuEvent();
    state.diffs[0].modified.menus[0](unhandled);
    expect(unhandled.event.preventDefault).not.toHaveBeenCalled();

    const handler = vi.fn();
    host.setContextMenuHandler(handler);
    const onDiff = menuEvent();
    state.diffs[0].modified.menus[0](onDiff);
    const onFile = menuEvent();
    state.files[0].menus[0](onFile);
    expect(handler.mock.calls.map(([e]) => [e.path, e.side, e.line, e.x, e.y])).toEqual([
      ['diffed.txt', 'modified', 7, 10, 20],
      ['viewed.txt', 'file', 7, 10, 20],
    ]);
    expect(onDiff.event.preventDefault).toHaveBeenCalled();
    expect(onFile.event.preventDefault).toHaveBeenCalled();
  });

  it("Shift+F10 and the ContextMenu key open our menu at the cursor (onContextMenu is mouse-only)", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    await host.showDiff(diffReq('diffed.txt'));
    const modified = state.diffs[0].modified as unknown as { commands: Map<number, () => void> };
    const shiftF10 = modified.commands.get(1024 | 68); // KeyMod.Shift | KeyCode.F10
    const contextMenuKey = modified.commands.get(58); // KeyCode.ContextMenu
    expect(shiftF10).toBeTypeOf('function');
    expect(contextMenuKey).toBeTypeOf('function');

    // No handler set: Monaco's own `editor.action.showContextMenu` is inert too while
    // `contextmenu` is false, so there's nothing to fall back to either way.
    shiftF10!();

    const handler = vi.fn();
    host.setContextMenuHandler(handler);
    shiftF10!();
    // The cursor's screen position: the editor's box (100, 200) plus its scrolled-visible
    // position (left 5, top 30, height 19) — just below the line, as a right-click would land.
    expect(handler).toHaveBeenCalledExactlyOnceWith({ path: 'diffed.txt', side: 'modified', line: 7, selection: null, selectionText: '', x: 105, y: 249 });
    handler.mockClear();
    contextMenuKey!();
    expect(handler).toHaveBeenCalledOnce();
  });

  it('leaves no timer or diff listener behind, whether the diff computes or the backstop fires', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    await host.showDiff(diffReq('a.txt'));
    expect(vi.getTimerCount()).toBe(0);
    // Only the host's own permanent listener (the `data-diff-computed` counter) remains.
    expect(state.diffs[0].listeners.size).toBe(1);

    state.diffAutoUpdate = false;
    const shown = host.showDiff(diffReq('b.txt'));
    await vi.advanceTimersByTimeAsync(5000);
    await shown;
    expect(vi.getTimerCount()).toBe(0);
    // Only the host's own permanent listener (the `data-diff-computed` counter) remains.
    expect(state.diffs[0].listeners.size).toBe(1);
  });

  it("focus() focuses the attached editor: the diff's modified side, else the file editor", async () => {
    const { host, state } = await fresh();
    host.focus(); // nothing attached yet: a no-op
    const diffBox = document.createElement('div');
    host.attachDiff(diffBox);
    host.focus();
    expect(state.diffs[0].modified.focus).toHaveBeenCalledTimes(1);
    expect(state.diffs[0].original.focus).not.toHaveBeenCalled();
    host.detachDiff(diffBox);
    host.attachFile(document.createElement('div'));
    host.focus();
    expect(state.files[0].focus).toHaveBeenCalledTimes(1);
    expect(state.diffs[0].modified.focus).toHaveBeenCalledTimes(1);
  });

  it("diffCursor() is the cursor's line on the side holding the keyboard, else the new side", async () => {
    const { host, state } = await fresh();
    expect(host.diffCursor()).toBeNull();
    host.attachDiff(document.createElement('div'));
    const d = state.diffs[0];
    d.modified.getPosition.mockReturnValue({ lineNumber: 12, column: 3 });
    d.original.getPosition.mockReturnValue({ lineNumber: 4, column: 1 });
    expect(host.diffCursor()).toEqual({ side: 'modified', line: 12 });
    d.original.hasTextFocus.mockReturnValue(true);
    expect(host.diffCursor()).toEqual({ side: 'original', line: 4 });
  });

  it("openFind() opens Monaco's find in the attached editor: the diff side holding the keyboard (else the modified one), else the file editor", async () => {
    const { host, state } = await fresh();
    host.openFind(); // nothing attached yet: a no-op
    const diffBox = document.createElement('div');
    host.attachDiff(diffBox);
    host.openFind();
    const { original, modified } = state.diffs[0];
    expect(modified.focus).toHaveBeenCalledTimes(1);
    expect(modified.findRun).toHaveBeenCalledTimes(1);
    expect(original.findRun).not.toHaveBeenCalled();
    original.hasTextFocus.mockReturnValue(true);
    host.openFind();
    expect(original.findRun).toHaveBeenCalledTimes(1);
    expect(modified.findRun).toHaveBeenCalledTimes(1);
    host.detachDiff(diffBox);
    host.attachFile(document.createElement('div'));
    host.openFind();
    expect(state.files[0].findRun).toHaveBeenCalledTimes(1);
  });

  it('setFileWordWrap updates the file editor in place, keeping its model (and scroll position)', async () => {
    const { host, state } = await fresh();
    host.attachFile(document.createElement('div'));
    await host.showFile({ path: 'a.txt', text: 'x\n', language: 'plaintext', wordWrap: false });
    const ed = state.files[0];
    host.setFileWordWrap(true);
    expect(ed.updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ wordWrap: 'on' }));
    host.setFileWordWrap(false);
    expect(ed.updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ wordWrap: 'off' }));
    expect(ed.setModel).toHaveBeenCalledTimes(1);
  });

  it('a wrap toggle during a pending grammar load wins over the value showFile was called with', async () => {
    const { host, state } = await fresh();
    host.attachFile(document.createElement('div'));
    let release!: () => void;
    gate.wait = new Promise<void>((r) => { release = r; });
    const shown = host.showFile({ path: 'a.php', text: '<?php\n', language: 'php', wordWrap: false });
    host.setFileWordWrap(true);
    release();
    await shown;
    expect(state.files[0].setModel).toHaveBeenCalledTimes(1);
    expect(state.files[0].updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ wordWrap: 'on' }));
  });

  it('a prefs change during a pending grammar load wins over the prefs showDiff was called with', async () => {
    const { host, state } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    let release!: () => void;
    gate.wait = new Promise<void>((r) => { release = r; });
    const shown = host.showDiff(diffReq('a.php', 'php'));
    host.setDiffPrefs({ mode: 'split', ignoreWhitespace: true, wordWrap: false });
    release();
    await shown;
    expect(state.diffs[0].updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ renderSideBySide: true, ignoreTrimWhitespace: true }));
  });

  it('counts computed diffs on the host element (data-diff-computed), for e2e waits', async () => {
    const { host } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    await host.showDiff(diffReq('a.txt'));
    await host.showDiff(diffReq('b.txt'));
    expect(box.querySelector<HTMLElement>('.monaco-host')?.dataset.diffComputed).toBe('2');
  });

  it('sticky scroll is on in both editors, and the editor settings apply in place', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    host.attachFile(document.createElement('div'));
    await host.showDiff(diffReq('a.txt'));
    expect(state.diffs[0].updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ stickyScroll: { enabled: true, defaultModel: 'foldingProviderModel' } }));
    const { useAppState } = await import('../../app/state');
    const was = useAppState.getState().settings;
    useAppState.setState({ settings: { ...was, editorStickyScroll: false, editorFontFamily: 'Iosevka', editorWhitespace: 'all', editorMinimap: false } });
    const live = expect.objectContaining({ stickyScroll: { enabled: false, defaultModel: 'foldingProviderModel' }, fontFamily: '"Iosevka", "JetBrains Mono", "Noto Sans Mono", "Ubuntu Sans Mono", "Liberation Mono", monospace', renderWhitespace: 'all', minimap: { enabled: false } });
    expect(state.diffs[0].updateOptions).toHaveBeenLastCalledWith(live);
    expect(state.files[0].updateOptions).toHaveBeenLastCalledWith(live);
    // Another setting: the editors aren't touched.
    const calls = state.diffs[0].updateOptions.mock.calls.length;
    useAppState.setState({ settings: { ...useAppState.getState().settings, relativeDates: true } });
    expect(state.diffs[0].updateOptions).toHaveBeenCalledTimes(calls);
    await host.showDiff(diffReq('b.txt'));
    expect(state.diffs[0].updateOptions).toHaveBeenLastCalledWith(expect.objectContaining({ stickyScroll: { enabled: false, defaultModel: 'foldingProviderModel' }, fontFamily: '"Iosevka", "JetBrains Mono", "Noto Sans Mono", "Ubuntu Sans Mono", "Liberation Mono", monospace' }));
    useAppState.setState({ settings: was });
  });

  it("diffLines() is the selection's lines on the side holding the keyboard, else the cursor's; diffLineText() reads a side's lines", async () => {
    const { host, state } = await fresh();
    expect(host.diffLines()).toBeNull();
    host.attachDiff(document.createElement('div'));
    await host.showDiff(diffReq('a.txt'));
    const m = state.diffs[0].modified as unknown as { getSelection: ReturnType<typeof vi.fn> };
    // A selection ending at column 1 of a line covers the lines above it only.
    m.getSelection.mockReturnValue({ startLineNumber: 3, endLineNumber: 6, endColumn: 1 });
    expect(host.diffLines()).toEqual({ side: 'modified', start: 3, end: 5 });
    m.getSelection.mockReturnValue({ startLineNumber: 7, endLineNumber: 7, endColumn: 4 });
    expect(host.diffLines()).toEqual({ side: 'modified', start: 7, end: 7 });
    // Split's old editor holding the keyboard: its selection, on the old side.
    const o = state.diffs[0].original as unknown as { getSelection: ReturnType<typeof vi.fn>; hasTextFocus: ReturnType<typeof vi.fn> };
    o.hasTextFocus.mockReturnValue(true);
    o.getSelection.mockReturnValue({ startLineNumber: 2, endLineNumber: 4, endColumn: 9 });
    expect(host.diffLines()).toEqual({ side: 'original', start: 2, end: 4 });
    expect(host.diffLineText('original', 1, 2)).toEqual(['a.txt old', 'a.txt old']);
  });

  it('a click on a deleted line (Inline, Hunk) copies it, Shift+click the whole deleted block; with a toast', async () => {
    const { host, state } = await fresh();
    const { useToast } = await import('../../ui/toastStore');
    host.attachDiff(document.createElement('div'));
    // Line 3 changed (its old text shows in a zone after line 2); lines 6-8 deleted (a zone after
    // line 5). Line 6 is wrapped: two rendered segments.
    state.lineChanges = [
      { originalStartLineNumber: 3, originalEndLineNumber: 3, modifiedStartLineNumber: 3, modifiedEndLineNumber: 3 },
      { originalStartLineNumber: 6, originalEndLineNumber: 8, modifiedStartLineNumber: 5, modifiedEndLineNumber: 0 },
    ];
    await host.showDiff({ path: 'f.txt', original: 'a\nb\nc\nd\ne\nlong line\there\n\nf3\ng\n', modified: 'a\nb\nC\nd\ne\ng\n', language: 'plaintext', prefs });
    const zone = (segments: string[]) => {
      const z = document.createElement('div');
      z.className = 'view-lines line-delete';
      z.innerHTML = segments.map((t) => `<div class="view-line"><span>${t.replaceAll(' ', '&nbsp;')}</span></div>`).join('');
      return [...z.querySelectorAll('.view-line span')];
    };
    const up = (element: Element, afterLineNumber: number, opts: { shiftKey?: boolean; type?: number; leftButton?: boolean } = {}) =>
      state.diffs[0].modified.mouseUps[0]({ target: { type: opts.type ?? 108, element, detail: { afterLineNumber, positionBefore: { lineNumber: afterLineNumber } } }, event: { leftButton: opts.leftButton ?? true, shiftKey: !!opts.shiftKey } });
    const block = zone(['long line', '    here', '', 'f3']);
    const copied = () => copyText.mock.calls.map(([t]) => t);

    up(block[1], 5);
    up(block[3], 5);
    up(block[2], 5);
    up(zone(['c'])[0], 2);
    expect(copied()).toEqual(['long line\there', 'f3', '', 'c']);
    await vi.waitFor(() => expect(useToast.getState().message).toBe('Copied 1 line'));
    // Shift+click extends the page's selection first; it still copies the block, and drops that.
    const extended = document.createRange();
    extended.selectNodeContents(block[0]);
    getSelection()!.addRange(extended);
    // Monaco extended its own selection too (Shift+mousedown): collapsed back to its anchor.
    const modified = state.diffs[0].modified as unknown as { getSelection: ReturnType<typeof vi.fn>; setPosition: ReturnType<typeof vi.fn> };
    modified.getSelection.mockReturnValueOnce({ selectionStartLineNumber: 3, selectionStartColumn: 2, isEmpty: () => false });
    up(block[0], 5, { shiftKey: true });
    expect(copied().at(-1)).toBe('long line\there\n\nf3');
    expect(getSelection()!.rangeCount).toBe(0);
    expect(modified.setPosition).toHaveBeenCalledWith({ lineNumber: 3, column: 2 });
    await vi.waitFor(() => expect(useToast.getState().message).toBe('Copied 3 lines'));

    // Not a click on deleted text: the gutter (type 5), text (type 6), a right click, or the end of
    // a drag that selected text (Monaco copies a selection in the zone itself).
    copyText.mockClear();
    up(block[0], 5, { type: 105 });
    up(block[0], 5, { type: 106 });
    up(block[0], 5, { leftButton: false });
    document.body.append(block[0].closest('.line-delete')!);
    const range = document.createRange();
    range.selectNodeContents(block[0]);
    getSelection()!.addRange(range);
    up(block[0], 5);
    getSelection()!.removeAllRanges();
    expect(copyText).not.toHaveBeenCalled();
  });

  it('a click on deleted lines above line 1 copies them: a removal at the top, or the whole file', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const lines = Array.from({ length: 450 }, (_, i) => `l${i + 1}`);
    await host.showDiff({ path: 'f.txt', original: lines.join('\n') + '\n', modified: '', language: 'plaintext', prefs });
    const up = (element: Element) =>
      // Monaco reports a zone above line 1 as after line 1, with no position above it.
      state.diffs[0].modified.mouseUps[0]({ target: { type: 108, element, detail: { afterLineNumber: 1, positionBefore: null } }, event: { leftButton: true, shiftKey: false } });
    const small = (lines: string[]) => {
      const z = document.createElement('div');
      z.className = 'view-lines line-delete';
      z.innerHTML = lines.map((t) => `<div class="view-line"><span>${t}</span></div>`).join('');
      return [...z.querySelectorAll('.view-line span')];
    };
    copyText.mockClear();
    // Lines 1-2 removed from the top of a file that stays: Monaco's change is [1,2] -> [0,0].
    state.lineChanges = [{ originalStartLineNumber: 1, originalEndLineNumber: 2, modifiedStartLineNumber: 0, modifiedEndLineNumber: 0 }];
    up(small(['l1', 'l2'])[1]);
    // The whole file deleted: [1,3] -> [1,1], the new side's one empty line.
    state.lineChanges = [{ originalStartLineNumber: 1, originalEndLineNumber: 3, modifiedStartLineNumber: 1, modifiedEndLineNumber: 1 }];
    up(small(['l1', 'l2', 'l3'])[2]);
    // A large file deleted, its zone drawn a chunk at a time (rows: one per line).
    state.lineChanges = [{ originalStartLineNumber: 1, originalEndLineNumber: 450, modifiedStartLineNumber: 1, modifiedEndLineNumber: 1 }];
    const big = document.createElement('div');
    big.className = 'view-lines line-delete';
    big.innerHTML = '<div data-first-row="300">' + lines.slice(300, 303).map((t) => `<div class="view-line"><span>${t}</span></div>`).join('') + '</div>';
    const { registerLazyZone, ZoneRows } = await import('./deletedRows'); // after fresh()'s module reset: the copy code's instance
    registerLazyZone(big, new ZoneRows(lines.map(() => 1)));
    up(big.querySelectorAll('.view-line span')[1]);
    expect(copyText.mock.calls.map(([t]) => t)).toEqual(['l2', 'l3', 'l302']);
  });
});
