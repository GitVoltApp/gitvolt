import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';

vi.mock('../api/client', async (orig) => ({ ...(await orig<object>()), api: { saveSettings: vi.fn(async () => null), saveProfile: vi.fn(async () => null) } }));
vi.mock('../avatars/Avatar', () => ({ Avatar: () => null }));

import { DEFAULT_SETTINGS, useAppState } from '../app/state';
import { useMenu } from '../menu/menuStore';
import { useColumnDrag } from './columnDrag';
import { DEFAULT_COLUMN_PREFS, useColumnPrefs } from './columns';
import { GraphView } from './GraphView';

const HEADER_H = 24;
const rect = (left: number, width: number, height: number) => ({ left, top: 0, right: left + width, bottom: height, width, height, x: left, y: 0, toJSON: () => ({}) }) as DOMRect;

beforeAll(() => {
  HTMLCanvasElement.prototype.getContext = (() => null) as never;
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, value: 1200 });
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 600 });
  const real = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
    return this.matches('.graph-header, .graph-header-inner') ? rect(0, 1200, HEADER_H) : real.call(this);
  };
});

const commit = { lane: 0, color: 0, segments: [], bodyFirstLine: '', authorName: 'Ada Lovelace', authorEmail: 'ada@example.com', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null };
const graph: GraphPayload = {
  rows: [
    { ...commit, id: 'wip:/r', kind: 'wip', summary: '', wip: { worktreePath: '/r', worktreeName: null, modified: 1, added: 0, deleted: 0, renamed: 0, conflicted: 0 } },
    { ...commit, id: 'a'.repeat(40), kind: 'commit', summary: 'Second' },
    { ...commit, id: 'collapsed:x', kind: 'collapsed', summary: '', collapsed: { key: 'x', branch: 'dock', count: 4, authors: 2 } },
  ] as never,
  labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: 'a'.repeat(40), detached: false, unborn: false }, truncated: false, worktrees: [],
};

const saved = () => useAppState.getState().settings.columnOrder;
const setOrder = (columnOrder: string[]) => act(() => useAppState.setState((s) => ({ settings: { ...s.settings, columnOrder } })));
const colsOf = (el: Element) => [...el.children].map((c) => c.getAttribute('data-col')).filter((c) => c && c !== 'filler');
const inner = () => document.querySelector('.graph-header-inner')!;
const head = (col: string) => document.querySelector<HTMLElement>(`.graph-header [data-col="${col}"]`)!;
const rows = () => [...document.querySelectorAll('.graph-row')];
const left = (col: string) => {
  let x = 0;
  for (const c of inner().children) {
    if (c.getAttribute('data-col') === col) return x;
    x += parseFloat((c as HTMLElement).style.width) || 0;
  }
  throw new Error(col);
};
const line = () => screen.queryByTestId('col-drop-line');
const press = (col: string, x = left(col) + 5) => fireEvent.pointerDown(head(col), { button: 0, clientX: x, clientY: 10 });
const move = (x: number, y = 10) => fireEvent.pointerMove(window, { clientX: x, clientY: y });
const release = (x: number, y = 10) => fireEvent.pointerUp(window, { clientX: x, clientY: y });

beforeEach(() => {
  useColumnPrefs.getState().reset();
  useAppState.setState({ settings: { ...DEFAULT_SETTINGS } });
});
afterEach(() => act(() => useMenu.getState().close()));

