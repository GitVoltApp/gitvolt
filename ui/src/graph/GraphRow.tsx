import { stashLabel } from '../sidebar/stashLabel';
import { memo, type MouseEvent, type ReactNode } from 'react';
import type { CommitMessageCache } from '../api/commitMessages';
import type { CommitPipeline } from '../api/gen/CommitPipeline';
import type { ForgeKind } from '../api/gen/ForgeKind';
import type { CommitMessage } from '../api/gen/CommitMessage';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RowPayload } from '../api/gen/RowPayload';
import { DateText } from '../format/DateText';
import { useAppState } from '../app/state';
import { Avatar } from '../avatars/Avatar';
import type { MenuEventLike } from '../menu/menuStore';
import { CommitPipelineIcon } from '../forge/PipelineCell';
import { HoverTooltip, useHoverTooltip } from '../ui/HoverTooltip';
import { personLabel } from '../details/CoAuthors';
import { isCollapsed } from './columns';
import { underWip, wipWidth, type Column, type PlacedColumns } from './columnOrder';
import { LINE_W } from './draw';
import { foldText, hiddenText } from './stubs';
import type { BranchMembership } from './membership';
import { connectorLine } from './pixels';
import { RefLabels } from './RefLabels';
import type { RowEditor } from './rowEditor';
import { WipSummary } from './WipSummary';
import { CollapsedCell, collapsedTexts } from './CollapsedRow';
import { ROW_DIM_CLASS, rowDimKindClass, type DimKind } from './rowDim';

/** The full commit message tooltip's rest delay: the one deliberately delayed tooltip. */
export const MESSAGE_TOOLTIP_DELAY_MS = 500;

const renderMessage = (m: CommitMessage) => (
  <>
    <div className="msg-tooltip-summary">{m.summary}</div>
    {m.body && <div className="msg-tooltip-body">{m.body}</div>}
  </>
);

/**
 * The Message cell. Resting the pointer on it for MESSAGE_TOOLTIP_DELAY_MS shows the complete
 * message (summary plus full body, line breaks kept) in a tooltip just right of the cursor that
 * follows it. The tooltip never takes the pointer (`pointer-events: none`), so it's gone as soon
 * as the pointer leaves the cell, e.g. onto the next row. The graph payload
 * doesn't carry full bodies: the message is loaded on demand through `messages` (the per-repo
 * `commitMessage` cache the details panel shares), with "Loading…" if that takes over ~100 ms.
 * Pointer-only: the grid keeps focus on its scroll container (rows are never focused
 * themselves), and keyboard users read the selected commit's full message in the details panel.
 */
function MessageCell({ row, repoId, width, messages, dim, badges }: { row: RowPayload; repoId: string; width: number; messages?: CommitMessageCache; dim: string; badges?: readonly string[] }) {
  const isWip = row.kind === 'wip';
  const { triggerProps, tooltip } = useHoverTooltip({
    delayMs: MESSAGE_TOOLTIP_DELAY_MS,
    placement: 'pointer',
    disabled: isWip || !messages,
    className: 'msg-tooltip',
    content: () => {
      const cached = messages!.peek(row.id);
      return cached ? renderMessage(cached) : messages!.get(row.id).then(renderMessage);
    },
  });
  return (
    <span role="gridcell" data-col="message" className={`col-msg${dim}`} style={{ width }} {...triggerProps}>
      {isWip ? <WipSummary row={row} repoId={repoId} /> : <><span className="msg-summary">{row.kind === "stash" ? stashLabel(row.summary).text : row.summary}</span>{row.kind === "stash" && stashLabel(row.summary).branch && <span className="dim msg-body">{stashLabel(row.summary).branch}</span>}<MarkTexts row={row} />{badges?.map((b) => <span key={b} className="fold-count">{b}</span>)}{row.bodyFirstLine && <span className="dim msg-body">{row.bodyFirstLine}</span>}</>}
      {tooltip}
    </span>
  );
}

/** A folded merge's "⋮ N folded commits" and a fork commit's "⋮ N hidden", in the ⋮ row's dim
 * style: after the summary, so they're cut off before it is. */
function MarkTexts({ row }: { row: RowPayload }) {
  const fold = row.fold && foldText(row.fold);
  const hidden = row.ghosts?.length ? hiddenText(row.ghosts) : null;
  return (
    <>
      {fold && <span className="dim msg-mark" aria-label={fold.label}>{fold.text}</span>}
      {hidden && <span className="dim msg-mark" aria-label={hidden.label}>{hidden.text}</span>}
    </>
  );
}

