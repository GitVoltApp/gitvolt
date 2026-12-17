// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';
import { changeMarks, createHoverTracker, dimmed, regionMarks, resolveMarkColors } from './lineMarks';

const colors = { current: '#111111', incoming: '#222222', base: '#333333', change: '#44444499' };

describe('regionMarks', () => {
  it('colours each side in the overview ruler\'s left lane, the output\'s across it', () => {
    expect(regionMarks(colors, 'current').overviewRuler).toEqual({ color: '#111111', position: 1 });
    expect(regionMarks(colors, 'incoming').overviewRuler).toEqual({ color: '#222222', position: 1 });
    expect(regionMarks(colors, 'unresolved').overviewRuler.position).toBe(7);
  });
  it('shows a resolved output region dimmer than an unresolved one', () => {
    const un = regionMarks(colors, 'unresolved');
    const re = regionMarks(colors, 'resolved');
    expect(un.overviewRuler.color).toBe('#333333');
    expect(re.overviewRuler.color).toBe(dimmed('#333333'));
  });
  it('marks a side\'s own change in the right lane, no minimap anywhere', () => {
    expect(changeMarks(colors)).toEqual({ overviewRuler: { color: '#44444499', position: 4 } });
    expect('minimap' in regionMarks(colors, 'current')).toBe(false);
  });
});

describe('resolveMarkColors', () => {
  it('reads the conflict tokens from the root', () => {
    document.documentElement.style.setProperty('--conflict-ours', '#010203');
    expect(resolveMarkColors().current).toBe('#010203');
    document.documentElement.style.setProperty('--green', '#5cb85c');
    expect(resolveMarkColors().change).toBe('#5cb85c99');
  });
});

describe('createHoverTracker', () => {
  it('moves with the pointer, clears on leave, and fires only on a change', () => {
    const on = vi.fn();
    const t = createHoverTracker(on);
    t.move(3);
    t.move(3);
    expect(on).toHaveBeenCalledTimes(1);
    t.move(4);
    expect(t.current()).toBe(4);
    t.move(undefined);
    expect(t.current()).toBeNull();
    t.move(5);
    t.leave();
    expect(on).toHaveBeenLastCalledWith(null);
  });
});
