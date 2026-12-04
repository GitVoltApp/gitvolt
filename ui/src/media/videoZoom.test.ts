import { describe, expect, it } from 'vitest';
import { CENTRE, focusIn, videoBox, videoFit, videoPlacement, viewOf, zoomFocus } from './videoZoom';

const d = { w: 1000, h: 500 };
const room = { w: 500, h: 400 };

describe('video zoom', () => {
  it("fits as max-width and max-height do: smaller to fit, never larger than the video's own size", () => {
    expect(videoFit(d, room)).toBe(0.5);
    expect(videoFit({ w: 200, h: 100 }, room)).toBe(1);
    expect(videoFit(d, { w: 0, h: 0 })).toBe(1);
  });

  it('a box no larger than the room, the focus centred on an axis where the picture fits', () => {
    expect(videoBox(d, 2, room)).toEqual({ w: 500, h: 400 });
    expect(videoBox(d, 0.25, room)).toEqual({ w: 250, h: 125 });
    expect(focusIn({ cx: 0, cy: 0.9 }, d, 0.25, videoBox(d, 0.25, room))).toEqual(CENTRE);
    expect(focusIn({ cx: 0, cy: 1 }, d, 2, room)).toEqual({ cx: 0.125, cy: 0.8 });
  });

  it('a zoom keeps the point under the pointer where it is', () => {
    const at = { x: 100, y: -50 };
    const f = zoomFocus(CENTRE, at, d, 1, 2, room);
    const before = viewOf(CENTRE, d, 1, room);
    const after = viewOf(f, d, 2, room);
    const under = (v: typeof before) => [(room.w / 2 + at.x - v.x) / v.scale, (room.h / 2 + at.y - v.y) / v.scale];
    under(after).forEach((v, i) => expect(v).toBeCloseTo(under(before)[i], 6));
  });

  it("an uncropped picture is the element; a cropped one's element is the part over the box", () => {
    expect(videoPlacement({ scale: 0.5, x: 0, y: 0 }, d, { w: 500, h: 250 }, true)).toEqual({ left: 0, top: 0, width: 500, height: 250, objectViewBox: undefined });
    expect(videoPlacement({ scale: 1, x: 100, y: -100 }, d, { w: 800, h: 300 }, true)).toEqual({ left: 100, top: 0, width: 700, height: 300, objectViewBox: 'inset(100.00px 300.00px 100.00px 0.00px)' });
  });
});
