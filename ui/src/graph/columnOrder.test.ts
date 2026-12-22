import { describe, expect, it } from 'vitest';
import { allocateColumns, type HideableColumn } from './columns';
import { DEFAULT_COLUMN_ORDER, dragged, moveItem, placeColumns, placed, placeOf, putBeside, readOrder, savedOrder, stepItem, underWip, wipWidth, type Column, type ColumnItem, type ColumnOrder, type PlacedColumns } from './columnOrder';

// The native app's cases (crates/gitvolt-gpui/src/model/order.rs), so both read a file alike.
const DEFAULT = 'labels graph message author date pipeline sha';
const read = (saved: unknown) => readOrder(saved).join(' ');
const columns = (hidden: HideableColumn[] = [], order: ColumnOrder = DEFAULT_COLUMN_ORDER) =>
  placeColumns(allocateColumns({ labels: 200, graph: 66, author: 160, date: 170, sha: 60 }, 1400, new Set(hidden)), order);

describe('reading the order', () => {
  it('a damaged one is read for what it says', () => {
    for (const v of [undefined, null, [], 'sha', { sha: 1 }, [1, null, 'later', 'toString']]) expect(read(v)).toBe(DEFAULT);
    expect(read(['pipeline', 'labels', 'graph', 'sha', 'message', 'author', 'date'])).toBe('pipeline labels graph sha message author date');
    // Unknown and repeated names.
    expect(read(['sha', 'later', 'sha', 'graph', 'SHA'])).toBe('sha labels graph message author date pipeline');
    // A missing one after the one it follows by default.
    expect(read(['date', 'message', 'graph'])).toBe('date pipeline sha message author labels graph');
    expect(read(['author'])).toBe(DEFAULT);
    // One saved with Pipeline status somewhere else keeps it there.
    expect(read(['labels', 'graph', 'pipeline', 'message', 'author', 'date', 'sha'])).toBe('labels graph pipeline message author date sha');
    // The pair, rejoined where Graph is; where Branch / Tag is without it.
    expect(read(['labels', 'pipeline', 'message', 'graph', 'author', 'date', 'sha'])).toBe('pipeline message labels graph author date sha');
    expect(read(['pipeline', 'labels', 'message'])).toBe('pipeline sha labels graph message author date');
  });

  it('the default order is kept as none, and another reads back', () => {
    expect(savedOrder(DEFAULT_COLUMN_ORDER)).toEqual([]);
    const o = putBeside(DEFAULT_COLUMN_ORDER, 'pipeline', 'graph', false);
    expect(savedOrder(o)).toEqual(['pipeline', 'labels', 'graph', 'message', 'author', 'date', 'sha']);
    expect(readOrder(savedOrder(o))).toEqual(o);
    expect(savedOrder(putBeside(o, 'pipeline', 'sha', false))).toEqual([]);
  });
});

