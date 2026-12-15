import { create } from 'zustand';
import type { AppSettings } from '../api/gen/AppSettings';
import { useAppState } from '../app/state';
import { themeDef } from './custom';

/**
 * Following the system's light or dark mode (`AppSettings.themeFollowsSystem`). Off, `theme` is
 * the theme; on, the system's mode picks `lightTheme` or `darkTheme`, and a theme chosen anywhere
 * (the cards, the palette, a pasted or new custom theme) goes to the one shown now.
 */

type Themes = Pick<AppSettings, 'theme' | 'themeFollowsSystem' | 'lightTheme' | 'darkTheme' | 'customThemes'>;
export type ThemeSlot = 'theme' | 'lightTheme' | 'darkTheme';

const darkQuery = () => (typeof window !== 'undefined' && typeof window.matchMedia === 'function' ? window.matchMedia('(prefers-color-scheme: dark)') : null);

/** Whether the system is in dark mode now. Without a way to ask, dark, as the default theme is. */
export const systemIsDark = (): boolean => darkQuery()?.matches ?? true;

/** The system's mode, kept current by `watchSystemMode` (a change event, nothing polled). */
export const useSystemMode = create<{ dark: boolean }>(() => ({ dark: systemIsDark() }));

export function watchSystemMode(): () => void {
  const q = darkQuery();
  if (!q) return () => {};
  const changed = (e: MediaQueryListEvent) => useSystemMode.setState({ dark: e.matches });
  q.addEventListener('change', changed);
  useSystemMode.setState({ dark: q.matches });
  return () => q.removeEventListener('change', changed);
}

/** The setting that holds the theme shown in this mode. */
export const themeSlot = (s: Themes, dark: boolean): ThemeSlot => (!s.themeFollowsSystem ? 'theme' : dark ? 'darkTheme' : 'lightTheme');

export const shownThemeId = (s: Themes, dark: boolean): string => s[themeSlot(s, dark)];

/** Choosing `id`: the patch that shows it now. */
export const pickTheme = (s: Themes, dark: boolean, id: string): Partial<AppSettings> => ({ [themeSlot(s, dark)]: id });

/** `pickTheme` for the saved settings and the system's mode now. */
export const pickShownTheme = (id: string): Partial<AppSettings> => pickTheme(useAppState.getState().settings, useSystemMode.getState().dark, id);

/**
 * Settings › Theme's Light mode | Dark mode, while following: which mode's theme the page's cards
 * choose and its editors change. `null`: the system's mode now, as each visit to the page starts.
 */
export const useThemePageMode = create<{ dark: boolean | null }>(() => ({ dark: null }));

/** Whether Settings › Theme works on the dark mode's theme. */
export const pageDark = (): boolean => useThemePageMode.getState().dark ?? useSystemMode.getState().dark;

/** `pickTheme` for Settings › Theme: the mode its tabs say. */
export const pickPageTheme = (id: string): Partial<AppSettings> => pickTheme(useAppState.getState().settings, pageDark(), id);

/**
 * Turning following on or off, changing as little as it can: on, the theme becomes the light or
 * the dark one by its own kind (the other keeps what it was); off, the theme is the one shown now.
 */
export function followSystemPatch(s: Themes, on: boolean, dark: boolean): Partial<AppSettings> {
  if (on === s.themeFollowsSystem) return {};
  if (!on) return { themeFollowsSystem: false, theme: shownThemeId(s, dark) };
  const kind = themeDef(s.theme, s.customThemes ?? []).kind;
  return { themeFollowsSystem: true, [kind === 'light' ? 'lightTheme' : 'darkTheme']: s.theme };
}
