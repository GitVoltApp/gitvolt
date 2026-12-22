import type { PointerEvent as ReactPointerEvent } from 'react';
import { create } from 'zustand';
import { DRAG_THRESHOLD, swallowNextClick, swallowReleaseClick } from '../irebase/chipDrag';
import { registerKeys } from '../ui/keyRouter';
import { dropAt, itemOf, type Column, type ColumnDrop, type ColumnItem, type PlacedColumns } from './columnOrder';

/** A header being dragged: what moves, and where it would land (null: nowhere). */
export interface ColumnDrag { item: ColumnItem; drop: ColumnDrop | null }

export const useColumnDrag = create<{ drag: ColumnDrag | null }>(() => ({ drag: null }));

/** Ends the drag under way (its listeners, its Esc), moving nothing. */
let cancelCurrent: (() => void) | null = null;
export const cancelColumnDrag = (): void => cancelCurrent?.();

/** The header's own controls: a press on one is theirs. */
const OWN_PRESS = 'button, .col-resizer';

/**
 * A column's header dragged sideways to another place. Pointer events, as the branch chips' drag
 * (branchDrag.ts). Past DRAG_THRESHOLD it's a drag; nothing moves until a release over the header row,
 * which hands `move` the place. Esc, a release elsewhere, a cancel or the window losing focus end it
 * with nothing moved. `e.currentTarget`: the header row.
 */
export function startColumnDrag(e: ReactPointerEvent<HTMLElement>, cols: PlacedColumns, move: (item: ColumnItem, to: ColumnDrop) => void): void {
  const header = e.currentTarget;
  // A popover of the pin button's is a React child of the header, not a DOM one.
  if (e.button !== 0 || !(e.target instanceof Element) || !header.contains(e.target) || e.target.closest(OWN_PRESS)) return;
  const col = e.target.closest('[data-col]')?.getAttribute('data-col');
  if (!col || !(cols.order as readonly string[]).includes(col)) return;
  cancelColumnDrag();
  const item = itemOf(col as Column);
  const x0 = e.clientX;
  let drop: ColumnDrop | null = null;
  let active = false;
  const stop = () => {
    window.removeEventListener('pointermove', follow);
    window.removeEventListener('pointerup', up);
    window.removeEventListener('pointercancel', stop);
    window.removeEventListener('blur', stop);
    unkey();
    if (cancelCurrent === stop) cancelCurrent = null;
    if (active) useColumnDrag.setState({ drag: null });
  };
  const follow = (ev: PointerEvent) => {
    if (!active && Math.abs(ev.clientX - x0) < DRAG_THRESHOLD) return;
    const box = header.getBoundingClientRect();
    const over = ev.clientX >= box.left && ev.clientX < box.right && ev.clientY >= box.top && ev.clientY < box.bottom;
    const left = header.firstElementChild!.getBoundingClientRect().left;
    const next = over ? dropAt(cols, item, ev.clientX - left) : null;
    if (active && next?.line === drop?.line) return;
    active = true;
    drop = next;
    useColumnDrag.setState({ drag: { item, drop } });
  };
  const up = (ev: PointerEvent) => {
    if (active) follow(ev);
    const [moved, to] = [active, drop];
    stop();
    if (!moved) return;
    swallowNextClick();
    if (to) move(item, to);
  };
  const unkey = registerKeys('menu', (ev) => {
    if (ev.key !== 'Escape' || !active) return;
    ev.preventDefault();
    stop();
    swallowReleaseClick();
    return 'handled';
  });
  window.addEventListener('pointermove', follow);
  window.addEventListener('pointerup', up);
  window.addEventListener('pointercancel', stop);
  window.addEventListener('blur', stop);
  cancelCurrent = stop;
}
