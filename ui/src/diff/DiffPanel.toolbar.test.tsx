import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createRepoViewStore, RepoViewContext, targetFor } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { graph, spec, change, text, renderPanel, button, hexSide } from './DiffPanelTesting';
import { DiffHeader } from './DiffPanel';
import { DEFAULT_DIFF_PREFS, DIFF_PREFS_STORAGE_KEY, useDiffPrefs } from './diffPrefs';
import { DiffToolbar } from './DiffToolbar';
import '../app/coreActions';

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

  it('the toolbar: Inline is pressed by default, and every pick applies and persists', async () => {
    renderPanel(targetFor(change('a.txt'), spec), text);
    expect(screen.getByRole('toolbar', { name: 'Diff options' })).toBeInTheDocument();
    await waitFor(() => expect(host.showDiff).toHaveBeenCalled());
    expect(button('Diff View')).toHaveAttribute('aria-pressed', 'true');
    expect(button('File View')).toHaveAttribute('aria-pressed', 'false');
    expect(['Hunk', 'Inline', 'Split'].map((n) => button(n).getAttribute('aria-pressed'))).toEqual(['false', 'true', 'false']);
    fireEvent.click(button('Split'));
    expect(['Hunk', 'Inline', 'Split'].map((n) => button(n).getAttribute('aria-pressed'))).toEqual(['false', 'false', 'true']);
    expect(host.setDiffPrefs).toHaveBeenLastCalledWith(expect.objectContaining({ mode: 'split' }));
    fireEvent.click(button(/Ignore whitespace/));
    fireEvent.click(button('Word wrap'));
    expect(button(/Ignore whitespace/)).toHaveAttribute('aria-pressed', 'true');
    expect(button('Word wrap')).toHaveAttribute('aria-pressed', 'true');
    expect(host.setDiffPrefs).toHaveBeenLastCalledWith({ mode: 'split', ignoreWhitespace: true, wordWrap: true, markdownView: 'rendered', htmlView: 'source', tableView: 'rendered', historyView: 'file' });
    expect(JSON.parse(localStorage.getItem(DIFF_PREFS_STORAGE_KEY)!)).toEqual({ mode: 'split', ignoreWhitespace: true, wordWrap: true, markdownView: 'rendered', htmlView: 'source', tableView: 'rendered', historyView: 'file' });
    fireEvent.click(button('Hunk'));
    expect(useDiffPrefs.getState().prefs.mode).toBe('hunk');
    // No placeholder UI; Blame | History are real buttons.
    expect(screen.queryByRole('button', { name: /Edit/ })).toBeNull();
  });

  it("the toolbar layout: File/Diff View centred; then Blame | History, prev/next, the modes and the toggles on the right", async () => {
    renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalled());
    const bar = screen.getByRole('toolbar', { name: 'Diff options' });
    const names = [...bar.querySelectorAll('button')].map((b) => b.getAttribute('aria-label') ?? b.textContent);
    expect(names).toEqual(['File View', 'Diff View', 'Blame', 'History', 'Previous change', 'Next change', 'Hunk', 'Inline', 'Split', 'Ignore whitespace', 'Word wrap']);
    expect(bar.querySelector('.diff-toolbar-end')).toContainElement(button('Previous change'));
    // Prev/next are arrow icons with a hover tooltip, like the toggles (no native title).
    for (const [name, tip] of [['Previous change', 'Previous change (Shift+F7)'], ['Next change', 'Next change (F7)']]) {
      const b = button(name);
      expect(b).not.toHaveAttribute('title');
      expect(b.querySelector('svg')).not.toBeNull();
      fireEvent.mouseEnter(b);
      expect(screen.getByRole('tooltip')).toHaveTextContent(tip);
      fireEvent.mouseLeave(b);
    }
  });

  it("the toolbar's leading slot sits at its far left, before File/Diff View; the header has none (Open in…)", () => {
    const target = targetFor(change('src/app.php'), spec);
    const store = createRepoViewStore(1, '/r', graph, fakeServices());
    const inStore = (ui: ReactNode) => render(<RepoViewContext value={store}>{ui}</RepoViewContext>);
    inStore(<DiffToolbar target={target} canDiff canStep textTools leading={<button type="button">Open in</button>} />);
    const bar = screen.getByRole('toolbar', { name: 'Diff options' });
    const slot = button('Open in');
    expect(bar.firstElementChild).toHaveClass('diff-toolbar-start');
    expect(bar.firstElementChild).toContainElement(slot);
    expect(slot.compareDocumentPosition(button('File View')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // An image diff hides the text tools, not the slot.
    inStore(<DiffToolbar target={target} canDiff canStep={false} textTools={false} leading={<button type="button">Open image</button>} />);
    expect(screen.getAllByRole('toolbar', { name: 'Diff options' })[1].firstElementChild).toContainElement(button('Open image'));
    render(<DiffHeader target={target} encoding="" onClose={() => {}} />);
    expect(document.querySelector('.diff-header-leading')).toBeNull();
    // The details header's bar box (tokens.css), so their dividers line up.
    expect(document.querySelector('.diff-header')).toHaveClass('panel-bar');
  });

  it('a rename shows the common base, then old ⇒ new with only the new name highlighted; the tooltip stacks both paths', () => {
    const target = { ...targetFor({ ...change('docs/manual.txt', 'R'), oldPath: 'docs/guide.txt' }, spec) };
    render(<DiffHeader target={target} encoding="" onClose={() => {}} />);
    const path = screen.getByTestId('diff-path');
    expect(path).toHaveTextContent(/^docs\/guide\.txt ⇒ manual\.txt$/);
    expect([...path.querySelectorAll('strong')].map((s) => s.textContent)).toEqual(['manual.txt']);
    expect(path).not.toHaveAttribute('title');
    fireEvent.mouseEnter(path);
    const lines = [...within(screen.getByRole('tooltip')).getByTestId('rename-paths').children].map((l) => l.textContent);
    expect(lines).toEqual(['docs/guide.txt', '↓', 'docs/manual.txt']);
    fireEvent.mouseLeave(path);
    // Not a rename: the full path in the tooltip.
    render(<DiffHeader target={targetFor(change('src/app.php'), spec)} encoding="" onClose={() => {}} />);
    const plain = screen.getAllByTestId('diff-path')[1];
    fireEvent.mouseEnter(plain);
    expect(screen.getByRole('tooltip')).toHaveTextContent(/^src\/app\.php$/);
  });

  it('Ignore whitespace and Word wrap are icon-only toggles, named for screen readers and in a hover tooltip', async () => {
    renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalled());
    for (const [name, tip] of [['Ignore whitespace', 'Ignore leading and trailing whitespace'], ['Word wrap', 'Word wrap']]) {
      const b = button(name);
      expect(b).toHaveTextContent(/^$/);
      expect(b.querySelector('svg')).not.toBeNull();
      expect(b).not.toHaveAttribute('title');
      fireEvent.mouseEnter(b);
      expect(screen.getByRole('tooltip')).toHaveTextContent(tip);
      fireEvent.mouseLeave(b);
      expect(screen.queryByRole('tooltip')).toBeNull();
    }
  });

  it('Previous change / Next change move through the diff; mouse-down on the toolbar never takes focus', async () => {
    renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(button('Next change')).toBeEnabled());
    expect(fireEvent.mouseDown(button('Next change'))).toBe(false);
    fireEvent.click(button('Next change'));
    fireEvent.click(button('Previous change'));
    await waitFor(() => expect(host.goToChange.mock.calls).toEqual([['next'], ['previous']]));
  });

  it('File View and Diff View switch the body; word wrap applies to both', async () => {
    const { store } = renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalled());
    fireEvent.click(button('File View'));
    expect(store.getState().diff?.view).toBe('file');
    expect(await screen.findByTestId('file-view')).toBeInTheDocument();
    await waitFor(() => expect(host.showFile).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt', text: 'b\n' })));
    expect(screen.queryByRole('button', { name: 'Next change' })).toBeNull();
    fireEvent.click(button('Word wrap'));
    expect(host.setFileWordWrap).toHaveBeenLastCalledWith(true);
    fireEvent.click(button('Diff View'));
    expect(await screen.findByTestId('text-diff')).toBeInTheDocument();
    expect(host.setDiffPrefs).toHaveBeenLastCalledWith(expect.objectContaining({ wordWrap: true }));
  });

  it('a click in the diff zone puts the keyboard in the editor; toolbar clicks do not', async () => {
    host.attachDiff.mockImplementation((el: HTMLElement) => {
      const inner = document.createElement('div');
      inner.className = 'monaco-host';
      el.appendChild(inner);
    });
    renderPanel(targetFor(change('a.txt'), spec), text);
    await waitFor(() => expect(host.showDiff).toHaveBeenCalled());
    fireEvent.click(button('Split'));
    fireEvent.click(screen.getByTestId('diff-path'));
    await waitFor(() => expect(host.focus).toHaveBeenCalledTimes(1));
    host.attachDiff.mockReset();
  });
});
