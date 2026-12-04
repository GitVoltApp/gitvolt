import type { CSSProperties } from 'react';
import type { View } from '../image/zoom';

export interface Dim { w: number; h: number }
/** The point of the video at its box's centre, as a fraction of its width and height: both sides
 * of a diff show the same part of their picture whatever their sizes. */
export interface Focus { cx: number; cy: number }
export const CENTRE: Focus = { cx: 0.5, cy: 0.5 };
/** The native controls' height along a video's bottom edge: a press there isn't a pan. */
export const CONTROLS_PX = 48;

/** Whether the webview crops a replaced element's picture (`object-view-box`, Chromium): a zoomed
 * video's element is then only the part that shows, so its controls stay in view. Elsewhere it's
 * drawn whole, its box clipping it. */
export const cropsVideo = (): boolean => typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('object-view-box', 'inset(0px)');

/** A video's Fit: its own size, made smaller (never larger) to fit `room`, as `max-width` and
 * `max-height` do. */
export function videoFit(d: Dim, room: Dim): number {
  if (d.w <= 0 || d.h <= 0 || room.w <= 0 || room.h <= 0) return 1;
  return Math.min(1, room.w / d.w, room.h / d.h);
}

/** The box a video shows in at `scale`: its scaled size, no larger than `room`. */
export const videoBox = (d: Dim, scale: number, room: Dim): Dim => ({ w: Math.min(room.w, d.w * scale), h: Math.min(room.h, d.h * scale) });

/** One axis of `focusIn`: kept where the picture covers the box. */
const clampAxis = (c: number, size: number, box: number) => (size <= box ? 0.5 : Math.min(1 - box / size / 2, Math.max(box / size / 2, c)));

/** `f` kept so the picture covers its box: centred on an axis where it fits. */
export function focusIn(f: Focus, d: Dim, scale: number, box: Dim): Focus {
  return { cx: clampAxis(f.cx, d.w * scale, box.w), cy: clampAxis(f.cy, d.h * scale, box.h) };
}

/** Where the picture sits in its box (`screen = video * scale + (x, y)`). */
export function viewOf(f: Focus, d: Dim, scale: number, box: Dim): View {
  const c = focusIn(f, d, scale, box);
  return { scale, x: box.w / 2 - c.cx * d.w * scale, y: box.h / 2 - c.cy * d.h * scale };
}

/** The focus after a drag of (dx, dy) screen px. */
export function panFocus(f: Focus, dx: number, dy: number, d: Dim, scale: number, box: Dim): Focus {
  const c = focusIn(f, d, scale, box);
  return focusIn({ cx: c.cx - dx / (d.w * scale), cy: c.cy - dy / (d.h * scale) }, d, scale, box);
}

/** The focus after a zoom from `from` to `to`, keeping the picture's point at `at` (px from the
 * box's centre) where it is. */
export function zoomFocus(f: Focus, at: { x: number; y: number }, d: Dim, from: number, to: number, box: Dim): Focus {
  const c = focusIn(f, d, from, box);
  const u = c.cx + at.x / (d.w * from);
  const v = c.cy + at.y / (d.h * from);
  return { cx: u - at.x / (d.w * to), cy: v - at.y / (d.h * to) };
}

/**
 * The `<video>`'s place in a box of `box` at `view`, sized rather than scaled so its controls keep
 * their size. `crop` (`cropsVideo`): only the part over the box, the picture cropped to it by
 * `object-view-box`; else the whole picture, the box clipping what's past it.
 */
export function videoPlacement(view: View, d: Dim, box: Dim, crop: boolean): CSSProperties {
  const w = d.w * view.scale;
  const h = d.h * view.scale;
  if (!crop) return { left: view.x, top: view.y, width: w, height: h };
  const left = Math.max(0, view.x);
  const top = Math.max(0, view.y);
  const right = Math.min(box.w, view.x + w);
  const bottom = Math.min(box.h, view.y + h);
  const px = (n: number) => `${Math.max(0, n / view.scale).toFixed(2)}px`;
  const cut = left > view.x + 0.5 || top > view.y + 0.5 || right < view.x + w - 0.5 || bottom < view.y + h - 0.5;
  return {
    left,
    top,
    width: right - left,
    height: bottom - top,
    objectViewBox: cut ? `inset(${px(top - view.y)} ${px(view.x + w - right)} ${px(view.y + h - bottom)} ${px(left - view.x)})` : undefined,
  };
}
