import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { useRuntime } from '../app/runtime';
import { EMPTY_PROFILE, useAppState } from '../app/state';
import { useTabViews } from '../app/tabStores';
import { createRepoViewStore } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { setOrigin } from '../ui/arm/origin';
import { useToast } from '../ui/toastStore';
import { NameBoxField, NameBoxHost } from './NameBox';
import { askedFrom, openNameBox, useNameBox, type NamePlace, type NameSpec } from './store';

const [A, B] = ['a'.repeat(40), 'b'.repeat(40)];
const row = (id: string): RowPayload => ({ id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id, bodyFirstLine: '', authorName: '', authorEmail: '', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null });
const graph = { rows: [row(A), row(B)], labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, worktrees: [] } as unknown as GraphPayload;
const FLOAT: NamePlace = { kind: 'float', from: { el: null, rect: null } };
const nextFrame = () => act(async () => { await new Promise((r) => requestAnimationFrame(() => r(null))); });
const box = () => useNameBox.getState().box;

beforeEach(() => {
  useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null }], activeTab: 't' } });
  const store = createRepoViewStore(1, '/r', graph, fakeServices());
  useTabViews.setState({ views: { t: { repo: 1, services: fakeServices(), store } as never } });
  useToast.setState({ message: null });
  setOrigin(null);
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  useNameBox.setState({ box: null });
  useTabViews.setState({ views: {} });
  useRuntime.setState({ tabs: {} });
});

/** A box over a button that had the keyboard. */
function show(over: Partial<NameSpec> = {}, place = FLOAT) {
  render(<><button type="button">elsewhere</button><NameBoxHost />{place.kind !== 'float' && <NameBoxField />}</>);
  const elsewhere = screen.getByRole('button', { name: 'elsewhere' });
  act(() => elsewhere.focus());
  const submit = vi.fn<NameSpec['submit']>(async () => {});
  const spec: NameSpec = { title: 'Rename old', label: 'New name', placeholder: 'enter branch name', hint: 'Enter: rename · Esc: cancel', initial: 'old', validate: (v) => (v.includes(' ') ? 'No spaces' : null), submit, ...over };
  act(() => { openNameBox('t', place, spec); });
  return { elsewhere, submit, input: screen.getByRole<HTMLInputElement>('textbox', { name: spec.label }) };
}

