import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { fromPlan } from './model';
import { RebaseEditor } from './RebaseEditor';
import { NO_PREDICTION, editSession, editState, sessionOf, setSession } from './session';
import { reset } from './model';
import { oid, plan } from './testPlan';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useTabViews } from '../app/tabStores';
import { useMenu } from '../menu/menuStore';
import { ACTION_TIP } from './model';
import { useToast } from '../ui/toastStore';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';

vi.mock('./predict', async (orig) => ({ ...(await orig<typeof import('./predict')>()), usePrediction: () => {} }));
// Counts the rows' renders (one avatar each).
const avatars = vi.hoisted(() => ({ n: 0 }));
vi.mock('../avatars/Avatar', async (orig) => {
  const real = await orig<typeof import('../avatars/Avatar')>();
  const { createElement } = await import('react');
  return { ...real, Avatar: (p: Parameters<typeof real.Avatar>[0]) => { avatars.n++; return createElement(real.Avatar, p); } };
});
const ctx = { tabId: 't1', repoId: 1, worktree: '/r' };
const show = (over = {}) => {
  setSession('t1', { ctx, opened: { branch: 'topic', base: 'main' }, state: fromPlan(plan(over)), prediction: NO_PREDICTION, moved: null, editing: null });
  return render(<RebaseEditor tabId="t1" props={{}} close={() => {}} />);
};
const row = (c: string) => document.querySelector(`[data-irebase-row][data-oid="${oid(c)}"]`) as HTMLElement;
const key = (k: string, mods: Partial<KeyboardEventInit> = {}) => act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, ...mods })); });
const order = () => sessionOf('t1')!.state.rows.map((r) => r.summary).join('');
const move = (y: number) => act(() => { window.dispatchEvent(new MouseEvent('pointermove', { clientY: y })); });
const up = (y: number) => act(() => { window.dispatchEvent(new MouseEvent('pointerup', { clientY: y })); });
afterEach(() => setSession('t1', undefined));

