import { useVirtualizer } from '@tanstack/react-virtual';
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type HTMLAttributes, type KeyboardEvent, type MouseEvent, type PointerEvent, type RefObject } from 'react';
import type { CommitMessageCache } from '../api/commitMessages';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RowPayload } from '../api/gen/RowPayload';
import type { PanelRows } from '../repo/storeTypes';
import { copyText } from '../api/transport';
import { avatars } from '../avatars/avatarStore';
import { useAppState } from '../app/state';
import { useRepoContext } from '../app/repoContext';
import { loadOlder, olderViewport } from '../app/runtime';
import { LoadOlderRow } from './LoadOlderRow';
import type { MenuEventLike } from '../menu/menuStore';
import { useContextTarget } from '../menu/contextTarget';
import { isEditableTarget } from '../ui/keys';
import { hideTooltip, showTooltip } from '../ui/tooltipStore';
import { useToast } from '../ui/toastStore';
import { usePipelineColumn } from '../forge/usePipelineColumn';
import { shaLengthOf } from '../format/sha';
import { GraphHeader } from './GraphHeader';
import './columnMenu';
import { allocateColumns, autoGraphWidth, lanesWidth, shaMax, useColumnPrefs } from './columns';
import { cancelColumnDrag } from './columnDrag';
import { placeColumns, readOrder } from './columnOrder';
import { graphLayout, nodeAt, nodeCentre, nodeRadius } from './draw';
import { stubAt } from './stubs';
import { useGhostPopover } from '../presets/GhostPopover';
import { RevealPanel, revealRowId, useRevealPanel, useRevealPayload, type RenderRevealRow } from './reveal/RevealPanel';
import { GraphCanvas, type GraphCanvasHandle } from './GraphCanvas';
import { HScroll, HSCROLL_H } from './HScroll';
import { labelsByRowOf, membershipOf } from './graphIndex';
import { branchRows } from './membership';
import { useKeptScroll } from './keptScroll';
import { useGraphMetrics } from './metrics';
import { useDevicePixelRatio } from './pixels';
import { GraphRow, graphRowId, type SelectMods } from './GraphRow';
import { cancelBranchDrag, dragBranchOf, labelOf, startBranchDrag, type DroppedLabel } from './branchDrag';
import { BranchDragGhost } from './BranchDragGhost';
import type { RowEditor } from './rowEditor';
import { dimAllBut, strongerDim, useBranchFocus, type RowDim } from './rowDim';
import './graph.css';
import './extras.css';

export { GraphRow, MESSAGE_TOOLTIP_DELAY_MS, type SelectMods } from './GraphRow';

const NO_LABELS: RefLabel[] = [];
const NO_ROWS: Set<number> = new Set();
const noHover = () => {};
const noBranchHover = () => {};

/** Rows either side of the screen whose avatars are also asked for, so normal scrolling doesn't
 * pop them in. Much smaller than the virtualizer's overscan: a fast scroll must stay cheap. */
export const AVATAR_OVERSCAN = 5;

/** The same rows are (partly) on screen at scroll offsets `a` and `b`: nothing that follows the
 * rows on screen (the avatar window) needs a re-render. */
const sameRowsOnScreen = (a: number, b: number, viewportH: number, rowH: number) => {
  const [ya, yb] = [Math.max(0, a), Math.max(0, b)];
  return Math.floor(ya / rowH) === Math.floor(yb / rowH) && Math.ceil((a + viewportH) / rowH) === Math.ceil((b + viewportH) / rowH);
};

/** Graph nodes draw from the shared avatar cache (keyed by email). Module-level, so stable. */
const avatarBitmap = (email: string) => avatars.get(email)?.bitmap ?? null;

const PLAIN: SelectMods = { ctrl: false, shift: false };
const NO_SELECTED: ReadonlySet<number> = new Set();
const NO_IDS: ReadonlySet<string> = new Set();


