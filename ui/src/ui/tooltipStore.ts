import { create } from 'zustand';

/**
 * The shared imperative tooltip: one `<TooltipHost />` element per page,
 * driven from anywhere with `showTooltip`/`hideTooltip`. For controls that are built from data
 * rather than wrapped one by one (the context menu's rows and variant buttons). Components
 * that wrap a trigger use `HoverTooltip`/`useHoverTooltip`, which looks and places the same.
 *
 * `placement`: `'below'` (flipped above at the window's bottom), or `'right'`/`'left'` (beside
 * the target, flipped to the other side at the window's edge), so a menu row's tooltip never
 * covers the rows under it.
 */
export type TooltipPlacement = 'below' | 'right' | 'left';
export interface Tip {
  text: string;
  rect: DOMRect;
  placement: TooltipPlacement;
  /** The element it was shown for: the tooltip goes when that's hidden or removed. */
  target?: Element;
}

export const useTooltip = create<{ tip: Tip | null }>(() => ({ tip: null }));

let timer: ReturnType<typeof setTimeout> | undefined;

/** A `useHoverTooltip` trigger, as the one-tooltip rule sees it. */
export interface HoverOwner {
  hide(): void;
  /** The pointer is still over its trigger (it was entered and not left). */
  inside(): boolean;
  /** Shows its tooltip again (the pointer came back to it from a trigger inside it). */
  resume(): void;
  /** Its shown tooltip holds `node` (an interactive one's content): that tooltip stays. */
  holds(node: Node): boolean;
}

/** The hover trigger whose tooltip shows (or is pending): the app shows one tooltip at a time, so
 * any other tooltip shown (either kind) hides it first. */
export const hover: { owner: HoverOwner | null } = { owner: null };

/** Shows `text` next to `target` (an element, or a rect for a target with no element, such as a
 * canvas-drawn node): immediately by default (the app-wide rule), after
 * `delay` ms if given. */
export function showTooltip(target: Element | DOMRect, text: string, delay = 0, placement: TooltipPlacement = 'below'): void {
  clearTimeout(timer);
  hover.owner?.hide();
  const show = () => useTooltip.setState({ tip: target instanceof Element ? { text, rect: target.getBoundingClientRect(), placement, target } : { text, rect: target, placement } });
  if (delay > 0) timer = setTimeout(show, delay);
  else show();
}

export function hideTooltip(): void {
  clearTimeout(timer);
  if (useTooltip.getState().tip) useTooltip.setState({ tip: null });
}
