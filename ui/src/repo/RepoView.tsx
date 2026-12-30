import { Activity, useCallback, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from 'react';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RowPayload } from '../api/gen/RowPayload';
import { loadMonacoHost } from '../diff/monaco/load';
import { PanelErrorBoundary } from '../errors/PanelErrorBoundary';
import { DetailsPanel } from '../details/DetailsPanel';
import { releaseDetachedEditors } from '../diff/editorRelease';
import { displayedOrder } from '../files/fileListPrefs';
import { GraphView } from '../graph/GraphView';
import { rebasingChip } from '../integrate/rebasing';
import { branchDropMenu } from '../integrate/dropMenu';
import type { DroppedLabel } from '../graph/branchDrag';
import type { RowDim } from '../graph/rowDim';
import { graphRowMenu, labelMenu, monacoMenu, warmCommitMenu, wipMenu } from '../menu/menuEnv';
import { graphLabelDoubleClick, graphRowDoubleClick } from '../graph/rowActions';
import type { RowEditor } from '../graph/rowEditor';
import { NameBoxField } from '../names/NameBox';
import { useNameBox } from '../names/store';
import { openContextMenu, useMenu, type MenuEventLike } from '../menu/menuStore';
import { useRepoContext } from '../app/repoContext';
import { useAppState } from '../app/state';
import { preloadMarkdownWhenIdle } from '../markdown/lazy';
import { CenterViewHost, centerViewOnTop, useCenterView, useCenterViewHasEditor } from './centerView';
import { useAppEscape } from './escape';
import { useFocusZone } from './focus';
import { LazyDiffPanel } from './LazyDiffPanel';
import { PanelResizer } from './PanelResizer';
import { createServices, type RepoServices } from './services';
import { createRepoViewStore, RepoViewContext, selectedIndex, useRepoView, useRepoViewStore, openWorktree, type DiffTarget, type RepoViewStore, type SelectMods } from './store';
import type { PanelRows } from './storeTypes';
import './repo.css';

export const RIGHT_PANEL = { min: 280, max: 720, default: 400 } as const;
/** The narrowest the center panel gets from widening the details panel. */
export const CENTER_MIN = 320;

/** The room the view has to its right-hand side: from its own left edge (past the sidebar, or its
 * narrow strip, and the sidebar's resizer) to the window's right edge. */
const roomOf = (view: HTMLElement | null) => window.innerWidth - (view?.getBoundingClientRect().left ?? 0);

/** The details panel's widest, so the center keeps CENTER_MIN px of what the view really has:
 * the window less the sidebar (or its narrow strip), which a wide panel would otherwise squeeze
 * the center against. Follows window resizes and the view's own (the sidebar's resizer, its
 * collapse to the strip). */
function useRightPanelMax(viewRef: RefObject<HTMLElement | null>): number {
  const compute = () => Math.max(RIGHT_PANEL.min, Math.min(RIGHT_PANEL.max, roomOf(viewRef.current) - CENTER_MIN));
  const [max, setMax] = useState(compute);
  useEffect(() => {
    const update = () => setMax(compute());
    window.addEventListener('resize', update);
    // The sidebar changing width moves the view's left edge without a window resize.
    const observer = new ResizeObserver(update);
    if (viewRef.current) observer.observe(viewRef.current);
    update();
    return () => {
      window.removeEventListener('resize', update);
      observer.disconnect();
    };
  }, [viewRef]);
  return max;
}

/**
 * One repository's view: the graph (or a diff) in the center, details on the right. The app
 * wraps one per tab inside `<Activity>`, and the tab owns the view's `store` (the
 * tab's registry entry, `app/tabStores.ts`), so everything else in the tab (Ctrl+W, menus, find,
 * the sidebar) reaches the same selection and open file. Without a `store`, the view makes its
 * own from `services` (the repo's per-repo caches; the fallback builds its own). Keep `store`
 * the same for the view's lifetime. `graphOverlay` (the Find box) floats over the graph
 * panel, and hides with the graph while a file is open.
 */