describe('moving a column', () => {
  it('puts it beside another, the pair as one', () => {
    const d = DEFAULT_COLUMN_ORDER;
    expect(putBeside(d, 'sha', 'message', false).join(' ')).toBe('labels graph sha message author date pipeline');
    expect(putBeside(d, 'graph', 'date', true).join(' ')).toBe('message author date labels graph pipeline sha');
    expect(putBeside(d, 'author', 'message', true)).toEqual(d);
    expect(putBeside(d, 'author', 'author', true)).toEqual(d);
    expect(moveItem(d, 0, 5).join(' ')).toBe('message author date pipeline sha labels graph');
    expect(moveItem(moveItem(d, 0, 5), 5, 0)).toEqual(d);
  });

  /** `item` dragged `dx` from rest: the order a drop gives. */
  const dropped = (c: PlacedColumns, item: ColumnItem, dx: number) => placed(c, item, dragged(c, item, dx, placeOf(c, item)).to).join(' ');

  it('a header passes another by its leading edge, however wide either is', () => {
    // Message, the widest, beside Pipeline status, the narrowest.
    const c = columns([], readOrder(['graph', 'message', 'pipeline', 'author', 'date', 'sha']));
    expect([c.message > 600, c.pipeline]).toEqual([true, 26]);
    // A short way, but not at once.
    expect(dropped(c, 'message', 24)).toBe('labels graph pipeline message author date sha');
    expect(dragged(c, 'message', 12, 1)).toEqual({ dx: 12, to: 1 });
    // Past the wide one's middle, not before.
    const back = -c.message / 2 - 11;
    expect(dropped(c, 'pipeline', back)).toBe('labels graph pipeline message author date sha');
    expect(dropped(c, 'pipeline', back + 22)).toBe(c.order.join(' '));
  });

  it('a place is held a little past its edge, either way', () => {
    const c = columns([], readOrder(['graph', 'message', 'pipeline', 'author', 'date', 'sha']));
    // Pipeline status's middle is 13 px on: a hand shaking there changes nothing, whichever place it came from.
    for (const held of [1, 2]) for (const dx of [8, 13, 14, 18]) expect(dragged(c, 'message', dx, held).to, `${dx} from ${held}`).toBe(held);
    expect(dragged(c, 'message', 2, 2).to).toBe(1);
  });

  it('a header stays over the others, and never lands inside the pair', () => {
    const c = columns();
    const pair = c.labels + c.graph;
    expect(dragged(c, 'sha', -5000, 5)).toEqual({ dx: -c.left.sha, to: 0 });
    expect(dropped(c, 'sha', -5000)).toBe('sha labels graph message author date pipeline');
    expect(dragged(c, 'sha', 40, 5)).toEqual({ dx: 0, to: 5 });
    // Its leading edge over the pair's boundary, past the pair's middle: after both; past the middle, before both.
    expect(dropped(c, 'sha', c.labels - c.left.sha)).toBe('labels graph sha message author date pipeline');
    expect(dropped(c, 'sha', pair / 2 - 1 - c.left.sha)).toBe('sha labels graph message author date pipeline');
    // The pair as one, to the table's end.
    expect(dragged(c, 'graph', 5000, 0)).toEqual({ dx: 1400 - pair, to: 5 });
    expect(dropped(c, 'graph', 5000)).toBe('message author date pipeline sha labels graph');
    // A narrow last header can be passed to the end.
    expect(dropped(columns([], readOrder(['graph', 'message', 'author', 'date', 'sha', 'pipeline'])), 'sha', 5000)).toBe(DEFAULT);
  });

  it('a hidden column keeps its place and is passed unseen', () => {
    const c = columns(['pipeline', 'author']);
    expect(stepItem(c, 'date', false)!.join(' ')).toBe('labels graph date message author pipeline sha');
    expect(stepItem(c, 'message', false)!.join(' ')).toBe('message labels graph author date pipeline sha');
    // First is first, and last last, whatever is hidden there; and what's put back where it was moves nothing.
    const first = columns(['pipeline'], readOrder(['pipeline', 'graph', 'message', 'author', 'date', 'sha']));
    expect(stepItem(first, 'message', false)!.join(' ')).toBe('message pipeline labels graph author date sha');
    expect(placed(first, 'graph', 0)).toEqual(first.order);
    expect(dropped(columns(['sha']), 'graph', 5000)).toBe('message author date pipeline sha labels graph');
    // Branch / Tag goes along, hidden.
    const hidden = columns(['labels']);
    expect(stepItem(hidden, 'graph', true)!.join(' ')).toBe('message labels graph author date pipeline sha');
    expect([stepItem(hidden, 'graph', false), stepItem(hidden, 'sha', true)]).toEqual([null, null]);
  });
});

describe('the placed columns', () => {
  it('start where the order puts them', () => {
    expect(columns().left).toMatchObject({ labels: 0, graph: 200, message: 266, pipeline: 1400 - 60 - 26, sha: 1400 - 60 });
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