export interface GraphViewProps {
  graph: GraphPayload;
  /** The tip a write the user started moved HEAD to (a new object per move): scrolled into view, with a little context above, unless it already shows. */
  revealTip?: { id: string } | null;
  /** A stable per-repo key (the repository's path) for per-repo view settings. */
  repoId: string;
  /**
   * The repo's full-message cache (`RepoServices.messages`), shared with the details panel, for
   * the full-message tooltip; without it there's no such tooltip. Keep it stable: every row
   * receives it, and rows are memoized.
   */
  messages?: CommitMessageCache;
  /** Controlled selection. Omitted: GraphView keeps its own. */
  selected?: number;
  /** Called on a click (`ctrl`: Ctrl or ⌘ held; `shift`: Shift held) or a keyboard move (Shift+↑/↓:
   * `shift`). Keep it stable (rows are memoized). */
  onSelect?: (index: number, mods: SelectMods) => void;
  /** More selected rows, shown like `selected`: a compare's or multi-selection's. `selected` is the keyboard's position. Omitted: none. */
  alsoSelected?: ReadonlySet<number>;
  /** Keys GraphView doesn't handle itself (→, Enter, …). Return true if handled. */
  onUnhandledKey?: (key: string) => boolean;
  /** The grid element, for focus-zone registration. */
  gridRef?: RefObject<HTMLDivElement | null>;
  gridProps?: HTMLAttributes<HTMLDivElement>;
  /**
   * Rows whose text cells to dim, from outside (Ctrl+F:
   * `dimAllBut(matches, 'filter')`). Combined with the branch-hover focus row by row, at
   * the stronger level (`strongerDim`, rowDim.ts).
   */
  rowDim?: RowDim | null;
  /** The commit and label (branch/tag) context menus. Keep both stable (rows are
   * memoized). */
  onContextMenu?: (e: MenuEventLike, row: RowPayload) => void;
  onLabelContextMenu?: (e: MouseEvent<HTMLElement>, row: RowPayload, label: RefLabel) => void;
  onLabelDoubleClick?: (row: RowPayload, label: RefLabel) => void;
  onRowDoubleClick?: (row: RowPayload) => void;
  onWipContextMenu?: (e: MenuEventLike, row: RowPayload) => void;
  /** The branch a rebase in the active worktree replays: drawn at HEAD's row. */
  rebasing?: string | null;
  /** An inline editor open on one row (rowEditor.ts): GraphView only places it. */
  rowEditor?: RowEditor | null;
  /** The selected commit (the keyboard's, in a compare or multi-selection) when it's one a branch
   * preset hides (shown in a reveal panel); every selected commit by id, which a reveal panel's
   * rows show; and how a reveal panel's row is selected, with a graph row's modifiers and the
   * panel's rows (`PanelRows`). Keep `onSelectRevealed` stable. */
  revealedId?: string | null;
  revealSelected?: ReadonlySet<string>;
  onSelectRevealed?: (row: RowPayload, mods: SelectMods, panel: PanelRows) => void;
  /** A local branch chip dragged onto another's (branchDrag.ts), released at (x, y). Omitted: a
   * chip drag starts nothing. */
  onLabelDrop?: (from: DroppedLabel, onto: DroppedLabel, x: number, y: number) => void;
}

