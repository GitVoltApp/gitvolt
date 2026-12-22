import { CircleCheck, Clock, GitBranch, GitGraph, MessageSquare, User } from 'lucide-react';
import type { KeyboardEvent, MouseEvent, ReactNode } from 'react';
import { buildMenu } from '../menu/registry';
import { openContextMenu, openMenuAt } from '../menu/menuStore';
import { ColumnResizer } from './ColumnResizer';
import { useAppState } from '../app/state';
import type { DateColumnTime } from '../api/gen/DateColumnTime';
import type { PipelineColumn } from '../api/gen/PipelineColumn';
import { HoverTooltip } from '../ui/HoverTooltip';
import { dateColumnName, type ColumnTarget } from './columnMenu';
import { useColumnDrag, startColumnDrag } from './columnDrag';
import { isDefaultOrder, itemOf, putBeside, savedOrder, stepItem, type Column, type ColumnDrop, type ColumnItem, type ColumnOrder, type PlacedColumns } from './columnOrder';
import { useColumnPrefs, type HideableColumn } from './columns';
import { HeaderCell } from './HeaderCell';
import { PinButton } from './PinButton';

/** Below this Graph column width the header pin button shows only its icon (the trunk name needs room beside the GRAPH title). */
const PIN_FULL_MIN = 130;
/** The `column` menu's toggle (stable: the store's action). */
const toggleHidden = (col: HideableColumn) => useColumnPrefs.getState().toggleHidden(col);
const setDateTime = (dateColumnTime: DateColumnTime) => useAppState.getState().setSettings({ dateColumnTime });
const setPipelines = (pipelineColumn: PipelineColumn) => useAppState.getState().setSettings({ pipelineColumn });

const setOrder = (order: ColumnOrder) => useAppState.getState().setSettings({ columnOrder: savedOrder(order) });
/** The drop line's width, CSS px. */
const LINE_W = 2;

/** The column headers. Outside the scroll container (so it stays put vertically), and translated by
 * the table's scrollLeft so it tracks horizontal scrolling. A header dragged sideways moves its column
 * (columnDrag.ts): until the drop only a line shows where. */
export function GraphHeader({ cols, viewportW, scrollLeft, graphMax, pipelines = false }: { cols: PlacedColumns; viewportW: number; scrollLeft: number; graphMax: number; /** The repository's forge can tell pipelines (`pipelinesOffered`). */ pipelines?: boolean }) {
  const dateTime = useAppState((s) => s.settings.dateColumnTime);
  const pipelineMode = useAppState((s) => s.settings.pipelineColumn);
  const dateName = dateColumnName(dateTime);
  const drag = useColumnDrag((s) => s.drag);
  /** The menu, over the column `under` (an element in its header cell). */
  const columnMenu = (under: Element | null) => {
    const col = under?.getAttribute('data-col') as Column | 'filler' | null | undefined;
    const item = !col || col === 'filler' ? null : itemOf(col);
    return buildMenu<ColumnTarget, object>('column', {
      hidden: useColumnPrefs.getState().hidden, toggle: toggleHidden, dateTime, setDateTime, pipelines: pipelines ? pipelineMode : null, setPipelines,
      move: item && { item, left: stepItem(cols, item, false), right: stepItem(cols, item, true) }, moved: !isDefaultOrder(cols.order), setOrder,
    }, {});
  };
  const headerCell = (target: EventTarget) => (target instanceof Element ? target.closest('[data-col]') : null);
  const onHeaderMenu = (e: MouseEvent) => openContextMenu(e, () => columnMenu(headerCell(e.target)));
  const onDrop = (item: ColumnItem, to: ColumnDrop) => setOrder(putBeside(cols.order, item, to.onto, to.after));
  // The same menu from the keyboard (the menu key, Shift+F10), while a header control (a resize
  // handle) has focus: opened below that column's header cell.
  const onHeaderKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (!(e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) || e.ctrlKey || e.altKey || e.metaKey) return;
    e.preventDefault();
    e.stopPropagation();
    const at = headerCell(e.target);
    openMenuAt(at ?? e.currentTarget, columnMenu(at));
  };
  const resizer = (col: Exclude<Column, 'pipeline'>, name: string) => <ColumnResizer col={col} name={name} cols={cols} available={viewportW} graphMax={col === 'graph' ? graphMax : undefined} />;
  const content: Record<Column, () => ReactNode> = {
    labels: () => <><HeaderCell col="labels" width={cols.labels} title="BRANCH / TAG" name="Branch / Tag" icon={GitBranch} />{resizer('labels', 'Branch / Tag')}</>,
    graph: () => <><HeaderCell col="graph" width={cols.graph} title="GRAPH" name="Graph" icon={GitGraph} /><PinButton compact={cols.graph < PIN_FULL_MIN} />{resizer('graph', 'Graph')}</>,
    pipeline: () => <HoverTooltip content="Pipeline status"><span className="col-icon" role="img" aria-label="Pipeline status"><CircleCheck size={13} aria-hidden /></span></HoverTooltip>,
    message: () => <><HeaderCell col="message" width={cols.message} title="COMMIT MESSAGE" name="Commit message" icon={MessageSquare} />{resizer('message', 'Commit message')}</>,
    author: () => <><HeaderCell col="author" width={cols.author} title="AUTHOR" name="Author" icon={User} />{resizer('author', 'Author')}</>,
    date: () => <><HeaderCell col="date" width={cols.date} title={dateName.toUpperCase()} name={dateName} icon={Clock} />{resizer('date', 'Date')}</>,
    sha: () => <><span className="col-title">SHA</span>{resizer('sha', 'SHA')}</>,
  };
  // Right-click: the `column` menu, to hide, show or move columns.
  return (
    <div className="graph-header" data-moving={drag ? '' : undefined} onContextMenu={onHeaderMenu} onKeyDown={onHeaderKeyDown} onPointerDown={(e) => startColumnDrag(e, cols, onDrop)}>
      <div className="graph-header-inner" style={{ width: Math.max(cols.total, viewportW), transform: `translateX(${-scrollLeft}px)` }}>
        {/* Every handle is on the right edge of the column it resizes, the last one's on the table's.
            A hidden column has no header cell. At its minimum a column's title is its icon. */}
        {cols.order.map((col) => cols[col] > 0 && (
          <span key={col} data-col={col} className={drag?.item === itemOf(col) ? 'is-moving' : undefined} style={{ width: cols[col] }}>{content[col]()}</span>
        ))}
        {/* Blank and not resizable: the empty space past the last column (W.2). */}
        <span data-col="filler" aria-hidden="true" className="col-filler" />
        {drag?.drop && <div className="col-drop-line" data-testid="col-drop-line" style={{ left: Math.max(0, Math.min(drag.drop.line - LINE_W / 2, cols.total - LINE_W)), width: LINE_W }} />}
      </div>
    </div>
  );
}