/** Row-click modifiers: `ctrl` (Ctrl or ⌘) toggles the row, `shift` selects a range. */
export type SelectMods = { ctrl: boolean; shift: boolean };

/** In the Branch/Tag cell only the chips (the membership chip too) and the +N badge select
 * the row: a press on the empty space around them or on the connector stops here instead of
 * reaching the row (F6). */
const onLabelsMouseDown = (e: MouseEvent<HTMLElement>) => {
  if (!(e.target instanceof Element && e.target.closest('.ref-label, .ref-more, .ref-stack'))) e.stopPropagation();
};

/** A row's DOM id (the keyboard commit-menu path: finding its element to
 * open the menu at, as `FileList.tsx`'s `rowId` does for its own rows). */
export const graphRowId = (id: string) => `graph-row-${id}`;

/** The Author cell at its minimum: the author's avatar alone, named with their email by an instant
 * tooltip (and for assistive tech). It never asks for the image: the view's visible-rows request
 * (latest set wins on a fast scroll) already covers every commit row on screen. */
function AuthorAvatar({ name, email }: { name: string; email: string }) {
  const { triggerProps, tooltip } = useHoverTooltip({ content: personLabel(name, email) });
  return (
    <span className="author-avatar" role="img" aria-label={name} {...triggerProps}>
      <Avatar name={name} email={email} size={16} request={false} />
      {tooltip}
    </span>
  );
}

interface GraphRowProps {
  row: RowPayload;
  /** The Date column's preset (Settings > General). */
  /** The repo's key (stable): a WIP row's draft summary is stored under it. */
  repoId: string;
  index: number;
  start: number;
  /** The density's row height. */
  rowH: number;
  /** The device pixel ratio (the app zoom included): the connector is snapped to it. */
  dpr: number;
  /** Selected: the keyboard's row, or any other row of a compare or multi-selection. */
  selected: boolean;
  cols: PlacedColumns;
  labels: RefLabel[];
  /** The branch this commit belongs to, while it's hovered or selected (F7); else null. */
  membership: BranchMembership | null;
  /** Its commit's pipeline on the forge of that kind, once it's known (`usePipelineColumn`). */
  pipeline?: CommitPipeline | null;
  forgeKind?: ForgeKind | null;
  messages?: CommitMessageCache;
  onSelect(index: number, mods: SelectMods): void;
  onHover(id: string, index: number, inside: boolean): void;
  onCopySha(id: string): void;
  /** Its text cells are dimmed, and at which level (the row-dim mechanism, rowDim.ts); `false`
   * for not dimmed. */
  dimmed: DimKind | false;
  /** A branch chip on this row is entered (its refs) or left (null): the branch-hover focus. */
  onBranchHover(refs: readonly string[] | null): void;
  /** A right-click anywhere on the row, or the keyboard (Shift+F10 / the ContextMenu key, on the
   * selected row, as `FileList.tsx` does): the commit
   * menu. `MenuEventLike`, not a real `MouseEvent`, since the keyboard path has none. Omitted:
   * the native menu shows (no menu system installed yet). */
  onContextMenu?: (e: MenuEventLike, row: RowPayload) => void;
  /** A right-click on one of the row's branch/tag label chips (the commit or tag menu, with that
   * label's own target). */
  onLabelContextMenu?: (e: MouseEvent<HTMLElement>, row: RowPayload, label: RefLabel) => void;
  // --- double-clicks and the WIP row's menu ---
  /** A double-click on a label chip (a branch checks out) or on the row (another
   * worktree's WIP row becomes the active one). */
  onLabelDoubleClick?: (row: RowPayload, label: RefLabel) => void;
  onRowDoubleClick?: (row: RowPayload) => void;
  /** A right-click on a WIP row (the `wip` menu kind). */
  onWipContextMenu?: (e: MenuEventLike, row: RowPayload) => void;
  /** HEAD's row only: the branch being rebased. */
  rebasing?: string | null;
  /** A context menu is open for this row (a right-click on it or one of its chips): the
   * temporary "context" outline, which never changes the selection. */
  context?: boolean;
  /** This row's inline editor (rowEditor.ts), shown in its Branch/Tag cell over the chips. */
  editor?: RowEditor;
  /** Small dim badges after the message (a reveal panel's `main`, `parent`). */
  badges?: readonly string[];
  /** The row element's id; a reveal panel's rows take their own, apart from the graph's. */
  domId?: string;
}

