import { describe, expect, it, vi } from 'vitest';
import type { CustomTheme } from '../api/gen/CustomTheme';

vi.mock('../api/client', () => ({ api: { saveSettings: vi.fn(async () => null), saveProfile: vi.fn(async () => null) } }));

const { followSystemPatch, pickTheme, shownThemeId, themeSlot } = await import('./system');

const off = { theme: 'nord', themeFollowsSystem: false, lightTheme: 'solarized-light', darkTheme: 'dracula', customThemes: [] as CustomTheme[] };
const on = { ...off, themeFollowsSystem: true };

describe('following the system', () => {
  it("shows the theme while off, and the system's mode's theme while on", () => {
    expect([shownThemeId(off, true), shownThemeId(off, false)]).toEqual(['nord', 'nord']);
    expect([shownThemeId(on, true), shownThemeId(on, false)]).toEqual(['dracula', 'solarized-light']);
    expect([themeSlot(on, true), themeSlot(on, false), themeSlot(off, false)]).toEqual(['darkTheme', 'lightTheme', 'theme']);
  });

  it("a theme picked is the shown mode's", () => {
    expect(pickTheme(off, true, 'monokai')).toEqual({ theme: 'monokai' });
    expect(pickTheme(on, true, 'monokai')).toEqual({ darkTheme: 'monokai' });
    expect(pickTheme(on, false, 'light')).toEqual({ lightTheme: 'light' });
  });

  it('turning it on makes the theme the light or the dark one by its kind; off, the theme is the one shown', () => {
    expect(followSystemPatch(off, true, false)).toEqual({ themeFollowsSystem: true, darkTheme: 'nord' });
    expect(followSystemPatch({ ...off, theme: 'solarized-light' }, true, true)).toEqual({ themeFollowsSystem: true, lightTheme: 'solarized-light' });
    const paper: CustomTheme = { id: 'custom-0a1b2c3d', name: 'Paper', base: 'light', colors: {}, graph: [] };
    expect(followSystemPatch({ ...off, theme: paper.id, customThemes: [paper] }, true, true)).toEqual({ themeFollowsSystem: true, lightTheme: paper.id });
    expect(followSystemPatch(on, false, false)).toEqual({ themeFollowsSystem: false, theme: 'solarized-light' });
    expect(followSystemPatch(on, true, false)).toEqual({});
  });
});
