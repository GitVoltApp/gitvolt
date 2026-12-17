// The merge editors' line correspondence, pure (the native app's `merge/align.rs` is the same): how one editor's lines
// stand against another's, so corresponding lines stay level whichever editor scrolls (Monaco's merge editor's, VS Code's
// `DocumentLineRangeMap` and `ScrollSynchronizer`), and which of a side's lines are its own changes besides its conflicts.
import { diffArrays } from 'diff';
import { buildOutput, emptyPicks, takeAll, type Segment, type Side } from './model';

/** Lines `a` of one text against lines `b` of another, `[start, end)` from 0: the same in both, or changed. A map's
 * stretches cover both texts, in order. */
export interface Stretch { a: [number, number]; b: [number, number]; same: boolean }

/** A long diff gives up past this: the texts are then one changed stretch, scrolled through in proportion. */
const BUDGET_MS = 100;

/** A text's lines as an editor counts them (a last line break leaves an empty last line), each without its `\r`. */
export function linesOf(text: string): string[] {
  return text.split('\n').map((l) => (l.endsWith('\r') ? l.slice(0, -1) : l));
}

export function lineMap(a: string[], b: string[]): Stretch[] {
  const changes = diffArrays(a, b, { timeout: BUDGET_MS });
  if (!changes) return [{ a: [0, a.length], b: [0, b.length], same: false }];
  const out: Stretch[] = [];
  let [i, j] = [0, 0];
  for (const c of changes) {
    const n = c.count ?? c.value.length;
    if (!c.added && !c.removed) {
      out.push({ a: [i, i + n], b: [j, j + n], same: true });
      [i, j] = [i + n, j + n];
      continue;
    }
    const last = out[out.length - 1];
    const s = last && !last.same ? last : { a: [i, i] as [number, number], b: [j, j] as [number, number], same: false };
    if (s !== last) out.push(s);
    if (c.removed) {
      i += n;
      s.a[1] = i;
    } else {
      j += n;
      s.b[1] = j;
    }
  }
  return out;
}

/** The stretch whose `from` lines hold `line`: the first ending past it (the last stretch past the text's end). */
function stretchAt(map: Stretch[], line: number, from: (s: Stretch) => [number, number]): Stretch | undefined {
  let [lo, hi] = [0, map.length - 1];
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (from(map[mid])[1] > line) hi = mid;
    else lo = mid + 1;
  }
  return map[lo];
}

/**
 * Where the other text scrolls to as one scrolls to `top` px, its lines `lineHeight` tall (`backwards`: from `b` to `a`):
 * as far into the other's stretch as the top is into its own, which in a same stretch is line for line, and through a
 * changed one in proportion (VS Code's `synchronizeScrolling`).
 */
export function project(map: Stretch[], top: number, lineHeight: number, backwards = false): number {
  const from = (s: Stretch) => (backwards ? s.b : s.a);
  const s = stretchAt(map, Math.floor(top / lineHeight), from);
  if (!s) return top;
  const [[f0, f1], [t0, t1]] = [from(s), backwards ? s.a : s.b];
  const share = f1 > f0 ? Math.min(1, Math.max(0, (top - f0 * lineHeight) / ((f1 - f0) * lineHeight))) : 1;
  return (t0 + (t1 - t0) * share) * lineHeight;
}

/** Line `n` of `b` in `a`, as a place before a line: in a same stretch line for line, else the changed stretch's start (or
 * its end, for a range's `end`). */
function placeInA(map: Stretch[], n: number, end: boolean): number {
  const s = stretchAt(map, end ? n - 1 : n, (x) => x.b);
  if (!s) return n;
  if (s.same) return s.a[0] + Math.min(n - s.b[0], s.a[1] - s.a[0]);
  return end ? s.a[1] : s.a[0];
}

/**
 * The lines of `side` that are its own changes besides its conflicts, `[start, end)` from 0 (an empty one: lines it
 * removed, before `start`). `otherTaken`: the merged text with every conflict taken from the other side. What it has that
 * the other side's text hasn't is this side's (git merged it in), found again in this side's text.
 */
export function ownChanges(side: string[], other: string[], otherTaken: string[]): Array<[number, number]> {
  const changed = lineMap(other, otherTaken).filter((s) => !s.same).map((s) => s.b);
  if (changed.length === 0) return [];
  const mine = lineMap(side, otherTaken);
  return changed.map(([m0, m1]) => {
    const start = placeInA(mine, m0, false);
    return [start, m1 > m0 ? Math.max(start, placeInA(mine, m1, true)) : start];
  });
}

/** The merged text with every conflict taken from `side`, as lines. */
export function takenFrom(segments: Segment[], side: Side): string[] {
  return linesOf(buildOutput(segments, takeAll(emptyPicks(segments), segments, side, true)).text);
}