describe('the box', () => {
  it('has the keyboard and its text selected, says what it names, and Esc gives the keyboard back', () => {
    const { elsewhere, input } = show();
    expect(screen.getByRole('dialog', { name: 'Rename old' })).toContainElement(input);
    expect(input).toHaveFocus();
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, 3]);
    expect(screen.getByText('Enter: rename · Esc: cancel')).toBeInTheDocument();
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(box()).toBeNull();
    expect(elsewhere).toHaveFocus();
  });
  it('checks the name as it\'s typed; Enter does nothing with an error, and closes it on the name it had', () => {
    const { input, submit } = show();
    expect(screen.queryByRole('alert')).toBeNull();
    fireEvent.change(input, { target: { value: 'a b' } });
    expect(screen.getByRole('alert')).toHaveTextContent('No spaces');
    fireEvent.keyDown(input, { key: 'Enter' });
    fireEvent.change(input, { target: { value: '' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(box()).not.toBeNull();
    fireEvent.change(input, { target: { value: 'old' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(box()).toBeNull();
    expect(submit).not.toHaveBeenCalled();
  });
  it('left with nothing typed it goes; a typed name stays, unwritten', async () => {
    const { elsewhere, submit } = show();
    act(() => elsewhere.focus());
    await nextFrame();
    expect(box()).toBeNull();
    cleanup();
    const again = show();
    fireEvent.change(again.input, { target: { value: 'topic' } });
    act(() => again.elsewhere.focus());
    await nextFrame();
    expect(box()).toMatchObject({ value: 'topic', keys: null });
    expect(submit).not.toHaveBeenCalled();
    expect(again.submit).not.toHaveBeenCalled();
  });
  it('in its panel, a press outside closes it with nothing typed, and leaves it the keyboard with something', () => {
    const { input } = show();
    const outside = () => fireEvent.pointerDown(screen.getByTestId('form-panel-backdrop'));
    fireEvent.change(input, { target: { value: 'topic' } });
    outside();
    expect(input).toHaveFocus();
    fireEvent.change(input, { target: { value: 'old' } });
    outside();
    expect(box()).toBeNull();
  });
  it('a blur it gets straight back, and the window losing focus (switching apps), keep it', async () => {
    const { input } = show();
    act(() => { input.blur(); input.focus(); });
    await nextFrame();
    expect(box()).not.toBeNull();
    vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    act(() => input.blur());
    await nextFrame();
    expect(box()).not.toBeNull();
  });
  it('a failed write is said in it with what was typed, until something\'s typed', async () => {
    let handled: boolean[] = [];
    const { input } = show({
      submit: async (_, __, b) => {
        handled = [
          b.handle({ kind: 'IndexLocked', message: 'The index is locked', commandId: null, stderr: null }),
          b.handle({ kind: 'InvalidInput', message: 'A branch named topic already exists', commandId: null, stderr: null }),
        ];
      },
    });
    fireEvent.change(input, { target: { value: 'topic' } });
    await act(async () => { fireEvent.keyDown(input, { key: 'Enter' }); });
    expect(screen.getByRole('alert')).toHaveTextContent('A branch named topic already exists');
    expect(handled).toEqual([false, true]);
    expect(input).toHaveValue('topic');
    expect(box()?.busy).toBe(false);
    fireEvent.change(input, { target: { value: 'topic2' } });
    expect(screen.queryByRole('alert')).toBeNull();
  });
  it('once it\'s gone, its write\'s failure is the toast\'s, and success leaves a newer box alone', async () => {
    let write!: Parameters<NameSpec['submit']>[2];
    const { input } = show({ submit: (_, __, b) => { write = b; return new Promise(() => {}); } });
    fireEvent.change(input, { target: { value: 'topic' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(input).toHaveAttribute('readonly');
    fireEvent.keyDown(input, { key: 'Escape' });
    expect(write.handle({ kind: 'Other', message: 'no', commandId: null, stderr: null })).toBe(false);
    act(() => { openNameBox('t', FLOAT, box()?.spec ?? { title: 'Create a file', label: 'New file path', placeholder: '', hint: '', validate: () => null, submit: async () => {} }); });
    act(() => write.kept());
    expect(box()?.spec.title).toBe('Create a file');
  });
  it('one at a time: another takes its place, and the keyboard still goes back to what had it', () => {
    const { elsewhere } = show();
    act(() => { openNameBox('t', FLOAT, { title: 'Create a file', label: 'New file path', placeholder: '', hint: '', validate: () => null, submit: async () => {} }); });
    expect(screen.getAllByRole('textbox')).toHaveLength(1);
    fireEvent.keyDown(screen.getByRole('textbox', { name: 'New file path' }), { key: 'Escape' });
    expect(elsewhere).toHaveFocus();
  });
});

describe('a refresh while typing', () => {
  const read = () => act(() => useRuntime.setState({ tabs: { t: { sidebar: {}, graph: {} } as never } }));
  it('keeps what\'s typed and follows the commit to its new row, off the graph to a panel', () => {
    let at: string | null = A;
    const { input } = show({ at: () => at, gone: 'old no longer exists: nothing was renamed' }, { kind: 'row', rowId: A });
    fireEvent.change(input, { target: { value: 'topic' } });
    at = B;
    read();
    expect(box()).toMatchObject({ value: 'topic', place: { kind: 'row', rowId: B } });
    at = 'c'.repeat(40);
    read();
    expect(box()).toMatchObject({ value: 'topic', place: FLOAT });
    at = null;
    read();
    expect(box()).toBeNull();
    expect(useToast.getState().message).toBe('old no longer exists: nothing was renamed');
  });
  it('the old name going while its write runs is no news', () => {
    let at: string | null = A;
    const { input } = show({ at: () => at, gone: 'gone', submit: () => new Promise(() => {}) });
    fireEvent.change(input, { target: { value: 'topic' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    at = null;
    read();
    expect(box()).not.toBeNull();
    expect(useToast.getState().message).toBeNull();
  });
});

describe('askedFrom', () => {
  const origin = (html: string, over = {}) => {
    document.body.innerHTML = html;
    const el = document.querySelector<HTMLElement>('button')!;
    el.getClientRects = () => [1] as never;
    el.getBoundingClientRect = () => new DOMRect(10, 20, 30, 40);
    setOrigin({ el, rect: null, via: 'pointer', control: true, holds: 0, ...over });
  };
  afterEach(() => { document.body.innerHTML = ''; });
  it('a button\'s box, the menu\'s place, and nothing for the keyboard or the palette', () => {
    origin('<button></button>');
    expect(askedFrom().rect?.bottom).toBe(60);
    origin('<button></button>', { via: 'key', control: false });
    expect(askedFrom()).toEqual({ el: null, rect: null });
    origin('<div role="dialog"><button></button></div>');
    expect(askedFrom()).toEqual({ el: null, rect: null });
    origin('<div class="ctx-menu"><button></button></div>', { menu: { close() {} } });
    expect(askedFrom()).toMatchObject({ el: null, rect: { left: 0, top: -4 } });
  });
});