/** An inline editor's narrowest: room for a branch name even in a narrow Branch/Tag column (it
 * then floats over the graph column). */
const EDITOR_MIN_W = 200;
/** The widest its hint or error gets under it (names/nameBox.css). */
const EDITOR_NOTE_W = 420;

/** Where an inline editor goes in the row: at its cell's start, but never past the table's right edge
 * (a Branch/Tag column that isn't first); `atEnd`: what's under it ends with it, for the same reason. */
function editorPlace(cols: PlacedColumns): { left: number; width: number; atEnd: boolean } {
  const width = Math.max(EDITOR_MIN_W, cols.labels - 8);
  const left = Math.min(cols.left.labels + 4, Math.max(4, cols.total - width - 4));
  return { left, width, atEnd: left + EDITOR_NOTE_W > cols.total && left + width >= EDITOR_NOTE_W };
}

/**
 * One virtual row. Memoized: its props are all stable across scroll events (rows, memoized
 * widths, label lists and membership objects, stable callbacks), so scrolling re-renders only
 * the view (as rows enter or leave the screen), not every row; a hover re-renders only the rows whose membership
 * chip appears or goes, and a branch focus only the rows whose `dimmed` changes.
 * Its position (`index`, `start`) is the row element's alone: its cells (`RowCells`) are memoized
 * apart, so a refresh that shifts the rows (a commit on top) moves them without rendering them.
 * Settings › Theme's live preview draws its rows with it too (theme/editor/LivePreview.tsx).
 */
export const GraphRow = memo(function GraphRow({ index, start, onSelect, onHover, onContextMenu, onWipContextMenu, onRowDoubleClick, domId, ...cells }: GraphRowProps) {
  const { row, rowH, dpr, labels, context = false } = cells;
  const isWip = row.kind === 'wip';
  // A collapsed branch's ⋮ row: no commit behind it, so no menu, double-click or copy.
  const collapsed = row.kind === 'collapsed';
  // The chip-to-node connector's line, on the device pixel rows the canvas strokes it on (the
  // checked-out branch's is a graph line, 2 px), from the row's top: the same for most rows, so
  // the cells needn't render again when the row moves.
  const line = labels.length > 0 ? connectorLine(start, rowH, labels[0].isHead ? LINE_W : 1, dpr) : null;
  return (
    <div
      id={domId ?? graphRowId(row.id)}
      role="row"
      aria-rowindex={index + 1}
      aria-selected={cells.selected}
      aria-label={collapsed && row.collapsed ? collapsedTexts(row.collapsed).label : undefined}
      className={context ? 'graph-row is-context' : 'graph-row'}
      // `top`, not `transform: translateY`: a transform would make each row its own
      // stacking context and trap the hover-expanded label chip under the canvas.
      style={{ top: start, height: rowH }}
      // Only the primary button selects, with its modifiers. A right-click opens the row's
      // menu without touching the selection or the details panel: the row shows the
      // `context` outline instead while its menu is open.
      onMouseDown={(e) => {
        if (e.button === 0) onSelect(index, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey });
      }}
      onMouseEnter={() => onHover(row.id, index, true)}
      onMouseLeave={() => onHover(row.id, index, false)}
      onContextMenu={collapsed ? undefined : (e) => (isWip ? onWipContextMenu : onContextMenu)?.(e, row)}
      onDoubleClick={onRowDoubleClick && !collapsed ? () => onRowDoubleClick(row) : undefined}
    >
      <RowCells {...cells} lineTop={line ? line.top - start : null} lineH={line?.height ?? 0} />
    </div>
  );
});

type RowCellsProps = Omit<GraphRowProps, 'index' | 'start' | 'onSelect' | 'onHover' | 'onContextMenu' | 'onWipContextMenu' | 'onRowDoubleClick' | 'domId'> & {
  /** The connector's line from the row's top (`connectorLine`), or null without one. */
  lineTop: number | null;
  lineH: number;
};

/** A row's cells: everything but where the row is. `selected` and `context` re-render them as
 * before (the row element shows both). */
