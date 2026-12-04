import { ICONS } from '../menu/icons';
import { registerMenu } from '../menu/registry';
import type { MenuRow } from '../menu/types';
import type { DateColumnTime } from '../api/gen/DateColumnTime';
import type { HideableColumn } from './columns';

/** The `column` menu's target: the repo's hidden columns and how to toggle one, and which time
 * the Date column shows (an app setting). */
export interface ColumnTarget { hidden: ReadonlySet<HideableColumn>; toggle(col: HideableColumn): void; dateTime: DateColumnTime; setDateTime(t: DateColumnTime): void }

/** The Date column's name, by the time it shows. */
export const dateColumnName = (t: DateColumnTime) => (t === 'author' ? 'Author date / time' : 'Commit date / time');

/** The hideable columns, in table order, by the name the menu shows. */
export const columnNames = (t: DateColumnTime): ReadonlyArray<readonly [HideableColumn, string]> => [['labels', 'Branch / Tag'], ['author', 'Author'], ['date', dateColumnName(t)], ['sha', 'SHA']];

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
  rows: (t) => columnNames(t.dateTime).map(([col, name]): MenuRow => {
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
