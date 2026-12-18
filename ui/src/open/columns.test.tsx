import { act, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { THREE_COLUMNS_FROM, useOpenColumns } from './columns';

describe('useOpenColumns', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('three columns from THREE_COLUMNS_FROM wide, two under it, following the window', () => {
    let wide = false;
    let changed = () => {};
    vi.stubGlobal('matchMedia', (query: string) => ({
      get matches() { return wide; },
      media: query,
      addEventListener: (_: string, f: () => void) => { changed = f; },
      removeEventListener: vi.fn(),
    }));
    const { result } = renderHook(() => useOpenColumns());
    expect(THREE_COLUMNS_FROM).toBe(1200);
    expect(result.current).toBe(2);
    act(() => { wide = true; changed(); });
    expect(result.current).toBe(3);
  });
});
