import { SettingRow } from '../../settings/frame/SettingRow';
import { SettingsGroup } from '../../settings/frame/SettingsPage';
import { useSettingsPaste } from '../../settings/paste';
import type { SettingsCtx } from '../../settings/registry';
import { useAppState } from '../../app/state';
import { ChoiceGroup } from '../../settings/frame/controls';
import { useSystemMode, useThemePageMode } from '../system';
import { pasteTheme } from './actions';
import { EditingStrip } from './EditingStrip';
import { LaneColours } from './LaneColours';
import { LivePreview } from './LivePreview';
import { ThemeCards } from './ThemeCards';
import { ThemeColourList } from './ThemeColourList';
import './editor.css';

const MODES = [['light', 'Light mode'], ['dark', 'Dark mode']] as const;

/** While following the system: which mode's theme the cards choose and the editors change, and
 * show meanwhile (system.ts's `useThemePageMode`). It starts on the system's mode. */
function ThemeModeTabs() {
  const system = useSystemMode((s) => s.dark);
  const dark = useThemePageMode((s) => s.dark) ?? system;
  return (
    <div className="setting-control theme-mode-tabs">
      <span id="label-themePageMode" className="visually-hidden">The theme for</span>
      <ChoiceGroup<'light' | 'dark'> id="themePageMode" value={dark ? 'dark' : 'light'} options={MODES} onChange={(m) => useThemePageMode.setState({ dark: m === 'dark' })} />
    </div>
  );
}

/** Settings › Theme: following the system's light or dark mode, the theme cards (under the mode
 * tabs while following) and the editing strip, the lane colours, and the colours beside a live
 * preview. Ctrl+V on the page pastes a theme. */
export function ThemeBody({ ctx }: { ctx: SettingsCtx }) {
  useSettingsPaste(pasteTheme);
  const following = useAppState((s) => s.settings.themeFollowsSystem);
  return (
    <>
      <SettingsGroup title="Theme" bare>
        <div className="settings-card theme-follow"><SettingRow id="themeFollowsSystem" ctx={ctx} /></div>
        <div data-setting-id="theme" id="setting-theme">
          {following && <ThemeModeTabs />}
          <ThemeCards />
          <EditingStrip />
        </div>
      </SettingsGroup>
      <SettingsGroup title="Graph lanes" hint="drag to reorder, click to change" bare>
        <div data-setting-id="graphColors" id="setting-graphColors"><LaneColours /></div>
      </SettingsGroup>
      <SettingsGroup title="Colours" bare>
        <div data-setting-id="themeColours" id="setting-themeColours" className="theme-colours-page">
          <ThemeColourList />
          <LivePreview />
        </div>
      </SettingsGroup>
    </>
  );
}
