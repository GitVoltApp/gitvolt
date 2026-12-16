import { Palette } from 'lucide-react';
import { useAppState } from '../../app/state';
import { ThemeBody } from '../../theme/editor/ThemeBody';
import { ThemeSelect, themeModeSelect } from '../../theme/editor/ThemeSelect';
import { followSystemPatch, pageDark, useThemePageMode } from '../../theme/system';
import { appSetting, type SettingBinding } from '../bindings';
import { switchControl } from '../frame/controls';
import { registerSettings, registerSettingsPage } from '../registry';

/** Turning it on or off keeps the theme on screen (system.ts's `followSystemPatch`): off, the mode
 * tab's while the page shows one. On or off, the tabs start over on the system's mode. */
const followSystem = (): SettingBinding<boolean> => ({
  get: () => useAppState.getState().settings.themeFollowsSystem,
  set: (on) => {
    const dark = pageDark();
    useThemePageMode.setState({ dark: null });
    useAppState.getState().setSettings(followSystemPatch(useAppState.getState().settings, on, dark));
  },
  defaultValue: false,
  subscribe: (cb) => useAppState.subscribe(cb),
});
// The page sets these with the cards under Light mode and Dark mode: their dropdowns are only search results'.
const onlyInSearch = () => false;
const MODE_KEYWORDS = 'system os appearance automatic auto light dark mode follow match night day';

const offs = [
  registerSettingsPage({ id: 'theme', label: 'Theme', scope: 'app', order: 25, icon: Palette, summary: 'The colours of the app, the commit graph and the editors. Density and fonts are under Appearance.', Body: ThemeBody }),
  registerSettings([
    // Before `theme`: Reset all turns following off (the theme becomes the shown one) before it resets the theme.
    {
      id: 'themeFollowsSystem', label: "Follow the system's light or dark mode", page: 'theme', group: 'Theme',
      keywords: MODE_KEYWORDS,
      description: "The light theme while the system is in light mode, the dark theme while it's in dark mode. Light mode and Dark mode above the cards say which one you're choosing.",
      Control: switchControl('themeFollowsSystem'), binding: followSystem,
    },
    {
      id: 'lightTheme', label: 'Light theme', page: 'theme', group: 'Theme', labelFor: 'group',
      keywords: MODE_KEYWORDS, description: 'The theme while the system is in light mode.',
      Control: themeModeSelect('lightTheme'), binding: appSetting('lightTheme', 'light'), useShown: onlyInSearch,
    },
    {
      id: 'darkTheme', label: 'Dark theme', page: 'theme', group: 'Theme', labelFor: 'group',
      keywords: MODE_KEYWORDS, description: 'The theme while the system is in dark mode.',
      Control: themeModeSelect('darkTheme'), binding: appSetting('darkTheme', 'default-dark'), useShown: onlyInSearch,
    },
    {
      id: 'theme', label: 'Theme', page: 'theme', group: 'Theme', labelFor: 'group',
      keywords: 'colour color scheme dark light default monokai darcula dracula one dark solarized github nord',
      description: 'The colours of the app and the commit graph.',
      // The page shows the theme cards (ThemeBody); this is the theme's control in search results.
      Control: ThemeSelect, binding: appSetting('theme', 'default-dark'),
    },
    {
      id: 'graphColors', label: 'Graph lanes', page: 'theme', group: 'Graph lanes',
      keywords: 'colour color branch lane graph palette override reorder',
      description: "The commit graph's ten lane colours. Changing one on a built-in theme makes a custom copy of it.",
    },
    {
      id: 'themeColours', label: 'Colours', page: 'theme', group: 'Colours',
      keywords: 'colour color token background text accent diff custom',
      description: "The theme's colours, each with a picker. Changing one on a built-in theme makes a custom copy of it.",
    },
  ]),
];
import.meta.hot?.dispose(() => offs.forEach((off) => off()));