export function RepoView({ repo, repoPath, graph, services, store: given, graphOverlay }: { repo: number; repoPath: string; graph: GraphPayload; services?: RepoServices; store?: RepoViewStore; graphOverlay?: ReactNode }) {
  const [store] = useState(() => given ?? createRepoViewStore(repo, repoPath, graph, services ?? createServices(repo)));
  useEffect(() => {
    store.getState().setGraph(graph);
  }, [store, graph]);
  // The Markdown renderer's chunk loads when idle after the first tab shows, so the
  // first MR/PR view or .md file renders at once (it stays out of the startup bundle).
  useEffect(() => preloadMarkdownWhenIdle(), []);
  return (
    <RepoViewContext value={store}>
      <RepoLayout graphOverlay={graphOverlay} />
    </RepoViewContext>
  );
}

/** GraphView driven by the store. Every callback it passes is stable, so the memoized rows
 * re-render only when their own selection changes. */
function ConnectedGraph() {
  const graph = useRepoView((s) => s.graph);
  const repoPath = useRepoView((s) => s.repoPath);
  const messages = useRepoView((s) => s.services.messages);
  const selected = useRepoView(selectedIndex);
  // A compare's or multi-selection's rows; GraphView hands each row only its own boolean,
  // so a change re-renders just the rows that join or leave.
  const pickedRows = useRepoView((s) => s.picks.rows);
  const alsoSelected = useMemo(() => new Set(pickedRows.filter((p) => typeof p === 'number')), [pickedRows]);
  const selectRow = useRepoView((s) => s.selectRow);
  const store = useRepoViewStore();
  // A commit a branch preset hides, selected in a reveal panel (no graph row): the selection, or
  // the cursor of a compare or multi-selection.
  const revealedId = useRepoView((s) => (s.selection.kind === 'commit' && s.selection.index < 0 ? s.selection.id : typeof s.picks.cursor === 'string' ? s.picks.cursor : null));
  // Every selected commit, by id: an open reveal panel's rows show theirs, hidden or not.
  const selection = useRepoView((s) => s.selection);
  const selectedIds = useMemo(() => {
    const g = store.getState().graph;
    if (selection.kind === 'commit') return new Set([selection.id]);
    return new Set(pickedRows.map((p) => (typeof p === 'number' ? g.rows[p]?.id : p)).filter((id) => id !== undefined));
  }, [selection, pickedRows, store]);
  const onSelectRevealed = useCallback((row: RowPayload, mods?: SelectMods, panel?: PanelRows) => store.getState().selectRevealed(row.id, mods, panel), [store]);
  const revealHead = useRepoView((s) => s.revealHead);
  // --- the chip of a branch being rebased in the active worktree (refetched with the graph) ---
  const worktree = useRepoView(openWorktree);
  const rebasing = useMemo(() => rebasingChip(graph, worktree), [graph, worktree]);
  // Find's matches: the rest dim at the 'filter' level (rowDim.ts). One O(1) lookup per
  // rendered row; GraphView hands each row only its own level, so a new search re-renders just
  // the rows whose level changed.
  const filterKeep = useRepoView((s) => s.filterKeep);
  const rowDim = useMemo<RowDim | null>(() => (filterKeep ? { dimmed: (i) => !filterKeep.has(graph.rows[i]?.id ?? '') && 'filter' } : null), [filterKeep, graph]);
  const gridRef = useRef<HTMLDivElement>(null);
  const zone = useFocusZone('graph', gridRef);
  // → and Enter open the first changed file as its list displays it, and the keyboard follows
  // it into the list (with nothing to open, it stays in the graph).
  const onUnhandledKey = useCallback((key: string) => {
    if (key !== 'ArrowRight' && key !== 'Enter') return false;
    store.getState().openFirstFile(displayedOrder);
    return true;
  }, [store]);
  // The commit menu (a plain right-click on the row) and the commit/tag menu on
  // a branch or tag label chip. Both build synchronously from the store (no backend
  // call before a menu shows).
  const services = useRepoView((s) => s.services);
  useEffect(() => warmCommitMenu(services), [services]);
  const onContextMenu = useCallback((e: MenuEventLike, row: RowPayload) => {
    openContextMenu(e, graphRowMenu(store, row));
  }, [store]);
  const onLabelContextMenu = useCallback((e: MouseEvent<HTMLElement>, row: RowPayload, label: RefLabel) => {
    openContextMenu(e, labelMenu(store, row, label));
  }, [store]);
  // --- double-clicks (registered by the features that own them) and the WIP row's menu ---
  const onLabelDoubleClick = useCallback((row: RowPayload, label: RefLabel) => { graphLabelDoubleClick(store, row, label); }, [store]);
  const onRowDoubleClick = useCallback((row: RowPayload) => { graphRowDoubleClick(store, row); }, [store]);
  const onWipContextMenu = useCallback((e: MenuEventLike, row: RowPayload) => { openContextMenu(e, wipMenu(store, row)); }, [store]);
  // A branch chip dropped on another: the menu of what to do to the one it landed on, at the release.
  const onLabelDrop = useCallback((from: DroppedLabel, onto: DroppedLabel, x: number, y: number) => {
    openContextMenu({ preventDefault() {}, stopPropagation() {}, clientX: x, clientY: y, timeStamp: performance.now() }, branchDropMenu(store, from, onto));
  }, [store]);
  const { tabId } = useRepoContext();
  // A name being typed on a commit's row (Create branch here, Rename…).
  const namedRow = useNameBox((s) => (s.box?.tabId === tabId && s.box.place.kind === 'row' ? s.box.place.rowId : null));
  const rowEditor = useMemo<RowEditor | null>(() => (namedRow === null ? null : { rowId: namedRow, render: () => <NameBoxField /> }), [namedRow]);
  return (
    <GraphView
      graph={graph}
      repoId={repoPath}
      messages={messages}
      selected={selected}
      onSelect={selectRow}
      alsoSelected={alsoSelected}
      onUnhandledKey={onUnhandledKey}
      gridRef={gridRef}
      gridProps={zone}
      onContextMenu={onContextMenu}
      onLabelContextMenu={onLabelContextMenu}
      onLabelDoubleClick={onLabelDoubleClick}
      onRowDoubleClick={onRowDoubleClick}
      onWipContextMenu={onWipContextMenu}
      onLabelDrop={onLabelDrop}
      rowDim={rowDim}
      rebasing={rebasing}
      revealTip={revealHead}
      rowEditor={rowEditor}
      revealedId={revealedId}
      revealSelected={selectedIds}
      onSelectRevealed={onSelectRevealed}
    />
  );
}

