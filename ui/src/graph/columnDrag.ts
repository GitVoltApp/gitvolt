import type { PointerEvent as ReactPointerEvent } from 'react';
import { flushSync } from 'react-dom';
import { create } from 'zustand';
import { DRAG_THRESHOLD, swallowNextClick, swallowReleaseClick } from '../irebase/chipDrag';
import { endSlides, slideInto } from '../tabs/useTabDrag';
import { registerKeys } from '../ui/keyRouter';
import { dragged, itemOf, placed, placeColumns, placeOf, type Column, type ColumnItem, type ColumnOrder, type PlacedColumns } from './columnOrder';

/** A header being dragged: what moves, how far it is from its place, and the order a drop would give. */
export interface ColumnDrag { item: ColumnItem; dx: number; order: ColumnOrder }
/** `settling`: dropped or let go, still sliding to its place. */
interface DragState { drag: ColumnDrag | null; settling: ColumnItem | null }

export const useColumnDrag = create<DragState>(() => ({ drag: null, settling: null }));

/** How far a column's header is from its place during `drag`: the dragged one's (both of the pair) by the pointer, the
 * others' to leave the gap a drop fills. */
export const headerOffset = (cols: PlacedColumns, drag: ColumnDrag, col: Column): number =>
  itemOf(col) === drag.item ? drag.dx : placeColumns(cols, drag.order).left[col] - cols.left[col];

/** Ends the drag under way: its listeners, its Esc. */
let endCurrent: (() => void) | null = null;
/** The header is going: its drag ends with it, moving nothing. */
export function cancelColumnDrag(): void {
  endCurrent?.();
  useColumnDrag.setState({ drag: null, settling: null });
}

/** The header's own controls: a press on one is theirs. */
const OWN_PRESS = 'button, .col-resizer';

/** Each header slides from where the drag left it to where `change` puts it, the rows there at once. */
function settle(header: HTMLElement, item: ColumnItem, change: () => void) {
  const heads = () => [...header.querySelectorAll<HTMLElement>('[data-col]')];
  const before = new Map(heads().map((el) => [el.dataset.col, el.getBoundingClientRect().left]));
  // One render: the new order without the drag's transforms.
  flushSync(() => {
    change();
    useColumnDrag.setState({ drag: null, settling: item });
  });
  const els = heads();
  endSlides(els);
  const over = () => useColumnDrag.setState({ settling: null });
  const slides = slideInto(els, (el) => before.get(el.dataset.col));
  if (slides.length) void Promise.allSettled(slides.map((a) => a.finished)).then(over);
  else over();
}

/**
 * A column's header dragged sideways to another place, as a tab is (useTabDrag.ts): past
 * DRAG_THRESHOLD it follows the pointer, and the others slide aside to leave the gap it would land
 * in. The rows wait for a release over the header row, which hands `move` the new order. Esc, a
 * release elsewhere, a cancel or the window losing focus: everything slides back. `e.currentTarget`:
 * the header row.
 */
export function startColumnDrag(e: ReactPointerEvent<HTMLElement>, cols: PlacedColumns, move: (order: ColumnOrder) => void): void {
  const header = e.currentTarget;
  // A popover of the pin button's is a React child of the header, not a DOM one.
  if (e.button !== 0 || !(e.target instanceof Element) || !header.contains(e.target) || e.target.closest(OWN_PRESS)) return;
  const col = e.target.closest('[data-col]')?.getAttribute('data-col');
  if (!col || !(cols.order as readonly string[]).includes(col) || useColumnDrag.getState().settling) return;
  cancelColumnDrag();
  const item = itemOf(col as Column);
  const rest = placeOf(cols, item);
  // In the header's own px, which a sideways scroll moves under the pointer.
  const along = (x: number) => x - header.firstElementChild!.getBoundingClientRect().left;
  const x0 = along(e.clientX);
  let drag: ColumnDrag | null = null;
  let to = rest;
  const end = () => {
    window.removeEventListener('pointermove', follow);
    window.removeEventListener('pointerup', up);
    window.removeEventListener('pointercancel', stop);
    window.removeEventListener('blur', stop);
    unkey();
    if (endCurrent === end) endCurrent = null;
  };
  const stop = () => {
    end();
    if (drag) settle(header, item, () => {});
  };
  const follow = (ev: PointerEvent) => {
    const x = along(ev.clientX) - x0;
    if (!drag && Math.abs(x) < DRAG_THRESHOLD) return;
    const box = header.getBoundingClientRect();
    const over = ev.clientX >= box.left && ev.clientX < box.right && ev.clientY >= box.top && ev.clientY < box.bottom;
    const next = dragged(cols, item, x, to);
    // Off the header a drop moves nothing: no gap.
    const place = over ? next.to : rest;
    if (drag && drag.dx === next.dx && place === to) return;
    drag = { item, dx: next.dx, order: drag && place === to ? drag.order : placed(cols, item, place) };
    to = place;
    useColumnDrag.setState({ drag });
  };
  const up = (ev: PointerEvent) => {
    if (!drag) return end();
    follow(ev);
    swallowNextClick();
    if (to === rest) return stop();
    const { order } = drag;
    end();
    settle(header, item, () => move(order));
  };
  const unkey = registerKeys('menu', (ev) => {
    if (ev.key !== 'Escape' || !drag) return;
    ev.preventDefault();
    stop();
    swallowReleaseClick();
    return 'handled';
  });
  window.addEventListener('pointermove', follow);
  window.addEventListener('pointerup', up);
  window.addEventListener('pointercancel', stop);
  window.addEventListener('blur', stop);
  endCurrent = end;
}