const RowCells = memo(function RowCells({ row, repoId, cols, labels, membership, pipeline = null, forgeKind = null, messages, onCopySha, dimmed, onBranchHover, onLabelContextMenu, onLabelDoubleClick, rebasing = null, editor, badges, lineTop, lineH }: RowCellsProps) {
  const isWip = row.kind === 'wip';
  const collapsed = row.kind === 'collapsed';
  // A column at its minimum collapses its cells too: icon-only chips, the avatar only.
  const authorAvatar = isCollapsed('author', cols.author);
  // The row-dim mechanism's classes, on the text cells only (never the chips or the graph): the
  // shared motion class plus the level's own colour class.
  const dim = dimmed ? ` ${ROW_DIM_CLASS} ${rowDimKindClass(dimmed)}` : '';
  const place = editor && editorPlace(cols);
  const cell = (col: Column): ReactNode => {
    const width = cols[col];
    if (collapsed && (col === 'message' || col === 'author' || col === 'date' || col === 'sha')) return <CollapsedCell key={col} col={col} row={row} width={width} dim={dim} />;
    switch (col) {
      case 'labels':
        return (
          <span key={col} role="gridcell" data-col="labels" className="col-labels" style={{ width }} onMouseDown={onLabelsMouseDown}>
            {editor && place && (
              // Over the chips (which stay, so nothing moves), in the row's stacking context above the canvas.
              <span className={place.atEnd ? 'row-editor at-end' : 'row-editor'} style={{ left: place.left, width: place.width }} onMouseDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()} onContextMenu={(e) => e.stopPropagation()}>
                {editor.render()}
              </span>
            )}
            <RefLabels
              labels={labels}
              color={row.color}
              membership={membership}
              onBranchHover={onBranchHover}
              compact={isCollapsed('labels', width)}
              width={width}
              line={lineTop === null ? null : { top: lineTop, height: lineH }}
              rebasing={rebasing}
              sha={row.id}
              onContextMenu={onLabelContextMenu && ((label, e) => onLabelContextMenu(e, row, label))}
              onDoubleClick={onLabelDoubleClick && ((label) => onLabelDoubleClick(row, label))}
            />
          </span>
        );
      case 'graph':
        return <span key={col} role="gridcell" data-col="graph" style={{ width }} />;
      case 'pipeline':
        // Blank until it's known, and on a row that has none: nothing moves when it comes.
        return (
          <span key={col} role="gridcell" data-col="pipeline" className={`col-pipeline${dim}`} style={{ width }}>
            {pipeline && forgeKind && <CommitPipelineIcon kind={forgeKind} pipeline={pipeline} />}
          </span>
        );
      case 'message':
        return <MessageCell key={col} row={row} repoId={repoId} width={isWip ? wipWidth(cols) : width} messages={messages} dim={dim} badges={badges} />;
      case 'author':
      case 'date':
        // A WIP row has neither: its message takes the cells right after it, and one elsewhere is blank.
        if (isWip) return underWip(cols, col) ? null : <span key={col} role="gridcell" data-col={col} className={`col-${col}${dim}`} style={{ width }} />;
        if (col === 'date') return <span key={col} role="gridcell" data-col="date" className={`col-date${dim}`} style={{ width }}><ColumnDate row={row} /></span>;
        return (
          <span key={col} role="gridcell" data-col="author" className={`col-author${authorAvatar ? ' col-author-avatar' : ''}${dim}`} style={{ width }}>
            {authorAvatar ? <AuthorAvatar name={row.authorName} email={row.authorEmail} /> : <HoverTooltip content={personLabel(row.authorName, row.authorEmail)}><span className="col-author-name">{row.authorName}</span></HoverTooltip>}
          </span>
        );
      case 'sha':
        return (
          <span key={col} role="gridcell" data-col="sha" className={`col-sha${dim}`} style={{ width }}>
            {!isWip && (
              <HoverTooltip content="Copy full SHA"><button type="button" data-testid="sha" className="sha" aria-description="Copy full SHA" onMouseDown={(e) => e.stopPropagation()} onClick={() => onCopySha(row.id)}>
                {/* The whole hash: the column shows as many whole characters as fit (graph.css). */}
                {row.id}
              </button></HoverTooltip>
            )}
          </span>
        );
    }
  };
  return (
    <>
      {/* A hidden column has width 0 and no cell. */}
      {cols.order.map((col) => (cols[col] > 0 ? cell(col) : null))}
      {/* The empty space past the last column (W.2): takes the row's highlights to the panel's right
          edge. Not a gridcell: a click selects the row through the row's own handler. */}
      <span aria-hidden="true" data-col="filler" className="col-filler" />
    </>
  );
});

/** The Date column's cell: the commit time, or the author time (Settings › Graph › Date column shows). */
function ColumnDate({ row }: { row: RowPayload }) {
  const author = useAppState((s) => s.settings.dateColumnTime === 'author');
  return <DateText at={author ? row.authorTime : row.committerTime} imperativeTip />;
}
