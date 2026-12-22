import { describe, expect, it } from 'vitest';
import { allocateColumns, type HideableColumn } from './columns';
import { DEFAULT_COLUMN_ORDER, dropAt, moveItem, placeColumns, putBeside, readOrder, savedOrder, stepItem, underWip, wipWidth, type Column, type ColumnOrder } from './columnOrder';

// The native app's cases (crates/gitvolt-gpui/src/model/order.rs), so both read a file alike.
const DEFAULT = 'labels graph pipeline message author date sha';
const read = (saved: unknown) => readOrder(saved).join(' ');
const columns = (hidden: HideableColumn[] = [], order: ColumnOrder = DEFAULT_COLUMN_ORDER) =>
  placeColumns(allocateColumns({ labels: 200, graph: 66, author: 160, date: 170, sha: 60 }, 1400, new Set(hidden)), order);

describe('reading the order', () => {
  it('a damaged one is read for what it says', () => {
    for (const v of [undefined, null, [], 'sha', { sha: 1 }, [1, null, 'later', 'toString']]) expect(read(v)).toBe(DEFAULT);
    expect(read(['pipeline', 'labels', 'graph', 'sha', 'message', 'author', 'date'])).toBe('pipeline labels graph sha message author date');
    // Unknown and repeated names.
    expect(read(['sha', 'later', 'sha', 'graph', 'SHA'])).toBe('sha labels graph pipeline message author date');
    // A missing one after the one it follows by default.
    expect(read(['date', 'message', 'graph'])).toBe('date sha message author labels graph pipeline');
    expect(read(['author'])).toBe(DEFAULT);
    // The pair, rejoined where Graph is; where Branch / Tag is without it.
    expect(read(['labels', 'pipeline', 'message', 'graph', 'author', 'date', 'sha'])).toBe('pipeline message labels graph author date sha');
    expect(read(['pipeline', 'labels', 'message'])).toBe('pipeline labels graph message author date sha');
  });

  it('the default order is kept as none, and another reads back', () => {
    expect(savedOrder(DEFAULT_COLUMN_ORDER)).toEqual([]);
    const o = putBeside(DEFAULT_COLUMN_ORDER, 'pipeline', 'graph', false);
    expect(savedOrder(o)).toEqual(['pipeline', 'labels', 'graph', 'message', 'author', 'date', 'sha']);
    expect(readOrder(savedOrder(o))).toEqual(o);
    expect(savedOrder(putBeside(o, 'pipeline', 'graph', true))).toEqual([]);
  });
});

describe('moving a column', () => {
  it('puts it beside another, the pair as one', () => {
    const d = DEFAULT_COLUMN_ORDER;
    expect(putBeside(d, 'sha', 'message', false).join(' ')).toBe('labels graph pipeline sha message author date');
    expect(putBeside(d, 'graph', 'date', true).join(' ')).toBe('pipeline message author date labels graph sha');
    expect(putBeside(d, 'author', 'message', true)).toEqual(d);
    expect(putBeside(d, 'author', 'author', true)).toEqual(d);
    expect(moveItem(d, 0, 5).join(' ')).toBe('pipeline message author date sha labels graph');
    expect(moveItem(moveItem(d, 0, 5), 5, 0)).toEqual(d);
  });

  it('a drop lands on the near side of what it is over, never inside the pair', () => {
    const c = columns();
    const pair = c.labels + c.graph;
    expect(dropAt(c, 'sha', 5)).toEqual({ onto: 'graph', after: false, line: 0 });
    // Over the boundary of the pair's two: past the pair's middle, after both.
    expect(dropAt(c, 'sha', c.labels)).toEqual({ onto: 'pipeline', after: false, line: pair });
    expect(dropAt(c, 'sha', 1399)).toBeNull();
    expect(dropAt(c, 'sha', c.left.sha - 1)).toBeNull();
    expect(dropAt(c, 'graph', 1399)).toEqual({ onto: 'sha', after: true, line: 1400 });
    expect(dropAt(c, 'graph', 150)).toBeNull();
  });

  it('a hidden column keeps its place and is passed unseen', () => {
    const c = columns(['pipeline', 'author']);
    expect(stepItem(c, 'date', false)!.join(' ')).toBe('labels graph pipeline date message author sha');
    expect(stepItem(c, 'message', false)!.join(' ')).toBe('message labels graph pipeline author date sha');
    // First is first, and last last, whatever is hidden there.
    expect(stepItem(columns(['pipeline'], readOrder(['pipeline', 'graph', 'message'])), 'message', false)!.join(' ')).toBe('message pipeline labels graph author date sha');
    expect(dropAt(columns(['sha']), 'graph', 1399)).toEqual({ onto: 'sha', after: true, line: 1400 });
    // Branch / Tag goes along, hidden.
    const hidden = columns(['labels']);
    expect(stepItem(hidden, 'graph', true)!.join(' ')).toBe('pipeline labels graph message author date sha');
    expect([stepItem(hidden, 'graph', false), stepItem(hidden, 'sha', true)]).toEqual([null, null]);
  });
});

describe('the placed columns', () => {
  it('start where the order puts them', () => {
    expect(columns().left).toMatchObject({ labels: 0, graph: 200, pipeline: 266, message: 292 });
    const c = columns([], readOrder(['pipeline', 'labels', 'graph', 'sha', 'message']));
    expect(c.left).toMatchObject({ pipeline: 0, labels: 26, graph: 226, sha: 292, message: 292 + c.sha });
  });

  it("a WIP row's message takes the author and date cells right after it", () => {
    const wip = (order: Column[], hidden: HideableColumn[] = []) => {
      const c = columns(hidden, readOrder(order));
      return [underWip(c, 'author'), underWip(c, 'date'), wipWidth(c) - c.message];
    };
    expect(wip([])).toEqual([true, true, 330]);
    expect(wip(['author', 'message', 'date'])).toEqual([false, true, 170]);
    expect(wip(['message', 'sha', 'author', 'date'])).toEqual([false, false, 0]);
    // A hidden column between them is in no one's way.
    expect(wip(['message', 'sha', 'author', 'date'], ['sha'])).toEqual([true, true, 330]);
  });
});
