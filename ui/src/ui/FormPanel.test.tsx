import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api/client';
import { EMPTY_PROFILE, useAppState } from '../app/state';
import { useRuntime } from '../app/runtime';
import { GitflowDialog, openGitflowDialog } from '../gitflow/GitflowDialog';
import { AddRemoteDialog, closeAddRemote, openAddRemote } from '../remotes/AddRemoteDialog';
import { AddSubmoduleDialog, closeAddSubmodule, openAddSubmodule } from '../submodules/AddSubmoduleDialog';
import { CreateWorktreeDialog, openCreateWorktree } from '../worktrees/CreateWorktreeDialog';
import { placePanel } from './arm/anchor';
import { runFromMenu, setOrigin } from './arm/origin';
import { PANEL_ACTION } from './FormPanel';

const BOX = { x: 200, y: 300, left: 200, top: 300, right: 218, bottom: 318, width: 18, height: 18, toJSON: () => ({}) } as DOMRect;
const PANEL = { ...BOX, left: 0, top: 0, right: 380, bottom: 240, width: 380, height: 240 } as DOMRect;
const gitflow = { master: 'main', develop: 'develop', feature: 'feature/', release: 'release/', hotfix: 'hotfix/', versionTag: 'v' };

/** Each form: its +'s action, its title, its first field, how it opens. */
const FORMS = [
  { action: 'remote.add', title: 'Add remote', field: 'Remote URL', open: () => openAddRemote('t') },
  { action: 'worktree.create', title: 'Create worktree', field: 'New branch', open: () => openCreateWorktree({ tabId: 't', at: 'a'.repeat(40), branch: null }) },
  { action: 'gitflow.start', title: 'Start a feature', field: 'Feature name', open: () => openGitflowDialog({ kind: 'start', tabId: 't', flow: 'feature' }) },
  { action: 'submodule.add', title: 'Add submodule', field: 'Submodule URL', open: () => openAddSubmodule('t') },
];

const outside = vi.fn();
const Page = () => (
  <>
    {FORMS.map((f) => <button key={f.action} type="button" {...{ [PANEL_ACTION]: f.action }} onClick={f.open}>{`+ ${f.title}`}</button>)}
    <button type="button" onClick={outside}>elsewhere</button>
    <AddRemoteDialog /><CreateWorktreeDialog /><GitflowDialog /><AddSubmoduleDialog />
  </>
);

/** jsdom lays nothing out: the +s are at BOX, a panel is PANEL's size. */
beforeEach(() => {
  outside.mockClear();
  setOrigin(null);
  vi.spyOn(HTMLElement.prototype, 'getClientRects').mockReturnValue([BOX] as unknown as DOMRectList);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) { return this.getAttribute('role') === 'dialog' ? PANEL : BOX; });
  vi.spyOn(api, 'forgeRepoProjects').mockResolvedValue({ remotes: [], target: null } as never);
  vi.spyOn(api, 'suggestWorktreePath').mockResolvedValue('/r/quay-x');
  useAppState.setState({ profile: { ...EMPTY_PROFILE, activeTab: 't' } });
  useRuntime.setState({ tabs: {} });
  useRuntime.getState().patch('t', { repo: { id: 1, path: '/r/quay', name: 'quay', worktree: '/r/quay' }, worktree: '/r/quay', sidebar: { locals: [], remotes: [], worktrees: [], stashes: [], tags: [], submodules: {}, gitflow } } as never);
});
afterEach(() => {
  act(() => { closeAddRemote(); closeAddSubmodule(); });
  cleanup();
  vi.restoreAllMocks();
});

const panel = () => screen.queryByRole('dialog');
/** A whole click, on whatever is on top there: the panel's backdrop, then the element once it's gone. */
const clickThrough = (el: HTMLElement, at: { clientX: number; clientY: number }) => {
  fireEvent.pointerDown(screen.queryByTestId('form-panel-backdrop') ?? el, at);
  fireEvent.pointerUp(el, at);
  fireEvent.click(screen.queryByTestId('form-panel-backdrop') ?? el, at);
};
const ON_PLUS = { clientX: 209, clientY: 309 };
const OUTSIDE = { clientX: 700, clientY: 500 };