describe('the interactive rebase editor', () => {
  it('shows the header, the rows newest first and the base as a read-only bottom row', () => {
    show({ merges: 2 });
    expect(screen.getByRole('heading', { name: 'Interactive Rebase' })).toBeTruthy();
    expect(screen.getByText(/Rebasing/).textContent).toBe('Rebasing topic onto main');
    expect(screen.getByRole('note').textContent).toContain('2 merge commits will be flattened into a straight line');
    expect([...document.querySelectorAll('[data-irebase-row]')].map((el) => el.getAttribute('data-oid'))).toEqual(['e', 'd', 'c', 'b', 'a'].map(oid));
    expect(document.querySelector('.irebase-base')!.textContent).toContain('Base');
  });

  it('"Also move N stacked branches" shows only with a stacked branch to move, ticked by default; off, the chip stays, locked; Undo brings it back', () => {
    const view = show({ chips: [{ branch: 'y', at: oid('d'), locked: 'checked out in /w' }] });
    expect(document.querySelector('.irebase-stacked')).toBeNull();
    view.unmount();
    show();
    const box = screen.getByRole('checkbox', { name: /Also move 1 stacked branch/ }) as HTMLInputElement;
    expect(box.closest('label')!.textContent).toBe('Also move 1 stacked branch (x)');
    expect(box.checked).toBe(true);
    fireEvent.click(box);
    expect(sessionOf('t1')!.state.moveStacked).toBe(false);
    expect(box.checked).toBe(false);
    const chip = document.querySelector('.irebase-chip-wrap[data-branch="x"] .irebase-chip')!;
    expect(chip.className).toContain('is-locked');
    expect(chip.closest('[data-irebase-row]')!.getAttribute('data-oid')).toBe(oid('b'));
    key('z', { ctrlKey: true });
    expect(sessionOf('t1')!.state.moveStacked).toBe(true);
  });

  it('the footer hints are key caps, one unbreakable item each', () => {
    show();
    const hints = [...document.querySelectorAll('.irebase-keys .irebase-hint')];
    expect(hints.map((h) => h.textContent)).toEqual(['PPick', 'RReword', 'SSquash', 'FFixup', 'DDrop', 'EEdit', 'Ctrl↑/↓Move', 'EnterMessage', 'EscCancel']);
    expect(hints[0].querySelector('kbd.sc-key')!.textContent).toBe('P');
    expect(hints[6].querySelectorAll('kbd.sc-key').length).toBe(3);
  });
  it('an action key moves the selection to the next row down; the last row and a multi-selection keep to the rules', () => {
    show();
    const acts = () => sessionOf('t1')!.state.rows.map((r) => r.action).join(',');
    const sel = () => sessionOf('t1')!.state.selected;
    fireEvent.click(row('e'));
    key('d');
    key('d');
    expect(acts()).toBe('drop,drop,pick,pick,pick');
    expect(sel()).toEqual([oid('c')]);
    // Last row: stays selected.
    fireEvent.click(row('a'));
    key('f');
    expect(sel()).toEqual([oid('a')]);
    // Several rows: all take it, then the row after the last selected one.
    fireEvent.click(row('d'));
    fireEvent.click(row('c'), { shiftKey: true });
    key('s');
    expect(sel()).toEqual([oid('b')]);
  });

  it('letters set the selected rows\' action; Ctrl+↓ moves them; a folded row shows ↓', () => {
    show();
    fireEvent.click(row('c'));
    fireEvent.click(row('d'), { ctrlKey: true });
    key('s');
    expect(sessionOf('t1')!.state.rows.filter((r) => r.action === 'squash').map((r) => r.oid)).toEqual([oid('d'), oid('c')]);
    expect(row('d').classList.contains('is-folded')).toBe(true);
    fireEvent.click(row('c'));
    fireEvent.click(row('d'), { ctrlKey: true });
    key('ArrowDown', { ctrlKey: true });
    expect(sessionOf('t1')!.state.rows.map((r) => r.summary).join('')).toBe('EBDCA');
  });

  it('Start is disabled with the first problem as its reason', () => {
    show();
    fireEvent.click(row('b'));
    key('f');
    fireEvent.click(row('a'));
    key('d');
    const start = screen.getByRole('button', { name: 'Start Rebase' });
    expect(start.getAttribute('aria-disabled')).toBe('true');
  });

  it('⚠ marks predicted conflicts; the note says when prediction is off', () => {
    show();
    act(() => editSession('t1', (s) => ({ ...s, prediction: { status: 'ready', byRow: { [oid('c')]: ['notes.txt'] }, first: oid('c'), note: null } })));
    expect(row('c').querySelector('[aria-label="Predicted conflict"]')).toBeTruthy();
    act(() => editSession('t1', (s) => ({ ...s, prediction: { status: 'off', byRow: {}, first: null, note: 'Prediction is off for ranges over 300 commits' } })));
    expect(screen.getByText('Prediction is off for ranges over 300 commits')).toBeTruthy();
  });

  it('Enter opens the message inline; Ctrl+Enter saves it and the row shows the edited dot', () => {
    show();
    fireEvent.click(row('b'));
    key('Enter');
    const summary = screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement;
    expect(summary.value).toBe('B');
    fireEvent.change(summary, { target: { value: 'B, better' } });
    fireEvent.keyDown(summary, { key: 'Enter', ctrlKey: true });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('b'))!.edited).toBe('B, better\n');
    expect(row('b').querySelector('[aria-label="Message edited"]')).toBeTruthy();
  });

  it('RefMoved: the plan is out of date, with Reload', () => {
    show();
    act(() => editSession('t1', (s) => ({ ...s, moved: 'refs/heads/topic moved' })));
    expect(screen.getByRole('alert').textContent).toContain('The plan is out of date: refs/heads/topic moved.');
    expect(screen.getByRole('button', { name: 'Reload' })).toBeTruthy();
  });

  it('Esc during a row drag puts the row back and only that: the editor stays open', () => {
    show();
    const handle = row('d').querySelector('.irebase-handle')!;
    fireEvent.pointerDown(handle, { clientY: 0, pointerId: 1, button: 0 });
    act(() => { window.dispatchEvent(new MouseEvent('pointermove', { clientY: 40 })); });
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(true);
    key('Escape');
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(false);
    expect(sessionOf('t1')).toBeDefined();
    act(() => { window.dispatchEvent(new MouseEvent('pointerup', { clientY: 40 })); });
    expect(sessionOf('t1')!.state.rows.map((r) => r.summary).join('')).toBe('EDCBA');
    // The release's click selects nothing; the next click does.
    fireEvent.click(row('b'));
    expect(sessionOf('t1')!.state.selected).toEqual([]);
    fireEvent.click(row('b'));
    expect(sessionOf('t1')!.state.selected).toEqual([oid('b')]);
    key('Escape');
    expect(sessionOf('t1')).toBeUndefined();
  });

  it('a drag slides the rows to the live slot; a move within the slot redraws only the dragged row', () => {
    show();
    // Rows 30 px high: E (the top row) dragged 40 px down lands below D.
    const rect = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 400, 30));
    const transform = (c: string) => row(c).style.transform;
    fireEvent.pointerDown(row('e').querySelector('.irebase-summary')!, { clientY: 0, pointerId: 1, button: 0 });
    rect.mockRestore();
    move(40);
    const slid = [transform('e'), row('e').style.zIndex, transform('d'), transform('c')];
    avatars.n = 0;
    move(41);
    const renders = avatars.n;
    up(41);
    fireEvent.click(row('e')); // the release's click, swallowed
    expect(slid).toEqual(['translateY(40px)', '2', 'translateY(-30px)', '']);
    expect(transform('e')).toBe('');
    expect(renders).toBe(1);
    expect(order()).toBe('DECBA');
  });

  it('a row drags from anywhere on it; a press without travel selects; its controls start no drag', () => {
    show();
    fireEvent.pointerDown(row('d').querySelector('.irebase-summary')!, { clientY: 0, pointerId: 1, button: 0 });
    move(2);
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(false);
    up(2);
    fireEvent.click(row('d').querySelector('.irebase-summary')!);
    expect(sessionOf('t1')!.state.selected).toEqual([oid('d')]);
    fireEvent.pointerDown(row('c').querySelector('.irebase-action button')!, { clientY: 0, pointerId: 1, button: 0 });
    move(40);
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(false);
    up(40);
    fireEvent.pointerDown(row('c').querySelector('[aria-label="Add a branch here"]')!, { clientY: 0, pointerId: 1, button: 0 });
    move(40);
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(false);
    up(40);
    fireEvent.pointerDown(row('c').querySelector('.avatar, .irebase-summary')!, { clientY: 0, pointerId: 1, button: 0 });
    move(40);
    expect(document.querySelector('.irebase-rows')!.classList.contains('dragging')).toBe(true);
    up(40);
    // The release's click isn't a selection.
    fireEvent.click(row('c'));
    expect(sessionOf('t1')!.state.selected).toEqual([oid('d')]);
  });

  it('the rebased branch\'s chip stays on the top row while the top commit is dragged down', () => {
    show();
    // jsdom has no layout: every row is 0 px, so any travel lands the row last.
    fireEvent.pointerDown(row('e').querySelector('.irebase-summary')!, { clientY: 0, pointerId: 1, button: 0 });
    move(40);
    expect(row('e').querySelector('.irebase-chip.is-rebased')).toBeNull();
    expect(row('d').querySelector('.irebase-chip.is-rebased')!.textContent).toBe('topic');
    up(40);
    fireEvent.click(row('e')); // the release's click, swallowed
    expect(order()).toBe('DCBAE');
    expect(row('d').querySelector('.irebase-chip.is-rebased')!.textContent).toBe('topic');
  });

  it('Undo / Redo (buttons and Ctrl+Z / Ctrl+Shift+Z) step through plan changes, Reset included; the selection is no step', () => {
    show();
    const undo = screen.getByRole('button', { name: 'Undo plan change' });
    const redo = screen.getByRole('button', { name: 'Redo plan change' });
    expect(undo.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(row('c'));
    expect(undo.getAttribute('aria-disabled')).toBe('true');
    key('d');
    fireEvent.click(row('c'));
    key('ArrowDown', { ctrlKey: true });
    expect(order()).toBe('EDBCA');
    act(() => editState('t1', reset));
    expect(order()).toBe('EDCBA');
    key('z', { ctrlKey: true });
    expect(order()).toBe('EDBCA');
    fireEvent.click(undo);
    expect(order()).toBe('EDCBA');
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('c'))!.action).toBe('drop');
    key('z', { ctrlKey: true });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('c'))!.action).toBe('pick');
    expect(undo.getAttribute('aria-disabled')).toBe('true');
    key('Z', { ctrlKey: true, shiftKey: true });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('c'))!.action).toBe('drop');
    fireEvent.click(redo);
    expect(order()).toBe('EDBCA');
    // A new change clears Redo; Undo leaves the selection as it is.
    fireEvent.click(row('a'));
    fireEvent.click(undo);
    expect(sessionOf('t1')!.state.selected).toEqual([oid('a')]);
    key('d');
    expect(redo.getAttribute('aria-disabled')).toBe('true');
  });

  it('Ctrl+Z in the message editor is the text box\'s own undo, not the plan\'s', () => {
    show();
    fireEvent.click(row('b'));
    key('d');
    fireEvent.click(row('b'));
    key('Enter');
    const summary = screen.getByRole('textbox', { name: 'Commit summary' });
    fireEvent.keyDown(summary, { key: 'z', ctrlKey: true });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('b'))!.action).toBe('drop');
  });

  it('while a message editor is open, Undo / Redo are disabled ("Finish editing the message first") and its draft stays', () => {
    show();
    fireEvent.click(row('b'));
    key('d');
    fireEvent.click(row('b'));
    key('Enter');
    const summary = screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement;
    fireEvent.change(summary, { target: { value: 'B, draft' } });
    const undo = screen.getByRole('button', { name: 'Undo plan change' });
    const redo = screen.getByRole('button', { name: 'Redo plan change' });
    expect(undo.getAttribute('aria-disabled')).toBe('true');
    expect(redo.getAttribute('aria-disabled')).toBe('true');
    fireEvent.mouseEnter(undo);
    expect(screen.getByRole('tooltip').textContent).toBe('Finish editing the message first');
    fireEvent.click(undo);
    // Focus gone from the text box (on the body): Ctrl+Z still doesn't undo under the open editor.
    key('z', { ctrlKey: true });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('b'))!.action).toBe('drop');
    expect(sessionOf('t1')!.editing).toBe(oid('b'));
    expect((screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement).value).toBe('B, draft');
    fireEvent.keyDown(summary, { key: 'Enter', ctrlKey: true });
    expect(undo.getAttribute('aria-disabled')).toBe('false');
  });

  it('the selected row shows in the details panel (the tab\'s selection); the base row shows the base', () => {
    const grow = (c: string): RowPayload => ({ id: oid(c), kind: 'commit', lane: 0, color: 0, segments: [], summary: c, bodyFirstLine: '', authorName: 'Ada', authorEmail: 'ada@example.com', authorTime: 1, committerTime: 1, parents: [], mrRefs: [], wip: null });
    const graph: GraphPayload = { rows: ['e', 'd', 'c', 'b', 'a', '0'].map(grow), labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/topic', target: oid('e'), detached: false, unborn: false }, truncated: false, worktrees: [] };
    const store = createRepoViewStore(1, '/r', graph, fakeServices());
    useTabViews.setState({ views: { t1: { repo: 1, services: fakeServices(), store } } });
    const shown = () => { const sel = store.getState().selection; return sel.kind === 'commit' ? sel.id : sel.kind; };
    show();
    fireEvent.click(row('c'));
    expect(shown()).toBe(oid('c'));
    key('ArrowDown');
    expect(shown()).toBe(oid('b'));
    // A Ctrl+click adds a row: that one shows; a Shift range shows its far end.
    fireEvent.click(row('d'), { ctrlKey: true });
    expect(shown()).toBe(oid('d'));
    fireEvent.click(row('a'), { shiftKey: true });
    expect(shown()).toBe(oid('a'));
    const base = document.querySelector('.irebase-base')!;
    expect(base.getAttribute('aria-selected')).toBe('false');
    fireEvent.click(base);
    expect(shown()).toBe(oid('0'));
    expect(sessionOf('t1')!.state.selected).toEqual([]);
    expect(base.getAttribute('aria-selected')).toBe('true');
    fireEvent.click(row('e'));
    expect(shown()).toBe(oid('e'));
    expect(base.getAttribute('aria-selected')).toBe('false');
    useTabViews.setState({ views: {} });
  });

  it('the ⚠ sits just left of the action dropdown, in a slot every row has', () => {
    show();
    act(() => editSession('t1', (s) => ({ ...s, prediction: { status: 'ready', byRow: { [oid('c')]: ['notes.txt'] }, first: oid('c'), note: null } })));
    for (const c of ['c', 'd']) {
      const cells = [...row(c).children].map((el) => String(el.getAttribute('class')).split(' ')[0]);
      expect(cells.indexOf('irebase-conflict')).toBe(cells.indexOf('irebase-action') - 1);
    }
    expect(row('c').querySelector('.irebase-conflict [aria-label="Predicted conflict"]')).toBeTruthy();
    expect(row('d').querySelector('.irebase-conflict')!.childElementCount).toBe(0);
  });

  it('the open list explains each action; choosing Reword opens the row\'s message, focused, caret at its end', () => {
    show();
    fireEvent.click(row('c').querySelector('.irebase-action button')!);
    const rows = useMenu.getState().rows!;
    expect(rows.map((r) => r.kind === 'action' && [r.label, r.tooltip])).toEqual([
      ['Pick', ACTION_TIP.pick], ['Reword', ACTION_TIP.reword], ['Squash', ACTION_TIP.squash],
      ['Fixup', ACTION_TIP.fixup], ['Drop', ACTION_TIP.drop], ['Edit', ACTION_TIP.edit],
    ]);
    expect(ACTION_TIP.fixup).toBe('Fold into the commit below, keeping only its message.');
    act(() => { const r = rows[1]; if (r.kind === 'action') r.run(); useMenu.getState().close(); });
    expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('c'))!.action).toBe('reword');
    expect(sessionOf('t1')!.editing).toBe(oid('c'));
    const summary = screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement;
    expect(document.activeElement).toBe(summary);
    expect(summary.selectionStart).toBe(summary.value.length);
    expect(summary.selectionEnd).toBe(summary.value.length);
  });

  it('the r key on one row opens its message too', () => {
    show();
    fireEvent.click(row('b'));
    key('r');
    expect(sessionOf('t1')!.editing).toBe(oid('b'));
    expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Commit summary' }));
  });

  it('Save keeps the new message; Cancel and Esc close it with the previous one', () => {
    show();
    const edited = () => sessionOf('t1')!.state.rows.find((r) => r.oid === oid('b'))!.edited;
    const button = (cls: string) => row('b').querySelector<HTMLElement>(`.irebase-message-actions .${cls}`)!;
    fireEvent.click(row('b'));
    key('Enter');
    fireEvent.change(screen.getByRole('textbox', { name: 'Commit summary' }), { target: { value: 'B, dropped' } });
    expect(button('commit-neutral').textContent).toBe('Cancel');
    fireEvent.click(button('commit-neutral'));
    expect(sessionOf('t1')!.editing).toBeNull();
    expect(edited()).toBeNull();
    key('Enter');
    const summary = screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement;
    expect(summary.value).toBe('B');
    fireEvent.change(summary, { target: { value: 'B, escaped' } });
    fireEvent.keyDown(summary, { key: 'Escape' });
    expect(sessionOf('t1')!.editing).toBeNull();
    expect(edited()).toBeNull();
    key('Enter');
    fireEvent.change(screen.getByRole('textbox', { name: 'Commit summary' }), { target: { value: 'B, saved' } });
    expect(button('commit-positive').textContent).toBe('Save');
    fireEvent.click(button('commit-positive'));
    expect(sessionOf('t1')!.editing).toBeNull();
    expect(edited()).toBe('B, saved\n');
    // The editor's clicks don't change the selection.
    expect(sessionOf('t1')!.state.selected).toEqual([oid('b')]);
  });

  it('the bottom row\'s Squash and Fixup are greyed with the reason; S and F on it do nothing and say why', () => {
    show();
    fireEvent.click(row('a').querySelector('.irebase-action button')!);
    const rows = useMenu.getState().rows!;
    expect(rows.map((r) => r.kind === 'action' && [r.label, r.disabledReason])).toEqual([
      ['Pick', undefined], ['Reword', undefined], ['Squash', 'Nothing below to fold into'],
      ['Fixup', 'Nothing below to fold into'], ['Drop', undefined], ['Edit', undefined],
    ]);
    act(() => useMenu.getState().close());
    fireEvent.click(row('b').querySelector('.irebase-action button')!);
    expect(useMenu.getState().rows!.every((r) => r.kind !== 'action' || !r.disabledReason)).toBe(true);
    act(() => useMenu.getState().close());
    fireEvent.click(row('a'));
    for (const k of ['s', 'f']) {
      useToast.getState().dismiss();
      key(k);
      expect(sessionOf('t1')!.state.rows.find((r) => r.oid === oid('a'))!.action).toBe('pick');
      expect(useToast.getState().message).toBe('Nothing below to fold into');
    }
  });

  it('select all then S squashes the entire branch: the bottom row becomes Reword, opens with the combined message', () => {
    show();
    fireEvent.click(row('e'));
    fireEvent.click(row('a'), { shiftKey: true });
    key('s');
    const s = sessionOf('t1')!;
    expect(s.state.rows.map((r) => r.action)).toEqual(['squash', 'squash', 'squash', 'squash', 'reword']);
    expect(s.editing).toBe(oid('a'));
    expect((screen.getByRole('textbox', { name: 'Commit summary' }) as HTMLInputElement).value).toBe('A');
    expect(screen.getByRole('button', { name: 'Start Rebase' }).getAttribute('aria-disabled')).toBe('false');
  });

  it('select all then F: the bottom row stays Pick and no message editor opens', () => {
    show();
    fireEvent.click(row('e'));
    fireEvent.click(row('a'), { shiftKey: true });
    key('f');
    expect(sessionOf('t1')!.state.rows.map((r) => r.action)).toEqual(['fixup', 'fixup', 'fixup', 'fixup', 'pick']);
    expect(sessionOf('t1')!.editing).toBeNull();
  });

  it('moving a Squash row to the bottom keeps the problem and the blocked Start', () => {
    show();
    act(() => editState('t1', (x) => ({ ...x, rows: [...x.rows.slice(1), { ...x.rows[0], action: 'squash' as const }] })));
    expect(screen.getByRole('button', { name: 'Start Rebase' }).getAttribute('aria-disabled')).toBe('true');
    expect(sessionOf('t1')!.state.rows.at(-1)!.action).toBe('squash');
  });
});
