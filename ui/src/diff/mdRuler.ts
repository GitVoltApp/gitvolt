import type { ThemeDef } from '../theme/themes';
import { editorColors } from './monaco/theme';

/**
 * The rendered Markdown diff's overview ruler: pure geometry and colours, after Monaco's diff
 * overview (`OverviewRulerFeature`: two 15 px lanes, the viewport slider as `ScrollbarState`
 * computes it) so the strip looks and moves like the Source diff's. `MdDiffRuler` draws it.
 */

/** Monaco's `ENTIRE_DIFF_OVERVIEW_WIDTH` and `ONE_OVERVIEW_WIDTH`. */
export const RULER_WIDTH = 30;
export const LANE_WIDTH = 15;
/** A change this short still shows. */
export const MIN_MARK_PX = 2;
/** Monaco's `MINIMUM_SLIDER_SIZE`. */
export const MIN_SLIDER_PX = 20;
/** One wheel "line" (deltaMode 1), in px. */
const WHEEL_LINE_PX = 16;

export type RulerKind = 'added' | 'removed' | 'changed';

/** A change in the pane: its offset and height in the scroll content. `K`: what colours it (the
 * file list's: a file status). */
export interface RulerMark<K extends string = RulerKind> { top: number; height: number; kind: K }
export interface MarkRect<K extends string = RulerKind> { x: number; y: number; w: number; h: number; kind: K }

/** A change element's `data-diff-mark` as a ruler kind: a diagram pair is one change. */
export function markKind(mark: string | null | undefined): RulerKind | null {
  if (mark === 'added' || mark === 'removed' || mark === 'changed') return mark;
  return mark === 'pair' ? 'changed' : null;
}

/** Each mark on a `stripHeight` strip over `contentHeight` px of content (the pane's
 * scrollHeight), as Monaco's overview zones: at least MIN_MARK_PX, centred on the change and
 * kept inside the strip. `split`: removed on the left lane, added on the right, changed across.
 * `width`: the strip's, when it isn't the diff's. */
export function markRects<K extends string>(marks: readonly RulerMark<K>[], contentHeight: number, stripHeight: number, split: boolean, width = RULER_WIDTH): MarkRect<K>[] {
  if (contentHeight <= 0 || stripHeight <= 0) return [];
  const ratio = stripHeight / contentHeight;
  const half = MIN_MARK_PX / 2;
  return marks.map(({ top, height, kind }) => {
    const y1 = Math.floor(top * ratio);
    const y2 = Math.floor((top + height) * ratio);
    let centre = (y1 + y2) / 2;
    const h = Math.max(half, y2 - centre);
    centre = Math.min(Math.max(centre, h), stripHeight - h);
    const lane = !split || kind === 'changed' ? [0, width] : kind === 'removed' ? [0, LANE_WIDTH] : [LANE_WIDTH, LANE_WIDTH];
    return { x: lane[0]!, y: centre - h, w: lane[1]!, h: 2 * h, kind };
  });
}

export interface Slider { needed: boolean; top: number; height: number; ratio: number }

/** The viewport slider of a `visible` px view on `content` px at `scrollTop`, on a `strip` px
 * strip (Monaco's `ScrollbarState`, no arrows): proportional, at least MIN_SLIDER_PX. */
export function sliderOf(visible: number, content: number, scrollTop: number, strip: number): Slider {
  if (!(content > visible) || content <= 0) return { needed: false, top: 0, height: Math.round(strip), ratio: 0 };
  const height = Math.round(Math.max(MIN_SLIDER_PX, Math.floor((visible * strip) / content)));
  const ratio = (strip - height) / (content - visible);
  return { needed: true, top: Math.round(scrollTop * ratio), height, ratio };
}

const clampTop = (top: number, visible: number, content: number) => Math.min(Math.max(0, top), Math.max(0, content - visible));

/** The scrollTop that puts the slider's point `at` (a fraction of its height: 0.5, its middle)
 * on `y`: a click on the strip centres the view there, as Monaco's scrollbar, and a drag keeps
 * the point it grabbed under the pointer. Absolute, not by the pointer's travel: given the
 * content's height at that moment, it holds as the content grows (a chunk laid out). */
export function scrollTopAt(y: number, visible: number, content: number, strip: number, at = 0.5): number {
  const s = sliderOf(visible, content, 0, strip);
  if (!s.needed || s.ratio <= 0) return 0;
  return clampTop((y - s.height * at) / s.ratio, visible, content);
}

/** The point of the slider (a fraction of its height, `scrollTopAt`'s `at`) at `y` on the strip. */
export function sliderPointAt(y: number, visible: number, content: number, scrollTop: number, strip: number): number {
  const s = sliderOf(visible, content, scrollTop, strip);
  // The slider's exact top, not its rounded one: grabbing it doesn't move the view.
  return s.needed && s.height > 0 ? Math.min(Math.max(0, (y - scrollTop * s.ratio) / s.height), 1) : 0.5;
}

/** A wheel event's vertical delta in px (`page`: the view's height, for deltaMode 2). */
export function wheelPixels(e: { deltaY: number; deltaMode: number }, page: number): number {
  return e.deltaMode === 1 ? e.deltaY * WHEEL_LINE_PX : e.deltaMode === 2 ? e.deltaY * page : e.deltaY;
}

export interface RulerColors { added: string; removed: string; changed: string }

/** The strip's colours in `def`: added and removed are the Source diff's overview colours; a
 * changed block (words, code lines, a note-only change) is the theme's modified tone at the same
 * alpha. There is no ground: Monaco's `.diffOverview` shade rules (`.vs`/`.vs-dark`) never match the
 * app's custom theme, so its strip is transparent over the editor background (measured). */
export function rulerColors(def: ThemeDef): RulerColors {
  const ed = editorColors(def);
  const added = ed['diffEditorOverview.insertedForeground']!;
  // In the order they're drawn, the last on top.
  return {
    changed: `${def.colors['status-modified'].toLowerCase().slice(0, 7)}${added.slice(7)}`,
    removed: ed['diffEditorOverview.removedForeground']!,
    added,
  };
}
