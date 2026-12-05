import { useLayoutEffect, useRef } from 'react';
import { onPointerLeftWindow } from './windowLeave';
import { createPortal } from 'react-dom';
import { isDismissKey, measureNatural, placeBelow, placeBeside } from './HoverTooltip';
import { useKeys } from './keyRouter';
import { hideTooltip, useTooltip } from './tooltipStore';
import './tooltip.css';

/**
 * The page's one imperative tooltip (`showTooltip`), mounted once next to the context menu.
 * It looks like `HoverTooltip`'s (the same class) and is placed the same way. A press, a scroll,
 * a resize, the window losing focus or its target going (hidden or removed: a graph date's,
 * when Enter opens a diff over the graph) hides it.
 */
export function TooltipHost() {
  const tip = useTooltip((s) => s.tip);
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!tip || !el) return;
    const size = measureNatural(el);
    const { left, top } = tip.placement === 'below' ? placeBelow(tip.rect, size) : placeBeside(tip.rect, size, tip.placement);
    el.style.left = `${left}px`;
    el.style.top = `${top}px`;
  }, [tip]);
  useLayoutEffect(() => {
    if (!tip) return;
    const hide = () => hideTooltip();
    window.addEventListener('pointerdown', hide, true);
    window.addEventListener('scroll', hide, true);
    window.addEventListener('resize', hide);
    const offLeave = onPointerLeftWindow(hide);
    // The pointer resting on it sends no mouseleave when the target goes (WebKit's never does
    // until the pointer moves): hidden or removed, it no longer intersects the window.
    const { target } = tip;
    const io = target && typeof IntersectionObserver !== 'undefined' && new IntersectionObserver((entries) => {
      if (entries.some((e) => !e.isIntersecting)) hide();
    });
    if (io) io.observe(target);
    return () => {
      window.removeEventListener('pointerdown', hide, true);
      window.removeEventListener('scroll', hide, true);
      window.removeEventListener('resize', hide);
      offLeave();
      if (io) io.disconnect();
    };
  }, [tip]);
  // Esc dismisses it, as a HoverTooltip's does (the key router's `tooltip` layer). Inside a menu
  // (its row tooltips) the menu, one layer up, takes the key first.
  useKeys('tooltip', (e) => {
    if (!isDismissKey(e)) return;
    hideTooltip();
    e.preventDefault();
    return 'handled';
  }, tip !== null);
  if (!tip) return null;
  return createPortal(<div ref={ref} role="tooltip" className="hover-tooltip" data-testid="menu-tooltip" style={{ left: -9999, top: -9999 }}>{tip.text}</div>, document.body);
}