/** The details panel in its error boundary, reset by the selection. Its own component, so only it
 * subscribes to the selection: RepoLayout re-rendering on every move would re-render the hidden,
 * kept diff panel too (zero work). */
function DetailsBoundary() {
  const selection = useRepoView((s) => s.panel?.selection);
  return <PanelErrorBoundary name="Details" resetKey={selection}><DetailsPanel /></PanelErrorBoundary>;
}

function RepoLayout({ graphOverlay }: { graphOverlay?: ReactNode }) {
  const { tabId } = useRepoContext();
  const view = useCenterView(tabId);
  const center = view !== null;
  const store = useRepoViewStore();
  const diff = useRepoView((s) => s.diff);
  const diffOpen = diff !== null;
  // The later of the view and the file is on top (`centerViewOnTop`).
  const viewOnTop = centerViewOnTop(view, diff);
  // The last file opened: what the kept (hidden) diff panel holds while none is. `session`
  // counts the opens, so the panel knows a reopen from a switch while open.
  const [kept, setKept] = useState<{ target: DiffTarget; session: number; closed: boolean } | null>(null);
  if (!diff && kept && !kept.closed) setKept({ ...kept, closed: true });
  if (diff && (!kept || kept.closed || kept.target !== diff)) setKept({ target: diff, session: (kept?.session ?? 0) + (!kept || kept.closed ? 1 : 0), closed: false });
  // The panel appears with its first selection's content, all loaded.
  const hasPanel = useRepoView((s) => s.panel !== null);
  const pending = useRepoView((s) => s.panelPending);
  // The right panel's landmark name follows what it shows.
  const panelLabel = useRepoView((s) => {
    const kind = s.panel?.selection.kind;
    return kind === 'compare' || kind === 'compareWorktree' ? 'Compare' : kind === 'multi' ? 'Selected commits' : kind === 'wip' ? 'Working tree changes' : 'Commit details';
  });
  // The profile's width when it has one (the website demo's narrow start); the default otherwise.
  const [prefW, setRightW] = useState<number>(() => useAppState.getState().profile.rightPanelWidth ?? RIGHT_PANEL.default);
  const viewRef = useRef<HTMLDivElement>(null);
  const maxW = useRightPanelMax(viewRef);
  // The chosen width, re-clamped to the window: widening the window again restores it.
  const rightW = Math.min(prefW, maxW);
  // PanelResizer writes the live width straight here while dragging (rAF-coalesced), bypassing
  // React until the drag ends — a drag never re-renders the graph, the diff editor or the
  // details panel per pointer event.
  const rightPanelRef = useRef<HTMLElement>(null);
  // Esc, from wherever the focus is: one handler on `window`, not per zone.
  useAppEscape(store, viewRef, tabId);
  // The kept diff panel may unmount with the view while hidden, when its own attach cleanup has
  // already run: let the shared editor go of its box. Outside the panel's `<Activity>`, so
  // it runs on this unmount; a microtask, once the view's DOM is gone.
  useEffect(() => () => queueMicrotask(releaseDetachedEditors), []);
  // The Monaco menu, installed once a diff has been opened (not just while the
  // panel is on screen: there's nothing to detach before the first open, and a right-click right
  // after a reopen must still work). The boolean, not `kept` itself, is the dependency: `kept`'s
  // identity changes on every file switch, and re-registering the same handler each time would be
  // wasted work. Deferred behind it so this never triggers Monaco's own lazy chunk
  // on a tab that never opens a diff; by the time it flips, `LazyDiffPanel` is already loading it.
  // A center view's editor (File History's file) needs it too, a diff opened or not.
  const viewEditor = useCenterViewHasEditor(tabId);
  const menuWanted = kept !== null || viewEditor;
  useEffect(() => {
    if (!menuWanted) return;
    let live = true;
    void loadMonacoHost().then((host) => {
      if (!live) return;
      host.setContextMenuHandler((e) => {
        const build = monacoMenu(store, e, tabId);
        const rows = build();
        if (rows.length > 0) useMenu.getState().show(rows, e.x, e.y, performance.now(), build);
      });
    });
    return () => {
      live = false;
      void loadMonacoHost().then((host) => host.setContextMenuHandler(null)).catch(() => {});
    };
  }, [menuWanted, store, tabId]);
  // Ctrl+W closes the open file from anywhere, even with focus on <body>, else the tab: the
  // app's shortcut (`app/coreActions.ts`), acting on the active tab's store.
  return (
    <div ref={viewRef} className="repo-view" data-testid="repo-view">
      <main className="center-panel">
        <Activity mode={diffOpen || center ? 'hidden' : 'visible'}>
          <PanelErrorBoundary name="Graph"><ConnectedGraph /></PanelErrorBoundary>
          {graphOverlay}
        </Activity>
        {/* Once opened, the diff panel stays mounted, hidden while no file is open, so a
            reopen wakes the same panel and editor (no lazy-chunk suspense, no re-attach). Hidden,
            it runs no effects: no keys, observers, timers or focus. */}
        {kept && (
          <Activity mode={diffOpen && !viewOnTop ? 'visible' : 'hidden'}>
            <PanelErrorBoundary name="Diff" resetKey={diff?.key ?? kept.target.key}><LazyDiffPanel target={diff ?? kept.target} session={kept.session} /></PanelErrorBoundary>
          </Activity>
        )}
        {/* A center view (File History, …) takes the graph's place. The later of it and
            a file is on top. A view opened over a file hides it until the view closes; a file
            opened over the view wins: the view waits mounted underneath, hidden with its state
            kept (the edited rebase plan), and comes back when the file closes. */}
        {center && (
          <Activity mode={viewOnTop ? 'visible' : 'hidden'}>
            <CenterViewHost tabId={tabId} />
          </Activity>
        )}
      </main>
      {/* Hidden until something is selected, so a fresh view gives the graph the full width. */}
      {hasPanel && (
        <>
          <PanelResizer defaultWidth={RIGHT_PANEL.default} width={rightW} min={RIGHT_PANEL.min} max={maxW} onChange={setRightW} panelRef={rightPanelRef} />
          <aside ref={rightPanelRef} className="right-panel" aria-label={panelLabel} aria-busy={pending} style={{ width: rightW }}>
            {/* The next selection is loading: the previous one stays, and past ~150 ms (CSS
                delay) a thin progress line shows. */}
            {pending && <div className="panel-busy" data-testid="panel-busy" aria-hidden="true" />}
            <DetailsBoundary />
          </aside>
        </>
      )}
    </div>
  );
}
