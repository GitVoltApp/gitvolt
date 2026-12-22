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
/** How far a header is from its place. */
const shift = (col: string) => Number(/translateX\((.*)px\)/.exec(head(col).style.transform)?.[1] ?? 0);
const lifted = () => [...document.querySelectorAll('.graph-header-inner > .lifted')].map((c) => c.getAttribute('data-col'));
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

  it('a dragged header follows the pointer over the gap it would fill, and the rows wait for the drop', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    const before = colsOf(inner());
    const rowHtml = () => rows().map((r) => r.outerHTML).join('');
    const at = rowHtml();
    const [from, to, sha] = [left('sha'), left('message') + 20, 1200 - left('sha')];
    press('sha');
    move(from + 8);
    expect(useColumnDrag.getState().drag).toBeNull();
    move(to + 5);
    expect(lifted()).toEqual(['sha']);
    expect(shift('sha')).toBe(to - from);
    expect(['labels', 'graph', 'message', 'author', 'date'].map(shift)).toEqual([0, 0, sha, sha, sha]);
    expect(colsOf(inner())).toEqual(before);
    expect([rowHtml(), saved()]).toEqual([at, []]);
    release(to + 5);
    expect(saved()).toEqual(['labels', 'graph', 'sha', 'message', 'author', 'date', 'pipeline']);
    expect(colsOf(inner())).toEqual(['labels', 'graph', 'sha', 'message', 'author', 'date']);
    expect([shift('sha'), shift('message'), lifted()]).toEqual([0, 0, []]);
  });

  it('Branch / Tag and Graph move as one, by either header', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    press('labels');
    move(45);
    expect([shift('labels'), shift('graph'), lifted()]).toEqual([40, 40, ['labels', 'graph']]);
    move(1190);
    release(1190);
    expect(colsOf(inner())).toEqual(['message', 'author', 'date', 'sha', 'labels', 'graph']);
    press('graph', left('graph') + 5);
    release(left('graph') + 5);
    press('graph', left('graph') + 5);
    move(2);
    release(2);
    expect(saved()).toEqual([]);
  });

  it('Esc, a lost focus, a release off the header and a click move nothing', () => {
    render(<GraphView graph={graph} repoId="/r" />);
    const begin = () => {
      press('sha');
      move(5);
      expect(shift('message')).toBeGreaterThan(0);
    };
    const back = () => expect([shift('sha'), shift('message'), lifted(), useColumnDrag.getState().drag]).toEqual([0, 0, [], null]);
    begin();
    fireEvent.keyDown(document.body, { key: 'Escape' });
    back();
    release(5);
    begin();
    fireEvent.blur(window);
    back();
    release(5);
    begin();
    move(5, HEADER_H + 40);
    // No gap where a drop moves nothing.
    expect(shift('message')).toBe(0);
    release(5, HEADER_H + 40);
    back();
    press('sha');
    release(left('sha') + 6);
    back();
    expect(saved()).toEqual([]);
  });

  describe('its slides', () => {
    const ran: { col: string | null; from: string; end: () => void }[] = [];
    let reduced = false;
    beforeEach(() => {
      ran.length = 0;
      reduced = false;
      vi.stubGlobal('matchMedia', (query: string) => ({ matches: reduced && query.includes('reduce'), addEventListener() {}, removeEventListener() {} }));
      HTMLElement.prototype.animate = function (this: HTMLElement, frames: never) {
        let end = () => {};
        const finished = new Promise<void>((r) => { end = r; });
        ran.push({ col: this.getAttribute('data-col'), from: (frames as { transform: string[] }).transform[0], end });
        return { finished, cancel() {} } as never;
      };
      // Laid out: each header where the ones before it and its own transform put it.
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
        const col = this.matches('.graph-header-inner > [data-col]') && this.getAttribute('data-col');
        return col ? rect(col === 'filler' ? 1200 : left(col) + shift(col), 0, HEADER_H) : rect(0, 1200, HEADER_H);
      });
    });
    afterEach(() => {
      delete (HTMLElement.prototype as { animate?: unknown }).animate;
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    });

    it('a drop slides it into the gap, and Esc everything back, lifted until then; nothing runs after', async () => {
      render(<GraphView graph={graph} repoId="/r" />);
      const from = left('sha');
      press('sha');
      move(left('date') + 25);
      release(left('date') + 25);
      // The others are where the drag showed them: only it has a way to go.
      expect(ran.map(({ col, from }) => [col, from])).toEqual([['sha', 'translateX(20px)']]);
      expect([lifted(), saved().length]).toEqual([['sha'], 7]);
      // A press then is no drag.
      press('sha');
      move(5);
      expect(useColumnDrag.getState().drag).toBeNull();
      release(5);
      await act(async () => ran[0].end());
      expect(lifted()).toEqual([]);
      setOrder([]);
      ran.length = 0;
      press('sha');
      move(left('date') + 25);
      fireEvent.keyDown(document.body, { key: 'Escape' });
      expect(ran.map(({ col, from }) => [col, from])).toEqual([['date', `translateX(${1200 - from}px)`], ['sha', `translateX(${left('date') + 20 - from}px)`]]);
      release(5);
      await act(async () => ran.forEach((r) => r.end()));
      expect([lifted(), saved()]).toEqual([[], []]);
    });

    it('with reduced motion nothing slides', () => {
      reduced = true;
      render(<GraphView graph={graph} repoId="/r" />);
      press('sha');
      move(left('date') + 25);
      expect(shift('date')).toBeGreaterThan(0);
      release(left('date') + 25);
      expect([ran, lifted(), saved().length]).toEqual([[], [], 7]);
    });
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