export function GraphView({ graph, repoId, messages, selected: controlled, alsoSelected = NO_SELECTED, onSelect, onUnhandledKey, gridRef, gridProps, rowDim = null, onContextMenu, onLabelContextMenu, onLabelDoubleClick, onRowDoubleClick, onWipContextMenu, rebasing = null, rowEditor = null, revealTip = null, revealedId = null, revealSelected = NO_IDS, onSelectRevealed, onLabelDrop }: GraphViewProps) {
  const commitLimit = useAppState((s) => s.settings.commitLimit);
  const ownRef = useRef<HTMLDivElement>(null);
  const scrollRef = gridRef ?? ownRef;
  // The last scroll offset while visible: restored when <Activity> shows the graph again.
  // A hidden (display: none) element loses its scroll position.
  const lastScroll = useRef(0);
  // The scroll offset as of the last change of the rows on screen (the avatar window below). Not
  // every scroll event's: the canvas follows the scroll on its own (GraphCanvas, band.ts), so a
  // scroll re-renders the view only when a row enters or leaves the screen.
  const [scrollTop, setScrollTop] = useState(0);
  const canvas = useRef<GraphCanvasHandle>(null);
  const [scrollLeft, setScrollLeft] = useState(0);
  const [viewportH, setViewportH] = useState(0);
  const [viewportW, setViewportW] = useState(0);
  const prefs = useColumnPrefs((s) => s.prefs);
  // The repo's hidden columns, toggled from the header's `column` menu.
  const userHidden = useColumnPrefs((s) => s.hidden);
  useLayoutEffect(() => useColumnPrefs.getState().loadFor(repoId), [repoId]);
  const [ownSelected, setOwnSelected] = useState(-1);
  const selected = controlled ?? ownSelected;
  const toast = useToast((s) => s.show);
  // The row a context menu is open for (its outline), and the menu handlers that mark it. Stable:
  // they reach the latest props through a ref, so the memoized rows keep the same callbacks.
  const [contextRow, openContextFor] = useContextTarget<string>();
  const menus = useRef({ onContextMenu, onLabelContextMenu, onWipContextMenu, onLabelDrop, graph });
  menus.current = { onContextMenu, onLabelContextMenu, onWipContextMenu, onLabelDrop, graph };
  const rowMenu = useCallback((e: MenuEventLike, row: RowPayload) => openContextFor(row.id, () => menus.current.onContextMenu?.(e, row)), [openContextFor]);
  const labelMenu = useCallback((e: MouseEvent<HTMLElement>, row: RowPayload, label: RefLabel) => openContextFor(row.id, () => menus.current.onLabelContextMenu?.(e, row, label)), [openContextFor]);
  const wipMenu = useCallback((e: MenuEventLike, row: RowPayload) => openContextFor(row.id, () => menus.current.onWipContextMenu?.(e, row)), [openContextFor]);
  const labelDrop = useCallback((fromRef: string, ontoRef: string, x: number, y: number) => {
    const { graph: g, onLabelDrop: drop } = menus.current;
    const [from, onto] = [labelOf(g, fromRef), labelOf(g, ontoRef)];
    if (from && onto) openContextFor(onto.row.id, () => drop?.(from, onto, x, y));
  }, [openContextFor]);
  // A drag under way ends with the graph (unmounted, or its tab hidden by <Activity>): its drop
  // would open this tab's menu over another.
  useEffect(() => () => { cancelBranchDrag(); cancelColumnDrag(); }, []);
  // Not prevented or stopped: the press still selects its row (the drag starts past a threshold).
  const onGridPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    const ref = onLabelDrop && e.target instanceof Element ? dragBranchOf(e.target) : null;
    if (ref) startBranchDrag(e, ref, e.currentTarget, labelDrop);
  };
  // Display density: row geometry for the rows, the virtualizer and the canvas. The cell
  // paddings and chip height are CSS variables on :root (theme/density.ts, read by graph.css).
  const metrics = useGraphMetrics();
  const dpr = useDevicePixelRatio();

  // Shared with the file menu (graphIndex.ts): computed once per payload.
  const labelsByRow = useMemo(() => labelsByRowOf(graph.labels), [graph.labels]);
  // The tab's repo: its GitHub project is the backend's last place to look for an author's picture.
  const { repoId: tabRepo, tabId, info } = useRepoContext();
  // The Pipeline status column: hidden for a repository without a forge, its commits on screen asked about.
  const pipelines = usePipelineColumn({
    tabId, remotes: info?.remotes, rows: graph.rows, labelsByRow, userHidden,
    first: Math.floor(scrollTop / metrics.rowH), last: Math.ceil((scrollTop + viewportH) / metrics.rowH),
  });
  const { hidden } = pipelines;
  const labeledRows = useMemo(() => new Set(labelsByRow.keys()), [labelsByRow]);
  // The checked-out branch's row: HEAD's label sorts first on its row.
  const headRow = useMemo(() => [...labelsByRow].find(([, ls]) => ls[0]?.isHead)?.[0] ?? -1, [labelsByRow]);
  // Once per graph (linear): the branch each non-tip commit belongs to (F7).
  const membership = useMemo(() => membershipOf(graph.rows, labelsByRow, graph.pinnedRefs), [graph.rows, labelsByRow, graph.pinnedRefs]);
  const membershipRef = useRef(membership);
  membershipRef.current = membership;
  // A branch chip hovered for 500 ms dims the text of every row outside that branch (its
  // membership claims and tip), at the 'branch' level (the row-dim mechanism, rowDim.ts).
  const { refs: focusRefs, onBranchHover } = useBranchFocus();
  const hoverDim = useMemo(() => (focusRefs ? dimAllBut(branchRows(membership, labelsByRow, focusRefs), 'branch') : null), [focusRefs, membership, labelsByRow]);
  // Find's filter and the hover together: each row at the stronger level (rowDim.ts).
  const dim = useMemo(() => strongerDim(rowDim, hoverDim), [rowDim, hoverDim]);
  // The commit under the pointer is a ref: most crossings change nothing on screen. State holds
  // only the commit whose membership chip the hover shows, and is set only when that changes, so
  // crossing rows without a chip doesn't re-render the view at all. Keyed by commit id (not row
  // index), so a refresh that shifts the rows keeps the chip on the same commit.
  const pointerOn = useRef<string | null>(null);
  const hoverChipRef = useRef<string | null>(null);
  const [hoverChip, setHoverChip] = useState<string | null>(null);
  const hover = useCallback((id: string, index: number, inside: boolean) => {
    if (inside) pointerOn.current = id;
    else if (pointerOn.current === id) pointerOn.current = null;
    else return;
    const target = inside && membershipRef.current[index] ? id : null;
    if (target === hoverChipRef.current) return;
    hoverChipRef.current = target;
    setHoverChip(target);
  }, []);
  // Rendered column widths: the user's preferences, fitted to the scroll viewport's width
  // (columns.ts allocateColumns). Header cells, row cells and the canvas all read these.
  // Memoized so the (memoized) rows see the same object until a width actually changes.
  // The Graph column never gets wider than its lanes need: the chosen width is kept, and
  // only clamped while it exceeds the current graph's max (a refresh or load more changes it).
  const graphMax = autoGraphWidth(graph.maxLanes, metrics);
  const graphW = Math.min(prefs.graph ?? graphMax, graphMax);
  const shaWidest = shaMax(shaLengthOf(graph));
  const savedOrder = useAppState((s) => s.settings.columnOrder);
  const order = useMemo(() => readOrder(savedOrder), [savedOrder]);
  const cols = useMemo(() => placeColumns(allocateColumns({ ...prefs, graph: graphW }, viewportW, hidden, shaWidest), order), [prefs, graphW, viewportW, hidden, shaWidest, order]);
  // Where the Graph column starts in the scrolled content: the canvas's x.
  const graphX = cols.left.graph;
  // Narrower than its lanes: the collapse zone packs the lanes that don't fit, and the
  // column gets its own lane scrollbar over the lane area, unless no lane fits at all (the strip).
  const lanesW = lanesWidth(graph.maxLanes, metrics);
  const clipped = cols.graph < lanesW;
  const layout = graphLayout(cols.graph, metrics, clipped);
  const laneScrollMax = clipped && !layout.strip ? Math.max(0, lanesW - layout.area) : 0;
  const [laneScroll, setLaneScroll] = useState(0);
  const canvasId = useId();
  const scrollX = Math.min(laneScroll, laneScrollMax);
  // The canvas draws the nodes and has no DOM of its own, and it takes no pointer events: the
  // rows above it do, so their pointer moves (bubbling to the scroll element) are hit-tested
  // against the drawn nodes. The tooltip updates only when the node under the pointer changes.
  const nodeTip = useRef<string | null>(null);
  const onGridPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    const box = el.getBoundingClientRect();
    const geo = { rows: graph.rows, scrollTop: el.scrollTop, width: cols.graph, metrics, clipped, scrollX, dpr };
    // Canvas coordinates: the canvas sits `graphX` px into the scrolled content.
    const x = e.clientX - box.left + el.scrollLeft - graphX;
    // A ⋮ or folded merge row's reveal panel (graph/reveal); over the panel, nothing of the graph's.
    reveal.move(e, geo, x, e.clientY - box.top);
    // Only over the graph itself: a chip (or any other cell's content) drawn over a node has its
    // own tooltip, and wins.
    const cell = e.target instanceof Element ? e.target.closest('[data-col], .reveal-panel') : null;
    if (cell && cell.getAttribute('data-col') !== 'graph') { hideNodeTip(); ghostPop.hover(null); return; }
    // Over a reveal panel's Graph cell: its own nodes, as a graph row's (no stubs).
    const list = cell?.closest('.reveal-list');
    if (list && revealPayload) {
      ghostPop.hover(null);
      const at = list.getBoundingClientRect();
      const panelGeo = { ...geo, rows: revealPayload.rows, scrollTop: list.scrollTop, clipped: clipped || cols.graph < lanesWidth(revealPayload.maxLanes, metrics) };
      return nodeTipAt(panelGeo, e.clientX - at.left - graphX, e.clientY - at.top, at.left + graphX, at.top);
    }
    // A hidden-branch stub lists those branches in a popover.
    const gi = stubAt(geo, x, e.clientY - box.top);
    if (gi === null) ghostPop.hover(null);
    else ghostPop.hover(graph.rows[gi], ghostAnchor(geo, gi, box, el.scrollLeft));
    nodeTipAt(geo, x, e.clientY - box.top, box.left - el.scrollLeft + graphX, box.top);
  };
  /** The author of the commit node at (x, y) in `geo`'s canvas, whose left top is at (left, top) on screen. */
  const nodeTipAt = (geo: Parameters<typeof nodeAt>[0], x: number, y: number, left: number, top: number) => {
    const i = nodeAt(geo, x, y);
    const row = i === null ? null : geo.rows[i];
    if (!row || i === null) { hideNodeTip(); return; }
    if (nodeTip.current === row.id) return;
    nodeTip.current = row.id;
    const c = nodeCentre(geo, row, i);
    const r = nodeRadius(metrics);
    showTooltip(new DOMRect(left + c.x - r, top + c.y - r, 2 * r, 2 * r), `${row.authorName} <${row.authorEmail}>`);
  };
  const ghostAnchor = (geo: Parameters<typeof nodeCentre>[0], i: number, box: DOMRect, scrollLeft: number) => {
    const c = nodeCentre(geo, graph.rows[i], i);
    const r = nodeRadius(metrics);
    return new DOMRect(box.left - scrollLeft + graphX + c.x - r, box.top + c.y - r, 2 * r, 2 * r);
  };
  const hideNodeTip = () => { if (nodeTip.current !== null) { nodeTip.current = null; hideTooltip(); } };
  useEffect(() => hideNodeTip, []);
  // Hidden Branch/Tag: no chips, so no connectors on the canvas either.
  const canvasLabeledRows = cols.labels > 0 ? labeledRows : NO_ROWS;

  const v = useVirtualizer({
    count: graph.rows.length + (graph.truncated ? 1 : 0),
    getScrollElement: () => scrollRef.current,
    estimateSize: () => metrics.rowH,
    overscan: 20,
    initialRect: { width: 1200, height: 600 },
  });

  // A density change re-lays every row out at the new height, keeping the row at the top of the
  // viewport where it was.
  const laidOutRowH = useRef(metrics.rowH);
  useLayoutEffect(() => {
    const old = laidOutRowH.current;
    if (old === metrics.rowH) return;
    laidOutRowH.current = metrics.rowH;
    v.measure();
    const el = scrollRef.current;
    if (el) el.scrollTop = Math.round((el.scrollTop / old) * metrics.rowH);
    canvas.current?.sync();
  }, [metrics.rowH, v, scrollRef]);

  // A new avatar redraws the canvas only: rows don't take it as a prop, so memoized rows stay put.
  const avatarVersion = useSyncExternalStore(avatars.subscribe, avatars.version);
  const ghostPop = useGhostPopover(tabId);
  const reveal = useRevealPanel(tabId, graph.rows, scrollRef, metrics.rowH);
  const revealPayload = useRevealPayload(tabId, reveal.open);
  // An open fold's panel: its merge row curves into the panel's branch lane.
  const foldLane = reveal.open?.key.startsWith('fold:') && revealPayload ? revealPayload.entryLane : null;
  const foldRow = reveal.open?.rowIndex ?? -1;
  const foldOpen = useMemo(() => (foldLane === null ? undefined : { row: foldRow, lane: foldLane }), [foldRow, foldLane]);
  // Ask for the avatars of the rows on screen plus AVATAR_OVERSCAN, and of an open reveal panel's
  // rows, latest set wins: a fast scroll drops the queued requests of rows it went past. Re-asked
  // on each arrival too, so an image evicted while on screen comes back. Clamped: elastic
  // overscroll (WebKit) gives a negative scrollTop, and past the end.
  const firstVisible = Math.max(0, Math.floor(scrollTop / metrics.rowH) - AVATAR_OVERSCAN);
  const lastVisible = Math.min(graph.rows.length, Math.ceil((scrollTop + viewportH) / metrics.rowH) + AVATAR_OVERSCAN);
  useEffect(() => {
    const emails: string[] = [];
    const names = new Map<string, string>();
    const want = (r: RowPayload | undefined) => {
      if (r?.kind !== 'commit') return;
      emails.push(r.authorEmail);
      if (!names.has(r.authorEmail)) names.set(r.authorEmail, r.authorName);
    };
    for (let i = firstVisible; i < lastVisible; i++) want(graph.rows[i]);
    for (const r of revealPayload?.rows ?? []) want(r);
    avatars.requestVisible(emails, tabRepo, names);
  }, [graph.rows, firstVisible, lastVisible, avatarVersion, tabRepo, revealPayload]);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const measure = () => {
      setViewportH(el.clientHeight);
      setViewportW(el.clientWidth);
    };
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    measure();
    return () => ro.disconnect();
  }, [scrollRef]);

  // Runs again each time <Activity> shows the graph (its effects are re-created), so returning
  // from a diff lands where the user left off. The canvas syncs even when the offset was kept: its
  // own effect ran before this ref was attached again, and drew nothing (GraphCanvas syncBand).
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (el.scrollTop !== lastScroll.current) el.scrollTop = lastScroll.current;
    canvas.current?.sync();
  }, [scrollRef]);

  // Load older commits: the viewport and selection feed the unload policy (runtime.ts), which
  // arms one timeout when it could become due.
  const reportOlder = (top: number) => {
    if (!tabId) return;
    olderViewport(tabId, Math.floor(top / metrics.rowH), Math.ceil((top + viewportH) / metrics.rowH) - 1, selected, reveal.open?.rowIndex ?? null);
  };
  useEffect(() => { reportOlder(scrollRef.current?.scrollTop ?? 0); }, [selected, graph.rows.length, reveal.open?.rowIndex]); // eslint-disable-line react-hooks/exhaustive-deps
  const olderBtn = useRef<HTMLButtonElement>(null);
  const [loadingOlderRow, setLoadingOlderRow] = useState(false);
  const loadMore = () => {
    if (!tabId || loadingOlderRow) return;
    setLoadingOlderRow(true);
    void loadOlder(tabId).finally(() => setLoadingOlderRow(false));
  };

  const select = useCallback((i: number, mods: SelectMods = PLAIN) => {
    const clamped = Math.max(0, Math.min(graph.rows.length - 1, i));
    if (onSelect) onSelect(clamped, mods);
    else setOwnSelected(clamped);
    v.scrollToIndex(clamped, { align: 'auto' });
    canvas.current?.sync();
  }, [graph.rows.length, v, onSelect]);

  useKeptScroll({ rows: graph.rows, selected, controlled, setOwnSelected, scrollRef, rowH: metrics.rowH, lastScroll, canvas, setScrollTop, revealTip, v });

  // The commit menu from the keyboard (the menu key, Shift+F10), at the selected row (as
  // `FileList.tsx` does). A `MenuEventLike`, not a real `MouseEvent`: there's
  // no click to build one from, so `openContextMenu` gets a small stand-in with the row's own
  // rect instead of a pointer position.
  const onGraphKeyDown = (e: KeyboardEvent) => {
    if (e.key !== 'ContextMenu' && !(e.key === 'F10' && e.shiftKey)) return false;
    const row = graph.rows[selected];
    const el = row ? document.getElementById(graphRowId(row.id)) : null;
    if (!row || !el || row.kind === 'wip' || row.kind === 'collapsed' || !onContextMenu) return false;
    const r = el.getBoundingClientRect();
    rowMenu({ preventDefault() {}, stopPropagation() {}, clientX: r.left, clientY: r.bottom, timeStamp: performance.now() }, row);
    return true;
  };

  const onKeyDown = (e: KeyboardEvent) => {
    // A WIP row's draft box owns its keys; the grid's shortcuts never see them.
    if (isEditableTarget(e.target)) return;
    if (onGraphKeyDown(e)) {
      e.preventDefault();
      return;
    }
    const page = Math.max(1, Math.floor(viewportH / metrics.rowH) - 1);
    // Enter on a row hidden branches fork from lists them (the stub's popover, from the keyboard).
    if (e.key === 'Enter' && e.target === e.currentTarget && !e.ctrlKey && !e.altKey && !e.metaKey && graph.rows[selected]?.ghosts?.length) {
      const el = e.currentTarget as HTMLElement;
      const geo = { rows: graph.rows, scrollTop: el.scrollTop, width: cols.graph, metrics, clipped, scrollX, dpr };
      e.preventDefault();
      ghostPop.openFor(graph.rows[selected], ghostAnchor(geo, selected, el.getBoundingClientRect(), el.scrollLeft));
      return;
    }
    // Enter on a ⋮ or folded merge row: its reveal panel, pinned, with the keyboard inside.
    if (reveal.keyDown(e, selected)) {
      e.preventDefault();
      return;
    }
    const moves: Record<string, number> = { ArrowDown: selected + 1, ArrowUp: selected - 1, PageDown: selected + page, PageUp: selected - page, Home: 0, End: graph.rows.length - 1 };
    if (e.key === 'ArrowDown' && graph.truncated && selected === graph.rows.length - 1 && olderBtn.current) {
      e.preventDefault();
      olderBtn.current.focus();
      return;
    }
    if (e.key in moves) {
      // Shift+↑/↓ extend the range from the anchor. With a diff open the change keys
      //  take them first, app-wide, and the graph is hidden anyway.
      const shift = e.shiftKey && (e.key === 'ArrowDown' || e.key === 'ArrowUp');
      if (shift && e.defaultPrevented) return;
      e.preventDefault();
      select(moves[e.key], shift ? { ctrl: false, shift: true } : PLAIN);
    } else if (
      // Only keys aimed at the grid itself: Enter on a Tab-focused SHA button must still click
      // (copy), and keys typed in the portaled tooltip bubble here through React. Chords are
      // left for other bindings.
      e.target === e.currentTarget && !e.ctrlKey && !e.altKey && !e.metaKey && onUnhandledKey?.(e.key)
    ) e.preventDefault();
  };

  const onOlderKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key !== 'ArrowUp') return;
    e.preventDefault();
    scrollRef.current?.focus();
  };

  const copySha = useCallback((id: string) => {
    copyText(id).then(() => toast('Copied'), () => toast('Copy failed'));
  }, [toast]);

  // The reveal panel's rows: the graph's own row component, its columns and callbacks (a press
  // selects with its modifiers, a double-click and a right-click do what they do on a graph row).
  const revealSelect = useRef(onSelectRevealed);
  revealSelect.current = onSelectRevealed;
  const selectRevealed = useCallback((row: RowPayload, mods: SelectMods, panel: PanelRows) => revealSelect.current?.(row, mods, panel), []);
  const pinReveal = reveal.pin;
  const panelMenu = useCallback((e: MenuEventLike, row: RowPayload) => { pinReveal(); rowMenu(e, row); }, [pinReveal, rowMenu]);
  const panelRow = useCallback<RenderRevealRow>((row, index, start, isSelected, onPanelSelect, badges) => (
    <GraphRow
      key={row.id}
      row={row}
      repoId={repoId}
      index={index}
      start={start}
      rowH={metrics.rowH}
      dpr={dpr}
      selected={isSelected}
      cols={cols}
      labels={NO_LABELS}
      membership={null}
      messages={messages}
      onSelect={onPanelSelect}
      onHover={noHover}
      onCopySha={copySha}
      dimmed={false}
      onBranchHover={noBranchHover}
      onContextMenu={onContextMenu && panelMenu}
      onRowDoubleClick={onRowDoubleClick}
      context={row.id === contextRow}
      badges={badges}
      domId={revealRowId(row.id)}
    />
  ), [repoId, metrics.rowH, dpr, cols, messages, copySha, onContextMenu, panelMenu, onRowDoubleClick, contextRow]);

  return (
    <div className="graph-panel">
      <GraphHeader cols={cols} viewportW={viewportW} scrollLeft={scrollLeft} graphMax={graphMax} shaWidest={shaWidest} pipelines={pipelines.offered} />
      <div className="graph-body">
        <div {...gridProps} ref={scrollRef} className="graph-scroll" role="grid" aria-label="Commit graph" aria-rowcount={graph.rows.length} tabIndex={0} onKeyDown={onKeyDown} onPointerMove={onGridPointerMove} onPointerLeave={() => { hideNodeTip(); reveal.leave(); }} onPointerDown={(e) => { reveal.down(e); onGridPointerDown(e); }} onScroll={(e) => {
          // The canvas's band first: redrawn here, imperatively, if the scroll left it (band.ts).
          canvas.current?.sync();
          hideNodeTip();
          const y = e.currentTarget.scrollTop;
          if (e.currentTarget.offsetParent !== null) lastScroll.current = y;
          if (!sameRowsOnScreen(y, scrollTop, viewportH, metrics.rowH)) setScrollTop(y);
          reportOlder(y);
          setScrollLeft(e.currentTarget.scrollLeft);
        }}>
          <div style={{ height: v.getTotalSize(), width: Math.max(cols.total, viewportW), position: 'relative' }}>
            {v.getVirtualItems().map((item) => {
              const row = graph.rows[item.index];
              if (!row) {
                return <LoadOlderRow key="load-older" ref={olderBtn} start={item.start} rowH={metrics.rowH} loaded={graph.rows.length} batch={commitLimit} loading={loadingOlderRow} onLoad={loadMore} onKeyDown={onOlderKeyDown} />;
              }
              const isSelected = item.index === selected || alsoSelected.has(item.index);
              return (
                <GraphRow
                  key={row.id}
                  row={row}
                  repoId={repoId}
                  index={item.index}
                  start={item.start}
                  rowH={metrics.rowH}
                  dpr={dpr}
                  selected={isSelected}
                  cols={cols}
                  labels={labelsByRow.get(item.index) ?? NO_LABELS}
                  pipeline={pipelines.statusOf(item.index)}
                  forgeKind={pipelines.kind}
                  membership={row.id === hoverChip || isSelected ? membership[item.index] : null}
                  messages={messages}
                  onSelect={select}
                  onHover={hover}
                  onCopySha={copySha}
                  dimmed={dim?.dimmed(item.index) ?? false}
                  onBranchHover={onBranchHover}
                  onContextMenu={onContextMenu && rowMenu}
                  onLabelContextMenu={onLabelContextMenu && labelMenu}
                  onLabelDoubleClick={onLabelDoubleClick}
                  onRowDoubleClick={onRowDoubleClick}
                  onWipContextMenu={onWipContextMenu && wipMenu}
                  context={row.id === contextRow}
                  rebasing={rebasing && row.id === graph.head.target ? rebasing : null}
                  editor={rowEditor?.rowId === row.id ? rowEditor : undefined}
                />
              );
            })}
            {/* In the scrolled content, after the rows (it paints over them, under the chips'
                z-indexes): the compositor scrolls it with the rows, so it never lags them
                (band.ts). Clipped to the content, so its band reaching past the last row doesn't
                lengthen the scroll; the scroller clips it to the viewport, scrollbars excluded. */}
            <div className="graph-canvas-clip">
              <GraphCanvas ref={canvas} scroller={scrollRef} rows={graph.rows} width={cols.graph} height={viewportH} left={graphX} metrics={metrics} labeledRows={canvasLabeledRows} avatar={avatarBitmap} avatarVersion={avatarVersion} clipped={clipped} scrollX={scrollX} id={canvasId} selected={selected} alsoSelected={alsoSelected} headRow={headRow} foldOpen={foldOpen} />
            </div>
            {reveal.open && revealPayload && (
              <RevealPanel tabId={tabId} open={reveal.open} payload={revealPayload} scrollRef={scrollRef} viewportW={viewportW} viewportH={viewportH} metrics={metrics} cols={cols} clipped={clipped} scrollX={scrollX} avatar={avatarBitmap} avatarVersion={avatarVersion} selectedId={revealedId} selectedIds={revealSelected} onSelect={selectRevealed} onMenu={onContextMenu && panelMenu} renderRow={panelRow} focusRequest={reveal.focusRequest} takeFocus={reveal.takeFocus} />
            )}
          </div>
        </div>
        {ghostPop.element}
        <BranchDragGhost graph={graph} />
        {laneScrollMax > 0 && <HScroll left={graphX - scrollLeft} top={viewportH - HSCROLL_H} width={layout.area} contentW={lanesW} scrollX={scrollX} onScroll={setLaneScroll} controls={canvasId} />}
      </div>
    </div>
  );
}
