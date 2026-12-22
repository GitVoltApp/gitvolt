import { GitBranch } from 'lucide-react';
import type { CollapsePlacement } from '../../api/gen/CollapsePlacement';
import type { DateColumnTime } from '../../api/gen/DateColumnTime';
import type { DateFormat } from '../../api/gen/DateFormat';
import type { PipelineColumn } from '../../api/gen/PipelineColumn';
import { useRuntime } from '../../app/runtime';
import { flushSaves, useAppState } from '../../app/state';
import { resetAvatars } from '../../avatars/avatarStore';
import { refreshPresetViews } from '../../presets/store';
import { isDefaultOrder, readOrder } from '../../graph/columnOrder';
import { registerKeyHints } from '../../shortcuts/hints';
import { appSetting, useSettingValue } from '../bindings';
import { selectControl, switchControl } from '../frame/controls';
import { NumberField } from '../frame/fields';
import { ColumnOrderControl } from './ColumnOrderControl';
import { registerSettings, registerSettingsPage, settingDef, type SettingsCtx } from '../registry';

const COMMIT_LIMIT_MAX = 50_000;
const PLACEMENTS: Array<[CollapsePlacement, string]> = [['keepDateOrder', 'Keep date order'], ['pullTogether', 'Pull together']];
const DATE_TIMES: Array<[DateColumnTime, string]> = [['commit', 'Commit time'], ['author', 'Author time']];
const PIPELINES: Array<[PipelineColumn, string]> = [['off', 'Off'], ['branchTips', 'Branch tips'], ['all', 'All visible commits']];
const DATE_CHOICES: Array<[DateFormat, string]> = [['ymd12h', '2026-09-26 @ 3:14 PM'], ['ymd24h', '2026-09-26 15:14'], ['dmy24h', '26/09/2026 15:14'], ['dmydot24h', '26.09.2026 15:14'], ['mdy12h', '09/26/2026 3:14 PM']];

/** The shown tab reloads its graph with the new limit. */
function refreshActiveTab() {
  const tab = useAppState.getState().profile.activeTab;
  if (tab && useRuntime.getState().tabs[tab]?.repo) void useRuntime.getState().refresh(tab);
}
// The backend learns the setting with the save; what it answers changes after that.
const askAvatarsAgain = () => void flushSaves().then(() => resetAvatars());

function CommitLimitControl({ ctx }: { ctx: SettingsCtx }) {
  const [limit, set] = useSettingValue<number>(settingDef('commitLimit')!, ctx);
  return <NumberField id="commitLimit" value={limit} min={1} max={COMMIT_LIMIT_MAX} step={100} onCommit={set} />;
}