describe("the graph's column order", () => {
  it('the header, the rows and the canvas follow it, in every kind of row', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    expect(colsOf(inner())).toEqual(['labels', 'graph', 'message', 'author', 'date', 'sha']);
    expect(colsOf(rows()[0])).toEqual(['labels', 'graph', 'message', 'sha']);
    setOrder(['sha', 'author', 'message', 'date', 'labels', 'graph']);
    const order = ['sha', 'author', 'message', 'date', 'labels', 'graph'];
    expect(colsOf(inner())).toEqual(order);
    expect(colsOf(rows()[1])).toEqual(order);
    expect(colsOf(rows()[2])).toEqual(order);
    // The WIP row's message runs over Date, right after it; Author, before it, is blank.
    expect(colsOf(rows()[0])).toEqual(['sha', 'author', 'message', 'labels', 'graph']);
    expect(rows()[0].querySelector('[data-col="author"]')).toBeEmptyDOMElement();
    const width = (el: Element, col: string) => parseFloat(el.querySelector<HTMLElement>(`[data-col="${col}"]`)!.style.width);
    expect(width(rows()[0], 'message')).toBe(width(rows()[1], 'message') + width(rows()[1], 'date'));
    expect(document.querySelector<HTMLElement>('.graph-canvas')!.style.left).toBe(`${left('graph')}px`);
  });

  it('a header dragged past the middle of another lands beside it; until the drop only a line and a faded header show it', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    const before = colsOf(inner());
    press('sha');
    move(left('sha') + 3);
    expect(useColumnDrag.getState().drag).toBeNull();
    move(left('message') + 20);
    expect(line()).toHaveStyle({ left: `${left('message') - 1}px` });
    expect(head('sha')).toHaveClass('is-moving');
    expect(colsOf(inner())).toEqual(before);
    expect(saved()).toEqual([]);
    release(left('message') + 20);
    expect(line()).toBeNull();
    expect(saved()).toEqual(['labels', 'graph', 'pipeline', 'sha', 'message', 'author', 'date']);
    expect(colsOf(inner())).toEqual(['labels', 'graph', 'sha', 'message', 'author', 'date']);
  });

  it('Branch / Tag and Graph move as one, by either header', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    press('labels');
    move(1190);
    expect(head('labels')).toHaveClass('is-moving');
    expect(head('graph')).toHaveClass('is-moving');
    release(1190);
    expect(colsOf(inner())).toEqual(['message', 'author', 'date', 'sha', 'labels', 'graph']);
    press('graph', left('graph') + 5);
    release(left('graph') + 5);
    press('graph', left('graph') + 5);
    move(2);
    release(2);
    expect(saved()).toEqual([]);
  });

  it('Esc, a release off the header and a click move nothing', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    press('sha');
    move(5);
    expect(line()).not.toBeNull();
    fireEvent.keyDown(document.body, { key: 'Escape' });
    expect(line()).toBeNull();
    release(5);
    press('sha');
    move(5);
    move(5, HEADER_H + 40);
    expect(line()).toBeNull();
    release(5, HEADER_H + 40);
    press('sha');
    release(left('sha') + 6);
    expect(saved()).toEqual([]);
    expect(useColumnDrag.getState().drag).toBeNull();
  });

  it('a press on a resize handle is its own, and after a move it resizes its own column', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    setOrder(['date', 'labels', 'graph']);
    const handle = screen.getByTestId('resize-date');
    expect(head('date')).toContainElement(handle);
    fireEvent.pointerDown(handle, { button: 0, clientX: 170, clientY: 10, pointerId: 1 });
    fireEvent.pointerMove(handle, { clientX: 200, clientY: 10, pointerId: 1 });
    fireEvent.pointerUp(handle, { clientX: 200, clientY: 10, pointerId: 1 });
    expect(useColumnPrefs.getState().prefs).toEqual({ ...DEFAULT_COLUMN_PREFS, date: 200 });
    expect(useColumnDrag.getState().drag).toBeNull();
    expect(saved()).toEqual(['date', 'labels', 'graph']);
  });

  it("an inline editor in a last column stays in the table, what's under it too", () => {
    const editor = { rowId: 'a'.repeat(40), render: () => <input /> };
    render(<GraphView graph={graph} repoId="/r" rowEditor={editor as never} />);
    const at = () => document.querySelector<HTMLElement>('.row-editor')!;
    expect([at().style.left, at().className]).toEqual(['4px', 'row-editor']);
    act(() => useColumnPrefs.setState((s) => ({ prefs: { ...s.prefs, labels: 80 } })));
    setOrder(['message', 'author', 'date', 'sha', 'labels', 'graph']);
    expect(left('graph') + 64).toBe(1200);
    // 200 px wide where 144 are left.
    expect([at().style.left, at().style.width, at().className]).toEqual(['996px', '200px', 'row-editor at-end']);
  });

  it("the header's menu moves the column under the pointer, and puts the default order back", () => {
    render(<GraphView graph={graph} repoId="/r" />);
    const open = (el: Element) => {
      fireEvent.contextMenu(el);
      return useMenu.getState().rows!.flatMap((r) => (r.kind === 'action' ? [r] : []));
    };
    const row = (el: Element, label: string) => open(el).find((r) => r.label === label);
    expect(row(head('sha'), 'Move right')?.disabledReason).toBe('Nothing is right of the SHA column');
    expect(row(head('labels'), 'Move left')?.disabledReason).toBe('Nothing is left of the Branch / Tag and Graph columns');
    expect(row(head('sha'), 'Reset column order')).toBeUndefined();
    act(() => { void row(head('sha'), 'Move left')!.run(); });
    expect(colsOf(inner())).toEqual(['labels', 'graph', 'message', 'author', 'sha', 'date']);
    act(() => { void row(head('sha'), 'Reset column order')!.run(); });
    expect(saved()).toEqual([]);
    // Past the last column there's nothing to move.
    expect(row(document.querySelector('.graph-header [data-col="filler"]')!, 'Move left')).toBeUndefined();
  });
});
