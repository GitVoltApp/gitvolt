import { useLayoutEffect, useRef, type RefObject } from 'react';
import type { Virtualizer } from '@tanstack/react-virtual';
import type { RowPayload } from '../api/gen/RowPayload';
import { anchoredScrollTop, revealScrollTop } from './anchor';
import type { GraphCanvasHandle } from './GraphCanvas';

/** GraphView's scroll, kept through what moves its rows: a refresh that replaces them, a tip a
 * write moved HEAD to (`revealTip`), and a selection moved from outside. Its layout effects, in
 * GraphView's order. */
export function useKeptScroll({ rows, selected, controlled, setOwnSelected, scrollRef, rowH, lastScroll, canvas, setScrollTop, revealTip, v }: {
  rows: RowPayload[];
  selected: number;
  controlled: number | undefined;
  setOwnSelected(i: number): void;
  scrollRef: RefObject<HTMLDivElement | null>;
  rowH: number;
  lastScroll: RefObject<number>;
  canvas: RefObject<GraphCanvasHandle | null>;
  setScrollTop(top: number): void;
  revealTip: { id: string } | null;
  v: Virtualizer<HTMLDivElement, Element>;
}): void {
  // The selection index last scrolled to. Before the refresh anchor below, which runs first: a
  // refresh moves the selected commit's index, and the selection effect must not scroll to it.
  const shownSelection = useRef(selected);
  // A refresh (repo-changed / refs-updated) replaces the rows: what's on screen stays
  // where it was. The selected commit is
  // the anchor while it's on screen, else the top row. The selection itself follows its commit
  // id (the store's `setGraph`; below for the uncontrolled one). Also runs when <Activity> shows
  // the graph again after a refresh while it was hidden, from the scroll GraphView's own effect
  // restored.
  const laidOut = useRef({ rows, selected });
  useLayoutEffect(() => {
    const prev = laidOut.current;
    const el = scrollRef.current;
    if (prev.rows === rows || !el) return;
    const top = el.scrollTop;
    const selId = prev.rows[prev.selected]?.id ?? null;
    const selOnScreen = selId !== null && (prev.selected + 1) * rowH > top && prev.selected * rowH < top + el.clientHeight;
    const anchorId = (selOnScreen ? selId : null) ?? prev.rows[Math.floor(top / rowH)]?.id ?? null;
    const next = anchoredScrollTop(prev.rows, rows, anchorId, top, rowH);
    if (selId !== null) {
      const now = rows.findIndex((r) => r.id === selId);
      if (controlled === undefined) {
        setOwnSelected(now);
        shownSelection.current = now;
      } else if (now === selected) {
        // The same commit, moved with the rows rather than from outside: no scroll to it.
        shownSelection.current = selected;
      }
    }
    if (next !== top) {
      el.scrollTop = next;
      lastScroll.current = next;
      // The canvas and the avatar window follow in this same frame, not on the scroll event.
      canvas.current?.sync();
      setScrollTop(next);
    }
  }, [rows]); // eslint-disable-line react-hooks/exhaustive-deps
  // After the anchor: what the next refresh compares against (not while hidden, so a refresh
  // under a diff is anchored when the graph shows again).
  useLayoutEffect(() => {
    laidOut.current = { rows: rows, selected };
  });

  // After the anchor (same render as the new rows): a write the user started moved HEAD, so its
  // tip shows. Once per request (also when <Activity> re-creates this effect), and even if the
  // user scrolled meanwhile.
  const revealed = useRef(revealTip);
  useLayoutEffect(() => {
    if (!revealTip || revealTip === revealed.current) return;
    revealed.current = revealTip;
    const el = scrollRef.current;
    const i = rows.findIndex((r) => r.id === revealTip.id);
    if (!el || i < 0) return;
    const next = revealScrollTop(i, el.scrollTop, el.clientHeight, rowH, rows.length);
    if (next === el.scrollTop) return;
    el.scrollTop = next;
    lastScroll.current = next;
    canvas.current?.sync();
    setScrollTop(next);
  }, [revealTip, rows]); // eslint-disable-line react-hooks/exhaustive-deps

  // A controlled selection can also move from outside (a parent SHA in the details panel):
  // bring it into view. Only on an actual change, so re-showing the graph after a diff keeps the
  // restored scroll offset.
  // A layout effect: the scroll lands before the frame paints, so a jump (Find's next, held Enter)
  // moves the highlight and the viewport together.
  useLayoutEffect(() => {
    if (selected === shownSelection.current) return;
    shownSelection.current = selected;
    if (selected >= 0) {
      v.scrollToIndex(selected, { align: 'auto' });
      canvas.current?.sync();
    }
  }, [selected, v]);
}
