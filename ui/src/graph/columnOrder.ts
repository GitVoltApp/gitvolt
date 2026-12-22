import type { ColumnWidths } from './columns';

/** The graph table's columns, by the names the settings keep (`columnOrder`). */
export type Column = 'labels' | 'graph' | 'pipeline' | 'message' | 'author' | 'date' | 'sha';
/** What moves: Branch / Tag and Graph are a pair, side by side (a line joins a label to its node), and
 * move as one item, which goes by 'graph'. */
export type ColumnItem = Exclude<Column, 'labels'>;
/** The columns left to right, the hidden ones in their places too. */
export type ColumnOrder = readonly Column[];

const ITEMS: readonly ColumnItem[] = ['graph', 'pipeline', 'message', 'author', 'date', 'sha'];
const ofItems = (items: readonly ColumnItem[]): Column[] => items.flatMap((c): Column[] => (c === 'graph' ? ['labels', 'graph'] : [c]));

export const DEFAULT_COLUMN_ORDER: ColumnOrder = ofItems(ITEMS);
/** The item a column moves with. */
export const itemOf = (c: Column): ColumnItem => (c === 'labels' ? 'graph' : c);
/** What moves, left to right. */
export const itemsOf = (order: ColumnOrder): ColumnItem[] => order.filter((c): c is ColumnItem => c !== 'labels');

/**
 * What the settings hold, whatever it is: a name it doesn't know or has had already is dropped, a
 * missing column goes after the one it follows by default, and Branch / Tag goes beside Graph.
 */
export function readOrder(saved: unknown): ColumnOrder {
  const names = (Array.isArray(saved) ? saved : []).filter((n): n is Column => (DEFAULT_COLUMN_ORDER as readonly unknown[]).includes(n));
  // The pair is where Graph is; where Branch / Tag is without it.
  const items = [...new Set(names.filter((c) => c !== 'labels' || !names.includes('graph')).map(itemOf))];
  ITEMS.forEach((c, i) => {
    if (!items.includes(c)) items.splice(i === 0 ? 0 : items.indexOf(ITEMS[i - 1]!) + 1, 0, c);
  });
  return ofItems(items);
}

export const isDefaultOrder = (order: ColumnOrder): boolean => order.every((c, i) => c === DEFAULT_COLUMN_ORDER[i]);
/** What the settings keep: nothing for the default order. */
export const savedOrder = (order: ColumnOrder): string[] => (isDefaultOrder(order) ? [] : [...order]);

/** The item at `from` taken to place `to`, the ones between moving over. */
export function moveItem(order: ColumnOrder, from: number, to: number): ColumnOrder {
  const items = itemsOf(order);
  items.splice(to, 0, ...items.splice(from, 1));
  return ofItems(items);
}

/** `item` put right before `onto`, or right `after` it. */
export function putBeside(order: ColumnOrder, item: ColumnItem, onto: ColumnItem, after: boolean): ColumnOrder {
  if (item === onto) return order;
  const items = itemsOf(order).filter((c) => c !== item);
  items.splice(items.indexOf(onto) + (after ? 1 : 0), 0, item);
  return ofItems(items);
}

/** The widths with where each column starts, from the row's left. */
export interface PlacedColumns extends ColumnWidths { order: ColumnOrder; left: Readonly<Record<Column, number>> }

export function placeColumns(widths: ColumnWidths, order: ColumnOrder = DEFAULT_COLUMN_ORDER): PlacedColumns {
  const left = {} as Record<Column, number>;
  let x = 0;
  for (const c of order) {
    left[c] = x;
    x += widths[c];
  }
  return { ...widths, order, left };
}

/** An item's left and width: the pair's from its labels to the end of the graph. */
const spanOf = (cols: PlacedColumns, item: ColumnItem) =>
  item === 'graph' ? { left: cols.left.labels, width: cols.labels + cols.graph } : { left: cols.left[item], width: cols[item] };
const shownItems = (cols: PlacedColumns) => itemsOf(cols.order).filter((c) => spanOf(cols, c).width > 0);

/** What to go beside to take place `to` among the `shown` ones, from place `from`: the one passed last, so a hidden
 * column keeps its side of that one; at either end of the table, the order's own end, hidden columns there or not. */
function neighbour(order: ColumnOrder, shown: readonly ColumnItem[], from: number, to: number): { onto: ColumnItem; after: boolean } {
  const items = itemsOf(order);
  if (to === 0) return { onto: items[0]!, after: false };
  if (to === shown.length - 1) return { onto: items.at(-1)!, after: true };
  return { onto: shown[to]!, after: to > from };
}

/** Where a dragged item would land: beside `onto`, and the line's x there. */
export interface ColumnDrop { onto: ColumnItem; after: boolean; line: number }

/** Where `item` lands when it's dropped at `x`: past the middle of a shown one, after it. Null: where it is. */
export function dropAt(cols: PlacedColumns, item: ColumnItem, x: number): ColumnDrop | null {
  const shown = shownItems(cols);
  const from = shown.indexOf(item);
  const gap = shown.filter((c) => { const s = spanOf(cols, c); return x >= s.left + s.width / 2; }).length;
  if (from < 0 || gap === from || gap === from + 1) return null;
  // Its own place empties: past it, a gap's place is one less.
  const to = gap > from ? gap - 1 : gap;
  const s = spanOf(cols, shown[to]!);
  return { ...neighbour(cols.order, shown, from, to), line: to > from ? s.left + s.width : s.left };
}

/** The order with `item` past its shown neighbour on one side; null at that edge of the table. */
export function stepItem(cols: PlacedColumns, item: ColumnItem, right: boolean): ColumnOrder | null {
  const shown = shownItems(cols);
  const from = shown.indexOf(item);
  const to = from + (right ? 1 : -1);
  if (from < 0 || !shown[to]) return null;
  const { onto, after } = neighbour(cols.order, shown, from, to);
  return putBeside(cols.order, item, onto, after);
}

/** Whether a WIP row's message runs over `col` too: it has no author or date, so it takes the cells of
 * those that come right after Message (by default, both). */
export function underWip(cols: PlacedColumns, col: Column): boolean {
  for (const c of cols.order.slice(cols.order.indexOf('message') + 1)) {
    if (cols[c] === 0) continue;
    if (c !== 'author' && c !== 'date') return false;
    if (c === col) return true;
  }
  return false;
}

/** A WIP row's message's width. */
export const wipWidth = (cols: PlacedColumns): number =>
  cols.message + (underWip(cols, 'author') ? cols.author : 0) + (underWip(cols, 'date') ? cols.date : 0);
