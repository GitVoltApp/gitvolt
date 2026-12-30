import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { useModalKeys } from '../app/modalKeys';
import { useAppState } from '../app/state';
import { placePanel, viewport, type AnchorBox } from './arm/anchor';
import { currentOrigin } from './arm/origin';
import { pointInRect, swallowGestureClick } from './swallowClick';
import './formPanel.css';

/** Where a form's panel opens: under its control (which toggles it), in a menu's place, or, with neither, centred near
 * the top, as the palette. */
export interface PanelFrom { el: HTMLElement | null; rect: AnchorBox | null }
/** Of nothing on screen: centred near the top. */
export const NOWHERE: PanelFrom = { el: null, rect: null };

/** The attribute a section's + carries its action's id in. */
export const PANEL_ACTION = 'data-panel-action';

const inWindow = (r: DOMRect): boolean => r.left >= 0 && r.top >= 0 && r.right <= window.innerWidth && r.bottom <= window.innerHeight;
const isShown = (el: HTMLElement): boolean => el.isConnected && el.getClientRects().length > 0 && inWindow(el.getBoundingClientRect());

/** The place for the form `action` opens now: the menu's whose row is running, else its section's + when that's on
 * screen, whether it was clicked or the action came from the palette. Call it before any `await`. */
export function panelFrom(action: string): PanelFrom {
  const o = currentOrigin();
  if (o?.menu) {
    const menu = document.querySelector('.ctx-menu:not([hidden])')?.getBoundingClientRect() ?? o.rect;
    // As the pickers: a popover's gap would put it lower than the menu stood.
    if (menu) return { el: null, rect: { left: menu.left, top: menu.top - 4, bottom: menu.top - 4 } };
  }
  const el = [...document.querySelectorAll<HTMLElement>(`[${PANEL_ACTION}="${action}"]`)].find(isShown);
  return el ? { el, rect: el.getBoundingClientRect() } : NOWHERE;
}

/** Closes the open panel, for another one to open: one at a time. */
let closeOpen: (() => void) | null = null;
export const closeFormPanel = (): void => closeOpen?.();

/** Places the panel from its measured size, before paint, and again as it or the window changes size. It keeps the side
 * of its control it opened on as it grows (an error line), until the window changes. */
function usePanelPlace(ref: RefObject<HTMLElement | null>, from: PanelFrom): { left: number; top: number } | undefined {
  const [pos, setPos] = useState<{ left: number; top: number }>();
  const { el: opener, rect } = from;
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    let last = rect;
    let above: boolean | undefined;
    const place = () => {
      if (opener && isShown(opener)) last = opener.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      const p = placePanel(last, { w: r.width, h: r.height }, viewport(), above);
      above = p.above;
      setPos((was) => (was && was.left === p.left && was.top === p.top ? was : { left: p.left, top: p.top }));
    };
    const onResize = () => { above = undefined; place(); };
    place();
    const seen = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(place);
    seen?.observe(el);
    window.addEventListener('resize', onResize);
    return () => { seen?.disconnect(); window.removeEventListener('resize', onResize); };
  }, [ref, opener, rect]);
  return pos;
}

/**
 * A small form at what was clicked, without a shade. Its keys are a dialog's (`useModalKeys`). A press outside closes it
 * only while nothing's `typed` in it, and never reaches what's under it; one on its control always closes it.
 */
export function FormPanel({ title, from, typed, close, width, onKey, children }: {
  title: string;
  from: PanelFrom;
  typed: boolean;
  close: () => void;
  width: number;
  /** Keys of its own, offered before a dialog's; true takes it. */
  onKey?: (e: KeyboardEvent) => boolean;
  children: ReactNode;
}) {
  const ref = useModalKeys<HTMLDivElement>(true, close, undefined, onKey);
  const pos = usePanelPlace(ref, from);
  const closeRef = useRef(close);
  closeRef.current = close;
  useEffect(() => {
    const mine = () => closeRef.current();
    closeOpen = mine;
    return () => { if (closeOpen === mine) closeOpen = null; };
  }, []);
  // Another tab came up under it: its form is the first one's.
  const tab = useAppState((s) => s.profile.activeTab);
  const [openedOver] = useState(tab);
  useEffect(() => { if (tab !== openedOver) closeRef.current(); }, [tab, openedOver]);
  return (
    <>
      <div
        className="form-panel-backdrop"
        data-testid="form-panel-backdrop"
        // The keyboard stays in the field it's in.
        onMouseDown={(e) => e.preventDefault()}
        onPointerDown={(e) => {
          const onOpener = !!from.el && isShown(from.el) && pointInRect(e, from.el.getBoundingClientRect());
          if (typed && !onOpener) return;
          // The click that ends this press would land on the + (and open it again) or on whatever is under the pointer.
          swallowGestureClick(() => true);
          close();
        }}
      />
      <div
        ref={ref}
        className="modal form-panel"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        style={{ width, ...(pos ?? { opacity: 0, left: 0, top: 0 }) }}
      >
        <h2>{title}</h2>
        {children}
      </div>
    </>
  );
}
