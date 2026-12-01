import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DiffContentsPayload } from '../api/gen/DiffContentsPayload';
import { fileViewTarget, targetFor } from '../repo/store';
import { spec, blob, sized, contents, change, text, renderPanel, button, hexSide } from './DiffPanelTesting';
import { DEFAULT_DIFF_PREFS, useDiffPrefs } from './diffPrefs';
import '../app/coreActions';
import { installShortcuts } from '../app/shortcuts';
import { activeTabWith } from '../app/testShell';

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

  it('Previous/Next change and F7 only act while a text diff is shown', async () => {
    const cases: [string, (key: string) => Promise<DiffContentsPayload>][] = [
      ['loading.txt', () => new Promise<DiffContentsPayload>(() => {})],
      ['big.txt', async () => contents(sized({ size: 3_000_000, text: null }), sized({ size: 3_000_000, text: null }), { tooLarge: true })],
      ['gone.txt', async () => { throw new Error('object not found'); }],
    ];
    for (const [path, load] of cases) {
      const { view } = renderPanel(targetFor(change(path), spec), load);
      if (path !== 'loading.txt') await screen.findByText(/Large file|object not found/);
      expect(button('Previous change')).toBeDisabled();
      expect(button('Next change')).toBeDisabled();
      // Not captured: F7 is left to whatever else wants it.
      expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(true);
      view.unmount();
    }
    await Promise.resolve();
    expect(host.goToChange).not.toHaveBeenCalled();
  });

  it('shows the EOL banner and captures F7 / Shift+F7 before the editor sees them', async () => {
    renderPanel(targetFor(change('crlf.txt'), spec), async () => contents(sized({ eol: 'crlf', text: 'a\r\n' }), sized({ text: 'a\n' }), { eolOnly: true }));
    expect(await screen.findByRole('note')).toHaveTextContent('Only line endings changed (CRLF → LF)');
    // F7 acts once the diff is on screen (the host resolved `showDiff`), as the toolbar does.
    await waitFor(() => expect(button('Next change')).toBeEnabled());
    const region = screen.getByRole('region', { name: 'Diff' });
    // `false`: the default is prevented (Monaco's own F7 opens its accessible diff viewer).
    expect(fireEvent.keyDown(region, { key: 'F7' })).toBe(false);
    expect(fireEvent.keyDown(region, { key: 'F7', shiftKey: true })).toBe(false);
    await waitFor(() => expect(host.goToChange.mock.calls).toEqual([['next'], ['previous']]));
  });

  describe('change keys, app-wide', () => {
    /** An element outside the panel (the file list, the graph, …) with the keyboard. */
    const outside = (html = '<button type="button">file row</button>') => {
      const host = document.createElement('div');
      host.innerHTML = html;
      document.body.append(host);
      const el = host.querySelector<HTMLElement>('button, textarea, input')!;
      el.focus();
      return { el, remove: () => host.remove() };
    };
    const openText = async () => {
      const r = renderPanel(targetFor(change('a.txt'), spec), text);
      await waitFor(() => expect(button('Next change')).toBeEnabled());
      return r;
    };
    const press = (el: Element, key: string, mods: { shiftKey?: boolean; ctrlKey?: boolean; altKey?: boolean } = {}) => fireEvent.keyDown(el, { key, ...mods });

    it('F7 / Shift+F7 step the changes whatever has the keyboard, the file list included', async () => {
      await openText();
      const { el, remove } = outside();
      expect(el).toHaveFocus();
      expect(press(el, 'F7')).toBe(false);
      expect(press(el, 'F7', { shiftKey: true })).toBe(false);
      expect(press(document.body, 'F7')).toBe(false);
      await waitFor(() => expect(host.goToChange.mock.calls).toEqual([['next'], ['previous'], ['next']]));
      remove();
    });

    it('Shift+↓ / Shift+↑ step the changes outside the editor; plain ↑/↓ and other chords are left alone', async () => {
      await openText();
      const { el, remove } = outside();
      expect(press(el, 'ArrowDown', { shiftKey: true })).toBe(false);
      expect(press(el, 'ArrowUp', { shiftKey: true })).toBe(false);
      // Plain ↑/↓ still switch files; Ctrl/Alt chords are someone else's.
      expect(press(el, 'ArrowDown')).toBe(true);
      expect(press(el, 'ArrowUp', { shiftKey: true, ctrlKey: true })).toBe(true);
      expect(press(el, 'ArrowDown', { shiftKey: true, altKey: true })).toBe(true);
      await waitFor(() => expect(host.goToChange.mock.calls).toEqual([['next'], ['previous']]));
      remove();
    });

    it('Shift+↑/↓ inside the editor (or a text field) extend the selection, as usual', async () => {
      await openText();
      const editor = outside('<div class="monaco-editor"><textarea class="inputarea"></textarea></div>');
      expect(press(editor.el, 'ArrowDown', { shiftKey: true })).toBe(true);
      expect(press(editor.el, 'ArrowUp', { shiftKey: true })).toBe(true);
      // F7 there still steps (Monaco's own F7 is its accessible diff viewer).
      expect(press(editor.el, 'F7')).toBe(false);
      editor.remove();
      const input = outside('<input type="text" />');
      expect(press(input.el, 'ArrowDown', { shiftKey: true })).toBe(true);
      input.remove();
      await waitFor(() => expect(host.goToChange.mock.calls).toEqual([['next']]));
    });

    // An image diff: the "images" tests below.
    it('none of them act for File View, or once the panel is gone', async () => {
      const file = renderPanel(fileViewTarget('a.txt', spec.id, spec), async () => contents(null, blob('a\n')));
      await screen.findByTestId('file-view');
      const list = outside();
      for (const [key, shiftKey] of [['F7', false], ['F7', true], ['ArrowDown', true], ['ArrowUp', true]] as const) expect(press(list.el, key, { shiftKey })).toBe(true);
      list.remove();
      file.view.unmount();
      const { view } = await openText();
      view.unmount();
      const { el, remove } = outside();
      expect(press(el, 'F7')).toBe(true);
      expect(press(el, 'ArrowDown', { shiftKey: true })).toBe(true);
      remove();
      await Promise.resolve();
      expect(host.goToChange).not.toHaveBeenCalled();
    });
  });

  it('F7 is left alone in File View', async () => {
    renderPanel(fileViewTarget('a.txt', spec.id, spec), async () => contents(null, blob('a\n')));
    await screen.findByTestId('file-view');
    expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(true);
    await Promise.resolve();
    expect(host.goToChange).not.toHaveBeenCalled();
  });

  it('Esc is taken before the editor sees it and closes the file, unless an editor overlay (find) is open', async () => {
    let inner: HTMLElement | undefined;
    host.attachDiff.mockImplementation((el: HTMLElement) => {
      inner = document.createElement('div');
      inner.className = 'monaco-host';
      inner.innerHTML = '<div class="find-widget"></div><textarea class="inputarea"></textarea>';
      el.appendChild(inner);
    });
    const { store } = renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(inner).toBeDefined());
    const find = inner!.querySelector<HTMLElement>('.find-widget')!;
    const input = inner!.querySelector('textarea')!;
    // An open find widget (jsdom has no layout: give it a box) keeps Esc for Monaco.
    find.classList.add('visible');
    find.getClientRects = () => [new DOMRect(0, 0, 100, 20)] as unknown as DOMRectList;
    expect(fireEvent.keyDown(input, { key: 'Escape' })).toBe(true);
    expect(store.getState().diff).not.toBeNull();
    find.classList.remove('visible');
    const seen = vi.fn();
    input.addEventListener('keydown', seen);
    expect(fireEvent.keyDown(input, { key: 'Escape' })).toBe(false);
    expect(seen).not.toHaveBeenCalled();
    expect(store.getState().diff).toBeNull();
    host.attachDiff.mockReset();
  });

  it('Ctrl+W closes the file from inside the editor, even with an editor overlay (find) open', async () => {
    let inner: HTMLElement | undefined;
    host.attachDiff.mockImplementation((el: HTMLElement) => {
      inner = document.createElement('div');
      inner.className = 'monaco-host';
      inner.innerHTML = '<div class="find-widget visible"></div><textarea class="inputarea"></textarea>';
      el.appendChild(inner);
    });
    const { store } = renderPanel(targetFor(change('a.txt'), spec), text);
    // Ctrl+W is the app's shortcut, acting on the active tab's store: this one.
    const offKeys = installShortcuts();
    activeTabWith(store);
    await waitFor(() => expect(inner).toBeDefined());
    const find = inner!.querySelector<HTMLElement>('.find-widget')!;
    const input = inner!.querySelector('textarea')!;
    find.getClientRects = () => [new DOMRect(0, 0, 100, 20)] as unknown as DOMRectList;
    for (const mods of [{ shiftKey: true }, { altKey: true }, { metaKey: true }]) {
      expect(fireEvent.keyDown(input, { key: 'w', ctrlKey: true, ...mods })).toBe(true);
    }
    expect(store.getState().diff).not.toBeNull();
    const seen = vi.fn();
    input.addEventListener('keydown', seen);
    // The find widget is open: Ctrl+W still closes. By character: Dvorak's W (on Comma) works.
    expect(fireEvent.keyDown(input, { key: 'w', code: 'Comma', ctrlKey: true })).toBe(false);
    expect(seen).not.toHaveBeenCalled();
    expect(store.getState().diff).toBeNull();
    offKeys();
    host.attachDiff.mockReset();
  });

  it("Esc is left to the editor while its context menu, a hover or the suggest widget is open, wherever it's mounted", async () => {
    let inner: HTMLElement | undefined;
    host.attachDiff.mockImplementation((el: HTMLElement) => {
      inner = document.createElement('div');
      inner.className = 'monaco-host';
      inner.innerHTML = '<textarea class="inputarea"></textarea>';
      el.appendChild(inner);
    });
    const { store } = renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(inner).toBeDefined());
    const input = inner!.querySelector('textarea')!;
    // jsdom has no layout: a shown overlay gets a box, a hidden one (display: none) has none.
    const overlay = (html: string, parent: HTMLElement, shown: boolean) => {
      const wrap = document.createElement('div');
      wrap.innerHTML = html;
      const el = wrap.firstElementChild as HTMLElement;
      el.getClientRects = () => (shown ? [new DOMRect(0, 0, 100, 20)] : []) as unknown as DOMRectList;
      parent.appendChild(el);
      return el;
    };
    const cases: [string, HTMLElement][] = [
      ['<div class="context-view monaco-menu-container"><div class="monaco-menu"></div></div>', inner!],
      ['<div class="context-view"><div class="monaco-menu-container"></div></div>', document.body],
      ['<div class="monaco-resizable-hover"><div class="monaco-hover"></div></div>', inner!],
      ['<div class="editor-widget suggest-widget visible"></div>', inner!],
    ];
    // Monaco's context view renders inside an open shadow root (`useShadowDOM`, on by default).
    const shadowHost = document.createElement('div');
    shadowHost.className = 'shadow-root-host';
    inner!.appendChild(shadowHost);
    cases.push(['<div class="context-view monaco-menu-container"></div>', shadowHost.attachShadow({ mode: 'open' }) as unknown as HTMLElement]);
    for (const [html, parent] of cases) {
      const el = overlay(html, parent, true);
      el.querySelectorAll<HTMLElement>('*').forEach((c) => { c.getClientRects = el.getClientRects; });
      expect(fireEvent.keyDown(input, { key: 'Escape' }), html).toBe(true);
      expect(store.getState().diff, html).not.toBeNull();
      el.remove();
    }
    // Hidden ones don't count: a closed hover (`.hidden`), a context view with no box, a suggest
    // widget that isn't `.visible`.
    overlay('<div class="monaco-hover hidden"></div>', inner!, true);
    overlay('<div class="context-view"></div>', document.body, false);
    overlay('<div class="suggest-widget"></div>', inner!, true);
    expect(fireEvent.keyDown(input, { key: 'Escape' })).toBe(false);
    expect(store.getState().diff).toBeNull();
    document.querySelectorAll('.context-view').forEach((e) => e.remove());
    host.attachDiff.mockReset();
  });

  it('← in the diff zone moves the focus to the files', async () => {
    const { store } = renderPanel(targetFor(change('a.txt'), spec), text);
    act(() => store.getState().setFocus('diff'));
    const region = screen.getByRole('region', { name: 'Diff' });
    expect(fireEvent.keyDown(region, { key: 'ArrowLeft' })).toBe(false);
    expect(store.getState().focus).toBe('files');
  });
});