describe.each(FORMS)('$title', ({ title, field }) => {
  const plus = () => screen.getByRole('button', { name: `+ ${title}` });
  const open = async () => {
    plus().focus();
    await act(async () => { fireEvent.click(plus()); });
    return screen.getByRole('dialog', { name: title });
  };

  it('opens under its +, without a shade; Esc closes it and gives the keyboard back', async () => {
    render(<Page />);
    const p = await open();
    expect(p).toHaveStyle({ left: '200px', top: '324px' });
    expect(document.querySelector('.modal-backdrop')).toBeNull();
    expect(screen.getByLabelText(field)).toHaveFocus();
    await act(async () => { fireEvent.keyDown(window, { key: 'Escape' }); });
    expect(panel()).toBeNull();
    expect(plus()).toHaveFocus();
  });

  it('a press outside closes it with nothing typed, and reaches nothing; with something typed it stays', async () => {
    render(<Page />);
    await open();
    await act(async () => clickThrough(screen.getByRole('button', { name: 'elsewhere' }), OUTSIDE));
    expect(panel()).toBeNull();
    expect(outside).not.toHaveBeenCalled();
    await new Promise((r) => setTimeout(r, 0)); // the swallowed gesture is over
    await open();
    fireEvent.change(screen.getByLabelText(field), { target: { value: 'lantern' } });
    await act(async () => clickThrough(screen.getByRole('button', { name: 'elsewhere' }), OUTSIDE));
    expect(screen.getByLabelText(field)).toHaveValue('lantern');
    expect(outside).not.toHaveBeenCalled();
  });

  it('a second click on the + closes it, typed in or not, and does not open it again', async () => {
    render(<Page />);
    for (const typed of ['', 'lantern']) {
      await open();
      if (typed) fireEvent.change(screen.getByLabelText(field), { target: { value: typed } });
      await act(async () => clickThrough(plus(), ON_PLUS));
      expect(panel()).toBeNull();
      await new Promise((r) => setTimeout(r, 0));
    }
  });
});

describe('where a form opens', () => {
  it("from a menu's row: where the menu stood", async () => {
    render(<><Page /><div className="ctx-menu"><div role="menuitem">New branch here…</div></div></>);
    const row = screen.getByRole('menuitem');
    await act(async () => runFromMenu(row, 'pointer', () => {}, () => openCreateWorktree({ tabId: 't', at: 'b'.repeat(40), branch: null }), () => false));
    expect(panel()).toHaveStyle({ left: '200px', top: '302px' });
  });

  it("from the palette: under the section's +, else centred where the palette is", async () => {
    const { unmount } = render(<Page />);
    await act(async () => openAddSubmodule('t'));
    expect(panel()).toHaveStyle({ left: '200px', top: '324px' });
    unmount();
    act(() => closeAddSubmodule());
    render(<AddSubmoduleDialog />);
    await act(async () => openAddSubmodule('t'));
    expect(panel()).toHaveStyle({ left: `${Math.round((window.innerWidth - 380) / 2)}px`, top: `${Math.round(window.innerHeight * 0.12)}px` });
  });

  it('one at a time; another tab coming up closes it', async () => {
    render(<Page />);
    await act(async () => openAddRemote('t'));
    await act(async () => openAddSubmodule('t'));
    expect(screen.getAllByRole('dialog').map((d) => d.getAttribute('aria-label'))).toEqual(['Add submodule']);
    await act(async () => useAppState.setState({ profile: { ...EMPTY_PROFILE, activeTab: 'other' } }));
    expect(panel()).toBeNull();
  });

  it('flips above near the bottom, shifts at the side, and keeps its side as it grows', () => {
    const vp = { w: 1000, h: 800 };
    const low = { left: 900, top: 640, bottom: 658 };
    expect(placePanel(low, { w: 300, h: 100 }, vp)).toEqual({ left: 692, top: 664, above: false });
    expect(placePanel(low, { w: 300, h: 160 }, vp)).toEqual({ left: 692, top: 474, above: true });
    expect(placePanel(low, { w: 300, h: 160 }, vp, false)).toEqual({ left: 692, top: 632, above: false });
    expect(placePanel(null, { w: 300, h: 784 }, vp)).toEqual({ left: 350, top: 8, above: false });
  });
});
