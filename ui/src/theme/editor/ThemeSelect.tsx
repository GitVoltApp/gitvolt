import { useAppState } from '../../app/state';
import { Select } from '../../ui/Select';
import { themeDef } from '../custom';
import { pickPageTheme } from '../system';
import { THEME_IDS, THEMES } from '../themes';
import { useEditedTheme } from './actions';

const BUILT_IN_CHOICES = THEME_IDS.map((id) => [id, THEMES[id].label] as const);

/** The theme as a dropdown (the app's own, never a native `<select>`): the built-ins, then
 * the custom themes. The theme's control in the settings search results; the page has the cards. */
export function ThemeSelect() {
  const { def, customs } = useEditedTheme();
  const choices = [...BUILT_IN_CHOICES, ...customs.map((t) => [t.id, t.name] as const)];
  return <Select<string> id="input-theme" aria-labelledby="label-theme" value={def.id} onChange={(v) => useAppState.getState().setSettings(pickPageTheme(v))} options={choices} />;
}

/** The light or the dark theme, while following the system: the same choices. An id that names
 * no theme shows as the one drawn for it (`themeDef`'s fallback). */
export function themeModeSelect(slot: 'lightTheme' | 'darkTheme') {
  return function ThemeModeSelect() {
    const { customs } = useEditedTheme();
    const id = useAppState((s) => s.settings[slot]);
    const choices = [...BUILT_IN_CHOICES, ...customs.map((t) => [t.id, t.name] as const)];
    const value = themeDef(id, customs).id;
    return <Select<string> id={`input-${slot}`} aria-labelledby={`label-${slot}`} value={value} onChange={(v) => useAppState.getState().setSettings({ [slot]: v })} options={choices} />;
  };
}
