import { CircleCheck, Clock, GitBranch, GitGraph, MessageSquare, User } from 'lucide-react';
import type { KeyboardEvent, MouseEvent } from 'react';
import { buildMenu } from '../menu/registry';
import { openContextMenu, openMenuAt } from '../menu/menuStore';
import { ColumnResizer } from './ColumnResizer';
import { useAppState } from '../app/state';
import type { DateColumnTime } from '../api/gen/DateColumnTime';
import type { PipelineColumn } from '../api/gen/PipelineColumn';
import { HoverTooltip } from '../ui/HoverTooltip';
import { dateColumnName, type ColumnTarget } from './columnMenu';
import { handleShown, useColumnPrefs, type ColumnWidths, type HideableColumn } from './columns';
import { HeaderCell } from './HeaderCell';
import { PinButton } from './PinButton';

/** Below this Graph column width the header pin button shows only its icon (the trunk name needs room beside the GRAPH title). */
const PIN_FULL_MIN = 130;
/** The `column` menu's toggle (stable: the store's action). */
const toggleHidden = (col: HideableColumn) => useColumnPrefs.getState().toggleHidden(col);
const setDateTime = (dateColumnTime: DateColumnTime) => useAppState.getState().setSettings({ dateColumnTime });
const setPipelines = (pipelineColumn: PipelineColumn) => useAppState.getState().setSettings({ pipelineColumn });

/** The column headers. Outside the scroll container (so it stays put vertically), and translated by
 * the table's scrollLeft so it tracks horizontal scrolling. */
export function GraphHeader({ cols, viewportW, scrollLeft, hidden, graphMax, pipelines = false }: { cols: ColumnWidths; viewportW: number; scrollLeft: number; hidden: ReadonlySet<HideableColumn>; graphMax: number; /** The repository's forge can tell pipelines (`pipelinesOffered`). */ pipelines?: boolean }) {
  const dateTime = useAppState((s) => s.settings.dateColumnTime);
  const pipelineMode = useAppState((s) => s.settings.pipelineColumn);
  const dateName = dateColumnName(dateTime);
  const columnMenu = () => buildMenu<ColumnTarget, object>('column', { hidden: useColumnPrefs.getState().hidden, toggle: toggleHidden, dateTime, setDateTime, pipelines: pipelines ? pipelineMode : null, setPipelines }, {});
  const onHeaderMenu = (e: MouseEvent) => openContextMenu(e, columnMenu);
  // The same menu from the keyboard (the menu key, Shift+F10), while a header control (a resize
  // handle) has focus: opened below that column's header cell.
  const onHeaderKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (!(e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) || e.ctrlKey || e.altKey || e.metaKey) return;
    e.preventDefault();
    e.stopPropagation();
    const at = e.target instanceof Element ? e.target.closest('[data-col]') : null;
    openMenuAt(at ?? e.currentTarget, columnMenu());
  };
  // Right-click: the `column` menu, to hide or show columns.
  return (
    <div className="graph-header" onContextMenu={onHeaderMenu} onKeyDown={onHeaderKeyDown}>
      <div className="graph-header-inner" style={{ width: Math.max(cols.total, viewportW), transform: `translateX(${-scrollLeft}px)` }}>
        {/* Every handle is on the right edge of the column it resizes; SHA's is the table's last edge.
            A hidden column has no header cell, and a handle whose trade partner is hidden goes
            too (columns.ts handleShown). At its minimum a column's title is its icon. */}
        {cols.labels > 0 && <span data-col="labels" style={{ width: cols.labels }}><HeaderCell col="labels" width={cols.labels} title="BRANCH / TAG" name="Branch / Tag" icon={GitBranch} /><ColumnResizer col="labels" name="Branch / Tag" cols={cols} available={viewportW} /></span>}
        <span data-col="graph" style={{ width: cols.graph }}><HeaderCell col="graph" width={cols.graph} title="GRAPH" name="Graph" icon={GitGraph} /><PinButton compact={cols.graph < PIN_FULL_MIN} /><ColumnResizer col="graph" name="Graph" cols={cols} available={viewportW} graphMax={graphMax} /></span>
        {cols.pipeline > 0 && <span data-col="pipeline" style={{ width: cols.pipeline }}><HoverTooltip content="Pipeline status"><span className="col-icon" role="img" aria-label="Pipeline status"><CircleCheck size={13} aria-hidden /></span></HoverTooltip></span>}
        <span data-col="message" style={{ width: cols.message }}><HeaderCell col="message" width={cols.message} title="COMMIT MESSAGE" name="Commit message" icon={MessageSquare} />{handleShown('message', hidden) && <ColumnResizer col="message" name="Commit message" cols={cols} available={viewportW} />}</span>
        {cols.author > 0 && <span data-col="author" style={{ width: cols.author }}><HeaderCell col="author" width={cols.author} title="AUTHOR" name="Author" icon={User} />{handleShown('author', hidden) && <ColumnResizer col="author" name="Author" cols={cols} available={viewportW} />}</span>}
        {cols.date > 0 && <span data-col="date" style={{ width: cols.date }}><HeaderCell col="date" width={cols.date} title={dateName.toUpperCase()} name={dateName} icon={Clock} />{handleShown('date', hidden) && <ColumnResizer col="date" name="Date" cols={cols} available={viewportW} />}</span>}
        {cols.sha > 0 && <span data-col="sha" style={{ width: cols.sha }}><span className="col-title">SHA</span>{handleShown('sha', hidden) && <ColumnResizer col="sha" name="SHA" cols={cols} available={viewportW} />}</span>}
        {/* Blank and not resizable: the empty space past the last column (W.2). */}
        <span data-col="filler" aria-hidden="true" className="col-filler" />
      </div>
    </div>
  );
}
