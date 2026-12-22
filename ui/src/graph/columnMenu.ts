import { ICONS } from '../menu/icons';
import { registerMenu } from '../menu/registry';
import type { MenuRow } from '../menu/types';
import type { DateColumnTime } from '../api/gen/DateColumnTime';
import type { PipelineColumn } from '../api/gen/PipelineColumn';
import { DEFAULT_COLUMN_ORDER, type ColumnItem, type ColumnOrder } from './columnOrder';
import type { HideableColumn } from './columns';

/** The `column` menu's target: the repo's hidden columns and how to toggle one, which time the Date
 * column shows, and which commits' pipelines the Pipeline status column does (app settings;
 * `pipelines` null: a repository without a forge has no such column); `move`: the column under the pointer and the
 * order each step makes (null: at that edge), `moved`: the order isn't the default. */
export interface ColumnTarget { hidden: ReadonlySet<HideableColumn>; toggle(col: HideableColumn): void; dateTime: DateColumnTime; setDateTime(t: DateColumnTime): void; pipelines: PipelineColumn | null; setPipelines(p: PipelineColumn): void; move: { item: ColumnItem; left: ColumnOrder | null; right: ColumnOrder | null } | null; moved: boolean; setOrder(o: ColumnOrder): void }

/** The Date column's name, by the time it shows. */
export const dateColumnName = (t: DateColumnTime) => (t === 'author' ? 'Author date / time' : 'Commit date / time');

/** The hideable columns, in table order, by the name the menu shows. */
export const columnNames = (t: DateColumnTime): ReadonlyArray<readonly [HideableColumn, string]> => [['labels', 'Branch / Tag'], ['pipeline', 'Pipeline status'], ['author', 'Author'], ['date', dateColumnName(t)], ['sha', 'SHA']];

/** What moves, by the name Settings and the tooltips show. */
export const itemName = (item: ColumnItem, t: DateColumnTime): string =>
  ({ graph: 'Branch / Tag and Graph', pipeline: 'Pipeline status', message: 'Commit message', author: 'Author', date: dateColumnName(t), sha: 'SHA' })[item];

/** Which commits have a pipeline status, by the menu's label and tooltip. */
const PIPELINE_MODES: ReadonlyArray<readonly [PipelineColumn, string, string]> = [
  ['off', 'No pipeline status', 'Hide the Pipeline status column everywhere and never ask the forge for it'],
  ['branchTips', 'Pipeline status of branch tips', 'Ask the forge about the pushed branch tips on screen'],
  ['all', 'Pipeline status of all visible commits', 'Ask the forge about every pushed commit on screen (on Forgejo, branch tips only)'],
];

/** The Date column's two times, by the menu's label and tooltip. */
const DATE_TIMES: ReadonlyArray<readonly [DateColumnTime, string, string]> = [
  ['commit', 'Date shows commit time', 'The Date column shows when each commit was committed'],
  ['author', 'Date shows author time', 'The Date column shows when each commit was authored'],
];

// Every column except Graph and Message can be hidden (per repo). Right-click the
// graph table's header.
registerMenu<ColumnTarget, object>({
  id: 'column.visibility',
  kind: 'column',
  group: 'columns',
  order: 0,
  // Without a forge, or switched off, there's no Pipeline status column to hide.
  rows: (t) => columnNames(t.dateTime).filter(([col]) => col !== 'pipeline' || (t.pipelines !== null && t.pipelines !== 'off')).map(([col, name]): MenuRow => {
    const hidden = t.hidden.has(col);
    return {
      kind: 'action',
      id: `column.${col}`,
      label: `${hidden ? 'Show' : 'Hide'} ${name}`,
      icon: hidden ? ICONS.show : ICONS.hide,
      tooltip: `${hidden ? 'Show' : 'Hide'} the ${name} column for this repository`,
      run: () => t.toggle(col),
    };
  }),
});

// The column under the pointer a place to the left or right, and the default order back when it isn't.
registerMenu<ColumnTarget, object>({
  id: 'column.order',
  kind: 'column',
  group: 'order',
  order: 0,
  rows: (t) => {
    const rows: MenuRow[] = [];
    if (t.move) {
      const { item, left, right } = t.move;
      const what = `the ${itemName(item, t.dateTime)} ${item === 'graph' ? 'columns' : 'column'}`;
      const step = (side: 'left' | 'right', label: string, to: ColumnOrder | null): MenuRow => ({
        kind: 'action',
        id: side === 'left' ? 'column.moveLeft' : 'column.moveRight',
        label,
        icon: side === 'left' ? ICONS.moveLeft : ICONS.moveRight,
        tooltip: `Move ${what} one place ${side}, in every repository`,
        disabledReason: to ? undefined : `Nothing is ${side} of ${what}`,
        run: () => { if (to) t.setOrder(to); },
      });
      rows.push(step('left', 'Move left', left), step('right', 'Move right', right));
    }
    if (t.moved) rows.push({ kind: 'action', id: 'column.resetOrder', label: 'Reset column order', icon: ICONS.reset, tooltip: "Put the graph's columns back in their default order", run: () => t.setOrder(DEFAULT_COLUMN_ORDER) });
    return rows;
  },
});

// Which time the Date column shows, the chosen one checked.
registerMenu<ColumnTarget, object>({
  id: 'column.dateTime',
  kind: 'column',
  group: 'dateTime',
  order: 0,
  rows: (t) => DATE_TIMES.map(([time, label, tooltip]): MenuRow => ({
    kind: 'action',
    id: `column.dateTime.${time}`,
    label,
    icon: t.dateTime === time ? ICONS.check : ICONS.time,
    tooltip,
    run: () => t.setDateTime(time),
  })),
});

// Which commits' pipelines the Pipeline status column shows, the chosen one checked. Choosing what to
// show shows a hidden column too.
registerMenu<ColumnTarget, object>({
  id: 'column.pipelines',
  kind: 'column',
  group: 'pipelines',
  order: 0,
  when: (t) => t.pipelines !== null,
  rows: (t) => PIPELINE_MODES.map(([mode, label, tooltip]): MenuRow => ({
    kind: 'action',
    id: `column.pipeline.${mode}`,
    label,
    icon: t.pipelines === mode ? ICONS.check : ICONS.pipeline,
    tooltip,
    run: () => {
      if (mode !== 'off' && t.hidden.has('pipeline')) t.toggle('pipeline');
      t.setPipelines(mode);
    },
  })),
});
