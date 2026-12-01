import { renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const api = vi.hoisted(() => ({ recheckRepo: vi.fn(async () => null) }));
vi.mock('../api/client', () => ({ api }));
const focus = vi.hoisted(() => ({ cb: null as ((f: boolean) => void) | null, off: vi.fn() }));
vi.mock('./platform', () => ({
  platform: {
    onFocusChanged: (cb: (f: boolean) => void) => {
      focus.cb = cb;
      return focus.off;
    },
  },
}));

const { FOCUS_RECHECK_MS, FocusRecheck, useFocusRecheck } = await import('./focusRecheck');

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
});
afterEach(() => vi.useRealTimers());

describe('FocusRecheck', () => {
  it('checks once the window has kept the focus a moment, and never while it keeps it', async () => {
    const recheck = vi.fn(async () => {});
    const r = new FocusRecheck(recheck);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS - 1);
    expect(recheck).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(recheck).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(recheck).toHaveBeenCalledTimes(1);
  });

  it('alt-tabbing past the window checks nothing; quick flips end in one check', async () => {
    const recheck = vi.fn(async () => {});
    const r = new FocusRecheck(recheck);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(100);
    r.onFocus(false);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(recheck).not.toHaveBeenCalled();
    for (const f of [true, false, true, false, true]) {
      r.onFocus(f);
      await vi.advanceTimersByTimeAsync(50);
    }
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(recheck).toHaveBeenCalledTimes(1);
  });

  it('runs one check at a time: a focus during one asks for one more after it', async () => {
    let finish = () => {};
    const recheck = vi.fn(() => new Promise<void>((res) => { finish = res; }));
    const r = new FocusRecheck(recheck);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    r.onFocus(false);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    r.onFocus(false);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(recheck).toHaveBeenCalledTimes(1);
    finish();
    await vi.advanceTimersByTimeAsync(0);
    expect(recheck).toHaveBeenCalledTimes(2);
    finish();
    await vi.advanceTimersByTimeAsync(0);
    expect(recheck).toHaveBeenCalledTimes(2);
  });

  it('a failed check is dropped, and stopping cancels a pending one', async () => {
    const recheck = vi.fn(async () => { throw new Error('gone'); });
    const r = new FocusRecheck(recheck);
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(recheck).toHaveBeenCalledTimes(1);
    r.onFocus(true);
    r.stop();
    r.onFocus(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(recheck).toHaveBeenCalledTimes(1);
  });
});

describe('useFocusRecheck', () => {
  it("rechecks the shown tab's repository when the window gets the focus back, until unmounted", async () => {
    const { unmount } = renderHook(() => useFocusRecheck(4));
    focus.cb!(true);
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(api.recheckRepo).toHaveBeenCalledWith(4);
    focus.cb!(true);
    unmount();
    expect(focus.off).toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(FOCUS_RECHECK_MS);
    expect(api.recheckRepo).toHaveBeenCalledTimes(1);
  });

  it('a tab with no repository yet checks nothing', () => {
    focus.cb = null;
    renderHook(() => useFocusRecheck(undefined));
    expect(focus.cb).toBeNull();
  });
});