const offs = [
  registerSettingsPage({ id: 'graph', label: 'Graph', scope: 'app', order: 30, icon: GitBranch, summary: 'How the commit graph loads and draws. Branch visibility is in Branch presets.' }),
  registerSettings([
    {
      id: 'commitLimit', label: 'Commits loaded in the graph', page: 'graph', group: 'History',
      keywords: 'window history limit',
      description: 'Newest first. More is slower on a big history.',
      Control: CommitLimitControl, binding: appSetting('commitLimit', 2000, refreshActiveTab),
    },
    {
      id: 'relativeDates', label: 'Show relative dates', page: 'graph', group: 'Dates',
      keywords: 'relative ago yesterday humanize',
      description: '"5 minutes ago", "yesterday", "3 weeks ago". The exact format below shows on hover.',
      Control: switchControl('relativeDates'), binding: appSetting('relativeDates', false),
    },
    {
      id: 'dateFormat', label: 'Date format', page: 'graph', group: 'Dates', labelFor: 'group',
      keywords: 'time 24h 12h graph column',
      description: 'The exact date: in the graph, details, compare and find, or on hover under relative dates.',
      Control: selectControl('dateFormat', DATE_CHOICES), binding: appSetting('dateFormat', 'ymd12h'),
    },
    {
      id: 'dateColumnTime', label: 'Date column shows', page: 'graph', group: 'Dates',
      keywords: 'author committer commit time date column graph',
      description: "The commit time, or the author time: when the change was first written, kept through rebases and cherry-picks. Also in the graph header's right-click menu.",
      Control: selectControl('dateColumnTime', DATE_TIMES), binding: appSetting('dateColumnTime', 'commit'),
    },
    {
      id: 'pipelineColumn', label: 'Pipeline status', page: 'graph', group: 'Columns',
      keywords: 'ci checks pipeline status column graph commits branch forge github gitlab forgejo requests',
      description: "The graph's column of pipelines and checks, for a repository on a forge you have an account on. Only pushed commits on screen are asked about, and only running ones again and again. On Forgejo, always branch tips: it takes a request per commit. Also in the graph header's right-click menu.",
      Control: selectControl('pipelineColumn', PIPELINES), binding: appSetting('pipelineColumn', 'branchTips'),
    },
    {
      id: 'columnOrder', label: 'Column order', page: 'graph', group: 'Columns', labelFor: 'group',
      keywords: 'columns order reorder move position drag left right branch tag graph pipeline message author date sha',
      description: "The graph's columns, left to right, in every repository. A hidden column keeps its place. Also by dragging a column's header, or in its right-click menu.",
      // A damaged list that reads as the default order has nothing to restore.
      Control: ColumnOrderControl, binding: appSetting('columnOrder', [], undefined, (a, b) => a === b || (isDefaultOrder(readOrder(a)) && isDefaultOrder(readOrder(b)))),
    },
    {
      id: 'gravatar', label: 'From Gravatar', page: 'graph', group: 'Avatars',
      keywords: 'avatar privacy images',
      description: "Looked up by a hash of the author's email, never the email itself. Off shows initials and makes no request.",
      Control: switchControl('gravatar'), binding: appSetting('gravatar', true, askAvatarsAgain),
    },
    {
      id: 'forgeAvatars', label: 'From your forge accounts', page: 'graph', group: 'Avatars',
      keywords: 'avatar gitlab github forge privacy images',
      description: "Asks the forge hosting the repository, when you have an account there, so colleagues without Gravatar get their avatar. Sends authors' emails (or names) to that forge. With From Gravatar on, a GitHub noreply address also gets GitHub's public avatar by its user id alone, without an account.",
      Control: switchControl('forgeAvatars'), binding: appSetting('forgeAvatars', true, askAvatarsAgain),
    },
    {
      id: 'collapseHoverOpen', label: 'Open collapsed commits on hover', page: 'graph', group: 'Hidden commits',
      keywords: 'branch presets collapsed folded reveal panel hover hidden commits',
      description: 'Hovering a "⋮ N more commits" row or a folded merge opens them over the graph: the dotted lane at once, the rest of the row after a moment. Off: click the row.',
      Control: switchControl('collapseHoverOpen'), binding: appSetting('collapseHoverOpen', true),
    },
    {
      id: 'collapsePlacement', label: 'Collapsed branches', page: 'graph', group: 'Hidden commits', labelFor: 'group',
      keywords: 'branch presets collapse placement date order pull together oldest commit',
      description: "Keep date order leaves a collapsed branch's oldest commit at its date, a dotted lane running down to it; Pull together moves it up under the ⋮ row.",
      Control: selectControl('collapsePlacement', PLACEMENTS), binding: appSetting('collapsePlacement', 'keepDateOrder', () => refreshPresetViews()),
    },
  ]),
  registerKeyHints([{ id: 'key.columns.move', section: 'Settings', label: 'Move the focused graph column up or down', keys: ['Alt+↑', 'Alt+↓'], context: 'on the Graph page', source: 'presets/settings/sortableKeys.ts' }]),
];
import.meta.hot?.dispose(() => offs.forEach((off) => off()));
