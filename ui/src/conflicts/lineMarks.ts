// Pure parts of the merge editors' overview-ruler marks and per-line hover (editors.ts).
import type { Side } from './model';

/** Monaco's `OverviewRulerLane`s: the panes' ruler has two (`overviewRulerLanes: 2`), the conflicts on the left and the
 * side's own changes on the right; the output's marks take it all. */
const RULER_LEFT = 1;
const RULER_RIGHT = 4;
const RULER_FULL = 7;

export interface MarkColors { current: string; incoming: string; base: string; change: string }

/** The theme's conflict colours, and a change's in the ruler (the diff's added colour), as real colour strings (Monaco
 * can't take `var(--x)`). */
export function resolveMarkColors(root: Element = document.documentElement): MarkColors {
  const cs = getComputedStyle(root);
  const get = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;
  return {
    current: get('--conflict-ours', '#15a0bf'),
    incoming: get('--conflict-theirs', '#f2ca33'),
    base: get('--conflict-base', '#c517b6'),
    change: withAlpha(get('--green', '#5cb85c'), '99'),
  };
}

/** `color` at alpha `hex` when it's a #rrggbb; anything else is left as it is. */
function withAlpha(color: string, hex: string): string {
  return /^#[0-9a-f]{6}$/i.test(color) ? `${color}${hex}` : color;
}

/** `color` dimmed (half alpha) when it's a #rrggbb; anything else is left as it is. */
export function dimmed(color: string): string {
  return withAlpha(color, '80');
}

/** The overview-ruler mark of one region line. In a pane, its side's colour; in the output, the base colour, bright while
 * the conflict is unresolved and dimmer once resolved. */
export function regionMarks(colors: MarkColors, kind: Side | 'unresolved' | 'resolved') {
  const pane = kind === 'current' || kind === 'incoming';
  const color = pane ? colors[kind] : kind === 'unresolved' ? colors.base : dimmed(colors.base);
  return { overviewRuler: { color, position: pane ? RULER_LEFT : RULER_FULL } };
}

/** The overview-ruler mark of a line a side changed besides its conflicts. */
export function changeMarks(colors: MarkColors) {
  return { overviewRuler: { color: colors.change, position: RULER_RIGHT } };
}

/** Tracks the pointer's line in one pane: `onChange` runs only when the line does. */
export function createHoverTracker(onChange: (line: number | null) => void) {
  let line: number | null = null;
  const set = (next: number | null) => {
    if (next === line) return;
    line = next;
    onChange(next);
  };
  return { move: (lineNumber: number | null | undefined) => set(lineNumber ?? null), leave: () => set(null), current: () => line };
}
