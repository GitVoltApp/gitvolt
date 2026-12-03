import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDownWideNarrow, ChevronDown, ChevronRight, ChevronsDownUp, ChevronsUpDown, FolderOpen } from 'lucide-react';
import { Fragment, memo, useCallback, useDeferredValue, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type MouseEvent, type ReactNode, type Ref } from 'react';
import { errorMessage } from '../api/client';
import type { DiffSpec } from '../api/gen/DiffSpec';
import type { FileChange } from '../api/gen/FileChange';
import type { FileListPayload } from '../api/gen/FileListPayload';
import { fileMenu, folderMenu, warmFileMenu } from '../menu/menuEnv';
import { openContextMenu, useMenu } from '../menu/menuStore';
import { useContextTarget } from '../menu/contextTarget';
import { filesKey } from '../repo/services';
import { useRepoView, useRepoViewStore, type DiffTarget } from '../repo/store';
import { DENSITY_METRICS, useDensity } from '../theme/density';
import { HoverTooltip, useHoverTooltip } from '../ui/HoverTooltip';
import { BUSY_DELAY_MS, useLateFlag } from '../util/lateFlag';
import type { ConflictKind } from '../api/gen/ConflictKind';
import { CONFLICT_LABEL, conflictSentence } from '../conflicts/sides';
import { useConflictSides } from '../conflicts/useOperation';
import { useFileListPrefs } from './fileListPrefs';
import { REVEAL_WAIT_MS, takeReveal, useFileReveal } from './reveal';
import { allFolderPaths, buildRows, countByStatus, matchesFilter, NONE_COLLAPSED, rowIndent, stepFile, TREE, type FileListMode, type FileRow, type StatusCounts } from './fileTree';
import { useListColours } from '../fileColours/listColours';
import { useFolderCollapse } from './folderMemory';
import { FilesFilter } from './FilesFilter';
import { useWipFilter, wipFilterOf } from '../details/wipFilter';
import { PathTooltip } from './RenamePaths';
import { PathTreeToggle } from './PathTreeToggle';
import { StatusIcon } from './StatusIcon';
import { LfsMark } from '../lfs/LfsMark';
import { createFileCtx, createFileRow, useCreateFileInput } from './createFile';
import { CreateFileInput } from './CreateFileInput';
import { worthPrefetching } from './prefetch';
import { fileMarks, FILE_RULER_WIDTH, fileRulerColors, fileRulerMarks } from './fileRuler';
import { RulerFrame } from '../diff/RulerFrame';
import { preloadFirstDiff } from '../repo/LazyDiffPanel';
import { tabIdOf } from '../app/tabStores';
import type { MenuRow } from '../menu/types';
import { submoduleStateText } from '../submodules/labels';
import './files.css';

/** A file-list row's height, CSS px: the density preset's (`--file-row-h` on :root
 * carries the same value). */
export const useFileRowH = () => useDensity((s) => DENSITY_METRICS[s.density].fileRowH);

/** "View all files": every path in `commit`'s tree (null until loaded), or the load's error. */
/** `useTreePaths`' prefix for a worktree's tracked files. */
const WORKTREE_SOURCE = 'wt:';

/** `commit`: a commit's tree, or `wt:<path>`, a worktree's tracked files, read again
 * whenever `refresh` changes (the WIP list moved) while the previous ones stay shown. */
function useTreePaths(commit: string | null, refresh?: unknown) {
  const services = useRepoView((s) => s.services);
  const [state, setState] = useState<{ commit: string; paths: string[] | null; error: string | null } | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!commit) return;
    let live = true;
    const load = commit.startsWith(WORKTREE_SOURCE) ? services.worktreeFiles.get(commit.slice(WORKTREE_SOURCE.length)) : services.treeFiles.get(commit);
    load.then(
      (paths) => { if (live) setState({ commit, paths, error: null }); },
      (e: unknown) => { if (live) setState({ commit, paths: null, error: errorMessage(e) }); },
    );
    return () => { live = false; };
  }, [commit, services, attempt, refresh]);
  const mine = commit && state?.commit === commit ? state : null;
  return {
    paths: mine?.paths ?? null,
    error: mine?.error ?? null,
    retry: () => {
      setState(null);
      setAttempt((n) => n + 1);
    },
  };
}

const stats = (c: FileChange | null) => (!c ? '' : c.additions === null ? 'binary' : `+${c.additions} −${c.deletions ?? 0}`);

/** `text`, with its first case-insensitive match of `query` wrapped for highlighting (feedback
 * "if cheap" — one match, in the text actually shown; no cross-row or cross-segment work). */
function highlightMatch(text: string, query: string): ReactNode {
  if (!query) return text;
  const i = text.toLowerCase().indexOf(query);
  if (i === -1) return text;
  return (
    <Fragment>
      {text.slice(0, i)}
      <mark className="filter-match">{text.slice(i, i + query.length)}</mark>
      {text.slice(i + query.length)}
    </Fragment>
  );
}

/** The keys the list handles (`onKeyDown`'s switch, besides the Shift+F10 menu). */
const HANDLED_KEYS: ReadonlySet<string> = new Set(['ContextMenu', 'ArrowDown', 'ArrowUp', 'PageDown', 'PageUp', 'Home', 'End', 'ArrowLeft', 'ArrowRight', 'Enter', ' ']);

const COUNT_KINDS = ['modified', 'added', 'deleted', 'renamed', 'conflicted'] as const;

/** "2 modified · 1 renamed": the non-zero counts, in the header's order. */
export const countsText = (c: StatusCounts, sep = ' · ') => COUNT_KINDS.filter((k) => c[k] > 0).map((k) => `${c[k]} ${k}`).join(sep);

/** Coloured status icons with their numbers, non-zero kinds only. Named as
 * one image ("2 modified · 1 renamed"); the icons themselves are decorative. */
export function StatusCountsView({ counts, testId, size }: { counts: StatusCounts; testId: string; size: number }) {
  const text = countsText(counts);
  if (!text) return null;
  return (
    <span className="status-counts" data-testid={testId} role="img" aria-label={text}>
      {COUNT_KINDS.filter((k) => counts[k] > 0).map((k) => (
        <span key={k} className="status-count"><StatusIcon status={k} size={size} decorative />{counts[k]}</span>
      ))}
    </span>
  );
}

/** `onPress`/`onMenu` are the list's two stable handlers (they get the row and its index back), so a
 * row's props are all primitives or the rows' own memoized objects and `memo` can skip it. */
interface RowProps { /** The scope fill of the row (file colours), or null. */ tint: string | null; id: string; index: number; row: FileRow; mode: FileListMode; active: boolean; /** Its context menu is open (the outline; a right-click never selects). */ context: boolean; top: number; height: number; filterQuery: string; onPress: (e: MouseEvent, row: FileRow, index: number) => void; onMenu: (e: MouseEvent, row: FileRow) => void; renderActions?: (row: FileRow) => ReactNode }

/** The role of a row: tree mode is a `tree` of `treeitem`s (`aria-level`, folders `aria-expanded`),
 * path mode a flat `listbox` of `option`s. */
const rowRole = (mode: FileListMode) => (mode === 'tree' ? 'treeitem' : 'option');

/** The file list a row is in: its tooltip opens left of it, over the center panel, so it never
 * covers the rows above or below. */
const fileListOf = (row: HTMLElement) => row.closest('.file-list');

/** A conflicted row's tooltip line: the conflict with its sides named. */
function ConflictTip({ kind, worktree }: { kind: ConflictKind; worktree: string }) {
  return <div className="conflict-tip">{conflictSentence(kind, useConflictSides(worktree))}</div>;
}

/** A folder row, or a file row with its full path in an instant hover tooltip, left of the list (a rename: old,
 * ↓, new). A renamed file shows its new name (tree) or new path (path view); the
 * old one is in the tooltip and the diff header. */
const Row = memo(function Row({ tint, id, index, row, mode, active, context, top, height, filterQuery, onPress, onMenu, renderActions }: RowProps) {
  const style = { top, height, paddingLeft: rowIndent(row.depth), gap: TREE.gap, ...(tint ? { '--row-tint': tint } : null) } as CSSProperties;
  const file = row.kind === 'file' ? row : null;
  const role = rowRole(mode);
  const level = mode === 'tree' ? row.depth + 1 : undefined;
  const onMouseDown = (e: MouseEvent) => onPress(e, row, index);
  const conflict = file?.change?.conflict && file.target.new.kind === 'worktree' ? { kind: file.change.conflict, worktree: file.target.new.worktree } : null;
  const path = file ? <PathTooltip path={file.target.path} oldPath={file.change?.oldPath ?? null} /> : null;
  // A folder's tooltip is its full path, only while its name doesn't fit (a long compacted
  // a/b/c/d run cut off at the side).
  const tip = useHoverTooltip({ content: file ? (conflict ? <>{path}<ConflictTip {...conflict} /></> : path) : row.kind === 'folder' ? row.path : null, placement: 'left-of', leftOf: fileListOf });
  const cutOff = (e: MouseEvent<HTMLElement>) => {
    const name = e.currentTarget.querySelector<HTMLElement>('.file-name');
    return !!name && name.scrollWidth > name.clientWidth;
  };
  const folderTip = {
    ...tip.triggerProps,
    onMouseEnter: (e: MouseEvent<HTMLElement>) => { if (cutOff(e)) tip.triggerProps.onMouseEnter(e); },
    onMouseOver: (e: MouseEvent<HTMLElement>) => { if (cutOff(e)) tip.triggerProps.onMouseOver(e); },
    onMouseMove: (e: MouseEvent<HTMLElement>) => { if (cutOff(e)) tip.triggerProps.onMouseMove(e); },
  };
  if (row.kind === 'folder') {
    return (
      <div id={id} role={role} aria-selected={active} aria-level={level} aria-expanded={row.expanded} data-context={context || undefined} data-kind="folder" data-tinted={tint ? true : undefined} data-path={row.path} className="file-row" style={style} onMouseDown={onMouseDown} onContextMenu={(e) => { tip.hide(); onMenu(e, row); }} {...folderTip}>
        <span className="file-chevron" style={{ width: TREE.chevron }}>{row.expanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}</span>
        <span className="file-name">{highlightMatch(row.name, filterQuery)}</span>
        {row.counts && <StatusCountsView counts={row.counts} testId="folder-counts" size={10} />}
        {row.lines && <span className="file-stats"><span className="added">+{row.lines.added}</span> <span className="deleted">−{row.lines.deleted}</span></span>}
        {renderActions?.(row)}
        {tip.tooltip}
      </div>
    );
  }
  const c = row.change;
  const s = stats(c);
  const sub = c?.submodule ? submoduleStateText(c.submoduleState) : '';
  return (
    <div
      id={id}
      role={role}
      aria-selected={active}
      aria-level={level}
      data-kind="file"
      data-tinted={tint ? true : undefined}
      data-context={context || undefined}
      data-path={row.target.path}
      className={c ? 'file-row' : 'file-row unchanged'}
      style={style}
      onMouseDown={onMouseDown}
      onContextMenu={(e) => {
        tip.hide();
        onMenu(e, row);
      }}
      {...tip.triggerProps}
    >
      {c ? <StatusIcon status={c.status} size={TREE.icon} /> : <span className="status-spacer" style={{ width: TREE.icon }} aria-hidden="true" />}
      {mode === 'path' && row.dir && <span className="file-dir">{highlightMatch(row.dir, filterQuery)}/</span>}
      <span className="file-name">{highlightMatch(row.name, filterQuery)}</span>
      <LfsMark path={row.target.path} />
      {c?.conflict ? <span className="file-conflict">{CONFLICT_LABEL[c.conflict]}</span> : sub ? <span className="file-submodule">{sub}</span> : s && (
        <span className="file-stats">
          {c?.additions === null ? 'binary' : <><span className="added">+{c?.additions}</span> <span className="deleted">−{c?.deletions}</span></>}
        </span>
      )}
      {renderActions?.(row)}
      {tip.tooltip}
    </div>
  );
});

/**
 * The active row: the keyboard cursor while the diff it was set for is still open, else the
 * open file's row, else (its folder collapsed) the deepest visible folder holding it.
 */
function activeRowId(rows: FileRow[], cursor: Cursor | null, open: { key: string; path: string } | null, own: boolean, cursorHere: boolean): string | null {
  const openKey = open?.key ?? null;
  // With no diff open, only the list the cursor was last put in shows it (a WIP has two).
  if (cursor && cursor.diffKey === openKey && (openKey !== null || cursorHere) && rows.some((r) => r.id === cursor.id)) return cursor.id;
  if (!own || !open) return null;
  const row = rows.find((r) => r.kind === 'file' && r.target.key === open.key);
  if (row) return row.id;
  let folder: FileRow | null = null;
  for (const r of rows) if (r.kind === 'folder' && open.path.startsWith(`${r.path}/`) && (!folder || r.depth > folder.depth)) folder = r;
  return folder?.id ?? null;
}

/** Where the keyboard is, and the open diff (its key) at the moment it was put there. */
interface Cursor { id: string; diffKey: string | null }

/**
 * A virtualized file list: header counts, Path/Tree, View all files, sort, and rows
 * that open their diff on click or on Up/Down (no separate Enter step). Opening a file prefetches
 * its neighbours' contents; the prefetch queue is replaced on every move, so files the user has
 * moved past are dropped before they're requested.
 *
 * The listbox carries `data-open-file` when it holds the open file and `data-empty` when it has
 * no rows, so the files zone can focus the right list (WIP has two). `sharedMode` (WIP):
 * Path/Tree is the panel's one shared toggle, and the counts and totals are on its section header.
 */
/** What a WIP panel asks of a list: whether it has files, and to take the keyboard at its
 * first or last file (opening it), when up/down crosses over from the other list. */
export interface FileListHandle { hasFiles(): boolean; enter(edge: 'first' | 'last'): void }

export function FileList({ list, spec, label, allFilesCommit: commitOf = null, allFilesWorktree = null, sharedMode = false, onLeave, renderActions, toolEnd, canCreate = true, listMenu, ref }: { /** Create file… on the list's empty space (false: the WIP's Staged and Conflicted lists). */ canCreate?: boolean; /** Rows the list's empty space offers before Create file… (a WIP section's). */ listMenu?: () => MenuRow[]; renderActions?: (row: FileRow) => ReactNode; /** `sharedMode`: shown at the right end of the tool line (WIP: the section's +/− totals). */ toolEnd?: ReactNode; list: FileListPayload; spec: DiffSpec; label: string; allFilesCommit?: string | null; /** The WIP row's View all files, of this worktree's tracked files. */ allFilesWorktree?: string | null; sharedMode?: boolean; onLeave?: (dir: 1 | -1) => boolean; ref?: Ref<FileListHandle> }) {
  const store = useRepoViewStore();
  const repoPath = useRepoView((s) => s.repoPath);
  const openFile = useRepoView((s) => s.openFile);
  const closeDiffTo = useRepoView((s) => s.closeDiffTo);
  const closeDiff = useRepoView((s) => s.closeDiff);
  const openKey = useRepoView((s) => s.diff?.key ?? null);
  const openPath = useRepoView((s) => s.diff?.path ?? null);
  const { mode, sort, allFiles: commitAllFiles, wipAllFiles, set: setPrefs } = useFileListPrefs();
  // The WIP row's View all files lists the worktree's tracked files, on its own toggle.
  const allFilesWanted = allFilesWorktree ? wipAllFiles : commitOf ? commitAllFiles : false;
  const allFilesCommit = commitOf ?? (allFilesWorktree ? `${WORKTREE_SOURCE}${allFilesWorktree}` : null);
  const toggleAllFiles = () => setPrefs(allFilesWorktree ? { wipAllFiles: !wipAllFiles } : { allFiles: !commitAllFiles });
  const [cursor, setCursor] = useState<Cursor | null>(null);
  // "View all files"' filter: transient, never persisted, and only shown (or
  // applied) while View all files is on — cleared when it's turned off.
  const [filterText, setFilterText] = useState('');
  useEffect(() => { if (!allFilesWanted) setFilterText(''); }, [allFilesWanted]);
  // The file menu's openers and remotes, loaded ahead so it opens fully drawn.
  const services = useRepoView((s) => s.services);
  const graph = useRepoView((s) => s.graph);
  useEffect(() => warmFileMenu(services, graph), [services, graph]);
  const hasFiles = list.files.length > 0;
  useEffect(() => { if (hasFiles) preloadFirstDiff(); }, [hasFiles]);
  const tree = useTreePaths(allFilesWanted ? allFilesCommit : null, allFilesWorktree ? list : undefined);
  const paths = tree.paths;
  // The layout switches only once the full tree is here: until then the previous list stays
  // as it was, under a thin progress line, so there's never a half-switched list. A failed load
  // is settled too (its error row shows). Turning it off is instant.
  const allFilesLoading = allFilesWanted && !!allFilesCommit && paths === null && tree.error === null;
  const allFiles = allFilesWanted && !allFilesLoading;
  const slow = useLateFlag(allFilesLoading, BUSY_DELAY_MS, allFilesCommit ?? '');
  // The WIP's lists take the header's one filter; no box of their own.
  const wipQuery = useWipFilter((s) => { const f = wipFilterOf(s.byTab, tabIdOf(store)); return f.open ? f.text.trim().toLowerCase() : ''; });
  // The box shows each key at once; the list follows when the main thread is free (thousands of files).
  const filterQuery = useDeferredValue(allFiles ? (sharedMode ? wipQuery : filterText.trim().toLowerCase()) : '');
  const unchanged = useMemo(() => (allFiles && allFilesCommit && paths ? { commit: allFilesCommit, paths, worktree: allFilesWorktree ?? undefined } : null), [allFiles, allFilesCommit, paths, allFilesWorktree]);
  // The filter narrows both the changed and the unchanged files it's built from; a folder with no
  // surviving descendant just isn't in the tree `buildRows` builds from what's left.
  const filteredFiles = useMemo(() => (filterQuery ? list.files.filter((f) => matchesFilter(f.path, filterQuery)) : list.files), [list.files, filterQuery]);
  const filteredUnchanged = useMemo(() => {
    if (!unchanged) return null;
    if (!filterQuery) return unchanged;
    return { commit: unchanged.commit, paths: unchanged.paths.filter((p) => matchesFilter(p, filterQuery)) };
  }, [unchanged, filterQuery]);
  const folders = useMemo(() => (mode === 'tree' ? allFolderPaths(filteredFiles, filteredUnchanged) : []), [mode, filteredFiles, filteredUnchanged]);
  const colours = useListColours();
  const [collapsed, setCollapsed] = useFolderCollapse(repoPath, folders, colours.startsCollapsed);
  const rowsFor = useCallback((c: ReadonlySet<string>) => buildRows({ files: filteredFiles, spec, unchanged: filteredUnchanged, mode, sort, collapsed: c }), [filteredFiles, spec, filteredUnchanged, mode, sort]);
  const rows = useMemo(() => rowsFor(collapsed), [rowsFor, collapsed]);
  // The rows with every directory expanded: ↑/↓ walk the files in this order, so a
  // collapsed directory's files are reachable from the keyboard. Built on the first use only.
  const fullRows = useRef<{ of: typeof rowsFor; rows: FileRow[] } | null>(null);
  const allRows = () => {
    if (collapsed.size === 0) return rows;
    if (fullRows.current?.of !== rowsFor) fullRows.current = { of: rowsFor, rows: rowsFor(NONE_COLLAPSED) };
    return fullRows.current.rows;
  };
  // Every target key of this list starts with its spec's key (`targetFor`, `fileViewTarget`).
  const own = openKey !== null && openKey.startsWith(`${filesKey(spec)}|`);
  const cursorHere = useRepoView((s) => s.fileListCursor === filesKey(spec));
  const setFileListCursor = useRepoView((s) => s.setFileListCursor);
  const activeId = activeRowId(rows, cursor, openKey !== null && openPath !== null ? { key: openKey, path: openPath } : null, own, cursorHere);
  const scrollRef = useRef<HTMLDivElement>(null);
  const baseId = useId();
  const rowH = useFileRowH();
  const v = useVirtualizer({ count: rows.length, getScrollElement: () => scrollRef.current, estimateSize: () => rowH, overscan: 12, initialRect: { width: 400, height: 400 } });
  // A density change re-lays the rows out at the new height.
  const laidOutRowH = useRef(rowH);
  useLayoutEffect(() => {
    if (laidOutRowH.current === rowH) return;
    laidOutRowH.current = rowH;
    v.measure();
  }, [rowH, v]);
  const counts = countByStatus(list.files);
  const items = v.getVirtualItems();
  const activeIndex = rows.findIndex((r) => r.id === activeId);
  // A file opened from outside the list (the next one after a stage): scrolled into view, a
  // no-op when it already is (a click or ↑/↓ moved it there).
  useLayoutEffect(() => {
    if (activeIndex >= 0 && own) v.scrollToIndex(activeIndex, { align: 'auto' });
  }, [activeIndex, own, v]);
  const rowId = (index: number) => `${baseId}-row-${index}`;

  // `among`: the rows `index` is in (the next render's, after ↑/↓ expanded a directory).
  const open = (index: number, among: FileRow[] = rows) => {
    const row = among[index];
    if (row?.kind !== 'file') return;
    // The files ↑/↓ would open next, fetched ahead unless they're heavy (`worthPrefetching`).
    const near = (step: 1 | -1): DiffTarget | null => {
      for (let j = index + step; j >= 0 && j < among.length; j += step) {
        const r = among[j];
        if (r.kind === 'file') return worthPrefetching(r.target, r.change) ? r.target : null;
      }
      return null;
    };
    openFile(row.target, [near(-1), near(1)].filter((t): t is DiffTarget => t !== null));
  };
  // Puts the cursor on `row`; a file row opens, so the cursor belongs to its diff.
  const place = (row: FileRow) => {
    setCursor({ id: row.id, diffKey: row.kind === 'file' ? row.target.key : openKey });
    setFileListCursor(filesKey(spec));
  };
  /** The first file row from `from` (inclusive) stepping by `step`; failing that, by `fallback`
   * from the same place. -1 when there's none. */
  const fileAt = (from: number, step: 1 | -1, fallback?: 1 | -1): number => {
    for (let j = from; j >= 0 && j < rows.length; j += step) if (rows[j].kind === 'file') return j;
    return fallback ? fileAt(from, fallback) : -1;
  };
  /** `j`, or `wrap()`'s result when `j` is -1 (↑/↓ wrap at the list's ends). */
  const orWrap = (j: number, wrap: () => number): number => (j === -1 ? wrap() : j);
  /** Puts the cursor on file row `j`, scrolls to it and opens it; nothing if there's none, or
   * it's the open file already. */
  const moveToFile = (j: number) => {
    const row = rows[j];
    if (row?.kind !== 'file' || (j === activeIndex && row.target.key === openKey)) return;
    place(row);
    v.scrollToIndex(j, { align: 'auto' });
    open(j);
  };
  /** ↑/↓'s move: onto `to`'s file, first expanding the collapsed directories that
   * hide it, as a click on their chevrons would; the scroll waits for the expanded rows. */
  const stepTo = (to: NonNullable<ReturnType<typeof stepFile>>) => {
    if (to.expand.length === 0) return moveToFile(rows.findIndex((r) => r.id === to.row.id));
    const next = new Set(collapsed);
    for (const p of to.expand) next.delete(p);
    const after = rowsFor(next);
    setCollapsed(next);
    place(to.row);
    scrollToId.current = to.row.id;
    open(after.findIndex((r) => r.id === to.row.id), after);
  };
  const scrollToId = useRef<string | null>(null);
  useLayoutEffect(() => {
    const id = scrollToId.current;
    if (id === null) return;
    scrollToId.current = null;
    const j = rows.findIndex((r) => r.id === id);
    if (j >= 0) v.scrollToIndex(j, { align: 'auto' });
  }, [rows, v]);
  // A file or folder shown from outside (a pasted path, `files/reveal.ts`): once this list has
  // its row, the folders above it (and a folder itself) expand, and it scrolls into view; a
  // folder also gets the cursor, and the keyboard.
  const reveal = useFileReveal((s) => s.req);
  useEffect(() => {
    if (!reveal || reveal.tabId !== tabIdOf(store)) return;
    if (Date.now() - reveal.at > REVEAL_WAIT_MS) return takeReveal(reveal);
    const row = rowsFor(NONE_COLLAPSED).find((r) => (reveal.folder ? r.kind === 'folder' && r.path === reveal.path : r.kind === 'file' && r.target.path === reveal.path));
    if (!row) return;
    takeReveal(reveal);
    const next = new Set([...collapsed].filter((p) => p !== reveal.path && !reveal.path.startsWith(`${p}/`)));
    if (next.size !== collapsed.size) setCollapsed(next);
    if (row.kind === 'folder') {
      place(row);
      scrollRef.current?.focus({ preventScroll: true });
    }
    const j = rows.findIndex((r) => r.id === row.id);
    if (next.size === collapsed.size && j >= 0) v.scrollToIndex(j, { align: 'center' });
    else scrollToId.current = row.id;
  }, [reveal, rowsFor]); // eslint-disable-line react-hooks/exhaustive-deps
  /** The file `step` from the active row (or from outside the list, with no active row), in
   * expanded order. */
  const stepFrom = (id: string | null, step: 1 | -1) => stepFile(allRows(), collapsed, id, step);
  /** The first file row with changes from `from` (inclusive) stepping by `step`. -1 when there's
   * none ("Previous/Next changed file" skips unchanged rows). */
  const changedFileAt = (from: number, step: 1 | -1): number => {
    for (let j = from; j >= 0 && j < rows.length; j += step) {
      const r = rows[j];
      if (r.kind === 'file' && r.change !== null) return j;
    }
    return -1;
  };
  /** "Previous changed file" / "Next changed file": from the active row, or an end when
   * there's none; wraps around. */
  const jumpChanged = (step: 1 | -1) => {
    const from = activeIndex >= 0 ? activeIndex + step : (step === 1 ? 0 : rows.length - 1);
    moveToFile(orWrap(changedFileAt(from, step), () => changedFileAt(step === 1 ? 0 : rows.length - 1, step)));
  };
  // Clearing the filter re-centres the selected row, once the wider, unfiltered
  // rows it scrolls against are the ones laid out (the effect below, keyed on `rows`/`activeIndex`
  // so it fires after that recompute, not on the click itself).
  const centerOnClear = useRef(false);
  const clearFilter = () => {
    centerOnClear.current = true;
    setFilterText('');
  };
  useLayoutEffect(() => {
    if (!centerOnClear.current) return;
    centerOnClear.current = false;
    if (activeIndex >= 0) v.scrollToIndex(activeIndex, { align: 'center' });
  }, [rows, activeIndex, v]);
  // The open file's row closes it (a toggle). The row keeps the cursor, with no
  // diff, so Enter/Space opens it again; the keyboard stays in the list.
  const toggleFile = (row: Extract<FileRow, { kind: 'file' }>, index: number) => {
    if (row.target.key === openKey) {
      setCursor({ id: row.id, diffKey: null });
      setFileListCursor(filesKey(spec));
      closeDiffTo('files');
    } else {
      place(row);
      open(index);
    }
  };
  // The file or folder menu for `row`. A folder's Open in ▸ Files opens a path in it:
  // its first file listed.
  const rowMenuFor = (row: FileRow) => {
    if (row.kind === 'file') return fileMenu(store, spec, row.target, row.change !== null);
    const inside = `${row.path}/`;
    const child = list.files.find((f) => f.path.startsWith(inside))?.path ?? unchanged?.paths.find((p) => p.startsWith(inside)) ?? `${inside}${row.name}`;
    // Mark resolved takes the conflicted files the folder shows (the filter's, when one is on).
    const conflicted = filteredFiles.filter((f) => f.status === 'U' && f.path.startsWith(inside)).map((f) => f.path);
    // Stage / Discard take the files its hover buttons do (`filesUnder`): the list's, under it.
    return folderMenu(store, spec, row.path, child, conflicted, list.files.filter((f) => f.path.startsWith(inside)));
  };
  // Create file… ends every row's menu too, so a list its rows fill
  // (no empty space to right-click) still offers it; its input opens at the top of this list.
  const menuFor = (row: FileRow) => {
    const build = rowMenuFor(row);
    if (!canCreate) return build;
    return (): MenuRow[] => {
      const rows = build();
      return [...rows, ...(rows.length ? [{ kind: 'separator' } as const] : []), createFileRow(store, `${filesKey(spec)}|${label}`, row.kind === 'folder' ? `${row.path}/` : undefined)];
    };
  };
  // From the keyboard, at `at`; timed from the key, before the rows are built.
  const showMenu = (row: FileRow, at: { x: number; y: number }) => {
    const t0 = performance.now();
    const build = menuFor(row);
    useMenu.getState().show(build(), at.x, at.y, t0, build);
  };
  const toggle = (path: string, expand?: boolean) =>
    setCollapsed((c) => {
      const next = new Set(c);
      if (expand ?? next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });

  // The rows' handlers are the same functions on every render (they reach the latest closure
  // through a ref), so a row re-renders only when its own props change.
  const latest = useRef({ toggleFile, place, toggle, menuFor });
  useLayoutEffect(() => { latest.current = { toggleFile, place, toggle, menuFor }; });
  const onRowPress = useCallback((e: MouseEvent, row: FileRow, index: number) => {
    // Every press toggles, the second of a quick pair too: the browser counts
    // it as a double-click (`detail` 2), but to the user it's just another click.
    if (e.button !== 0) return;
    const l = latest.current;
    if (row.kind === 'file') return l.toggleFile(row, index);
    l.place(row);
    l.toggle(row.path);
  }, []);
  // A right-click never moves the selection (`onRowPress` ignores it): the row gets the context
  // outline while its menu is open instead.
  const [contextRow, openContextFor] = useContextTarget<string>();
  const onRowMenu = useCallback((e: MouseEvent, row: FileRow) => openContextFor(row.id, () => openContextMenu(e, latest.current.menuFor(row))), [openContextFor]);
  // A right-click on the list's empty space (a row's own menu stops the event first): Create
  // file…, whose name input opens at the top of this list.
  const listKey = `${filesKey(spec)}|${label}`;
  // A WIP section's own rows (`listMenu`: Stage all, Discard all…) come first.
  const onEmptyMenu = (e: MouseEvent) => {
    if (!canCreate && !listMenu) return;
    openContextMenu(e, () => {
      const own = listMenu?.() ?? [];
      return [...own, ...(own.length && canCreate ? [{ kind: 'separator' } as const] : []), ...(canCreate ? [createFileRow(store, listKey)] : [])];
    });
  };
  const creating = useCreateFileInput((s) => s.open !== null && s.open.listKey === listKey && s.open.tabId === tabIdOf(store));
  const prefill = useCreateFileInput((s) => s.open?.prefill);
  const createWhere = creating ? createFileCtx(store) : null;

  useImperativeHandle(ref, () => ({
    hasFiles: () => allRows().some((r) => r.kind === 'file'),
    enter: (edge) => {
      scrollRef.current?.focus({ preventScroll: true });
      const to = stepFrom(null, edge === 'first' ? 1 : -1);
      if (to) stepTo(to);
    },
  }));

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    // A stale list (the next selection is loading) opens nothing; the keys it
    // would have handled are still swallowed, or the list would scroll natively and carry that
    // offset into the swapped-in list.
    const pending = store.getState().panelPending;
    if (pending) {
      if (HANDLED_KEYS.has(e.key) || (e.key === 'F10' && e.shiftKey)) e.preventDefault();
      return;
    }
    const i = activeIndex;
    const row = rows[i];
    // The context menu from the keyboard (the menu key, Shift+F10), at the active file's row.
    if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
      const el = row ? document.getElementById(rowId(i)) : null;
      if (row && el) {
        const r = el.getBoundingClientRect();
        showMenu(row, { x: r.left + rowIndent(row.depth), y: r.bottom });
        e.preventDefault();
      }
      return;
    }
    const page = Math.max(1, Math.floor((scrollRef.current?.clientHeight ?? 240) / rowH) - 1);
    const last = rows.length - 1;
    // The moves land on file rows only (folder rows are skipped), and open them.
    // ↓ past the last file wraps to the first, ↑ past the first wraps to the last.
    // ↑/↓ go file to file as if every directory were expanded, expanding the
    // collapsed ones they walk into (↓ lands on the first file inside, ↑ on the last).
    switch (e.key) {
      // Every key handled here is in HANDLED_KEYS (above): add new ones to both, or a pending list
      // would scroll on them.
      // `onLeave` (WIP): past the list's end, the other expanded list takes over (and wraps
      // the sequence as a whole); with none to take it, this list wraps on its own.
      case 'ArrowDown':
      case 'ArrowUp': {
        const step = e.key === 'ArrowDown' ? 1 : -1;
        const n = i < 0 ? stepFrom(null, 1) : stepFrom(row.id, step);
        if (n === null && onLeave?.(step)) break;
        const to = n ?? stepFrom(null, step);
        if (to) stepTo(to);
        break;
      }
      case 'PageDown': { const t = Math.min(last, i + page); moveToFile(fileAt(t, 1, -1)); break; }
      case 'PageUp': { const t = Math.max(0, i - page); moveToFile(fileAt(t, -1, 1)); break; }
      case 'Home': moveToFile(fileAt(0, 1)); break;
      case 'End': moveToFile(fileAt(last, -1)); break;
      // ← collapses an expanded folder; anywhere else it closes the diff and goes
      // back to the graph (the selection stays). → expands a collapsed folder, moves into an
      // expanded one (its first child), or opens the file (nothing if it's already open).
      case 'ArrowLeft':
        if (row?.kind === 'folder' && row.expanded) {
          place(row);
          toggle(row.path, false);
        } else closeDiff();
        break;
      case 'ArrowRight':
        if (row?.kind === 'folder' && !row.expanded) {
          place(row);
          toggle(row.path, true);
        } else if (row?.kind === 'folder') {
          // Expanded: on to its first child (a file opens, as every move onto one does).
          const child = rows[i + 1];
          if (child?.kind === 'file' && child.depth > row.depth) moveToFile(i + 1);
          else if (child && child.depth > row.depth) {
            place(child);
            v.scrollToIndex(i + 1, { align: 'auto' });
          }
        } else if (row?.kind === 'file' && row.target.key !== openKey) toggleFile(row, i);
        break;
      case 'Enter':
      case ' ':
        if (row?.kind === 'folder') {
          place(row);
          toggle(row.path);
        } else if (row?.kind === 'file') toggleFile(row, i);
        break;
      default:
        return;
    }
    e.preventDefault();
  };

  // View all files' ruler: where the changes are among the rest, worked out when the rows change.
  const rowsBox = useRef<HTMLDivElement>(null);
  const markRuns = useMemo(() => (allFiles ? fileMarks(rows) : []), [allFiles, rows]);
  const rulerMarks = useMemo(() => () => fileRulerMarks(markRuns, rowsBox.current?.offsetTop ?? 0, rowH), [markRuns, rowH]);

  const allExpanded = folders.every((p) => !collapsed.has(p));
  const hasChangedRow = useMemo(() => rows.some((r) => r.kind === 'file' && r.change !== null), [rows]);

  return (
    <div className="file-list">
      {!sharedMode && <div className="file-list-header">
        {countsText(counts) ? <StatusCountsView counts={counts} testId="file-counts" size={12} /> : <span className="file-counts" data-testid="file-counts">No changes</span>}
        <span className="file-totals" data-testid="file-totals"><span className="added">+{list.added}</span> <span className="deleted">−{list.deleted}</span></span>
      </div>}
      {sharedMode && rows.length > 0 && (mode === 'tree' ? (
        <div className="list-tool-line">
          <button type="button" className="list-tool" aria-label={allExpanded ? 'Collapse all' : 'Expand all'} disabled={folders.length === 0} onClick={() => setCollapsed(allExpanded ? new Set(folders) : new Set())}>
            {allExpanded ? <ChevronsDownUp size={12} aria-hidden /> : <ChevronsUpDown size={12} aria-hidden />}
            {allExpanded ? 'Collapse all' : 'Expand all'}
          </button>
          {toolEnd}
        </div>
      ) : (
        <div className="list-tool-line">
          <button type="button" className="list-tool" aria-label="Sort by status" aria-pressed={sort === 'status'} onClick={() => setPrefs({ sort: sort === 'status' ? 'path' : 'status' })}>
            <ArrowDownWideNarrow size={12} aria-hidden />
            Sort by status
          </button>
          {toolEnd}
        </div>
      ))}
      {!sharedMode && <>
      {/* Justified: the mode's action on the left, Path/Tree in the centre, View all files on
          the right. */}
      <div className="file-toolbar" role="toolbar" aria-label="File list options" aria-busy={allFilesLoading || undefined}>
        <div className="file-toolbar-start">
          {mode === 'tree' ? (
            // One smart button: expands everything unless everything already is (then collapses).
            // `icon-lead`: the chevrons' ink starts ~3 px into their box, so the
            // left padding is trimmed to match the text's right padding.
            <HoverTooltip content={allExpanded ? 'Collapse every folder' : 'Expand every folder'}>
              <button type="button" className="toolbar-button icon-lead" disabled={folders.length === 0} onClick={() => setCollapsed(allExpanded ? new Set(folders) : new Set())}>
                {allExpanded ? <ChevronsDownUp size={12} aria-hidden /> : <ChevronsUpDown size={12} aria-hidden />}
                <span className="tb-label">{allExpanded ? 'Collapse all' : 'Expand all'}</span>
              </button>
            </HoverTooltip>
          ) : (
            <HoverTooltip content="Sort by status, then path"><button type="button" className="toolbar-button icon-lead" aria-pressed={sort === 'status'} aria-description="Sort by status, then path" onClick={() => setPrefs({ sort: sort === 'status' ? 'path' : 'status' })}><ArrowDownWideNarrow size={12} aria-hidden /><span className="tb-label">Sort by status</span></button></HoverTooltip>
          )}
        </div>
        <div className="file-toolbar-center">
          {!sharedMode && <PathTreeToggle />}
        </div>
        <div className="file-toolbar-end">
          {allFilesCommit && <HoverTooltip content="Every file of the commit, not only the changed ones"><button type="button" className="toolbar-button icon-lead" aria-pressed={allFilesWanted} onClick={toggleAllFiles}><FolderOpen size={12} aria-hidden /><span className="tb-label">View all files</span></button></HoverTooltip>}
        </div>
        {slow && <div className="diff-progress" role="progressbar" aria-label="Loading all files" />}
      </div>
      </>}
      {allFiles && !sharedMode && (
        <FilesFilter
          value={filterText}
          onChange={setFilterText}
          onClear={clearFilter}
          onPrev={() => jumpChanged(-1)}
          onNext={() => jumpChanged(1)}
          canStep={hasChangedRow}
          onEmptyEscape={closeDiff}
        />
      )}
      {tree.error && (
        <div className="file-list-error">
          <span role="alert">Couldn't list all files: {tree.error}</span>
          <button type="button" className="inline-retry" onClick={tree.retry}>Retry</button>
        </div>
      )}
      <RulerFrame pane={scrollRef} active={allFiles} inactiveShown marks={rulerMarks} colors={fileRulerColors} width={FILE_RULER_WIDTH} className={allFiles ? 'file-ruler' : undefined}>
      <div
        ref={scrollRef}
        className="file-list-scroll"
        role={mode === 'tree' ? 'tree' : 'listbox'}
        aria-label={label}
        aria-activedescendant={activeIndex >= 0 && items.some((it) => it.index === activeIndex) ? rowId(activeIndex) : undefined}
        data-open-file={own || undefined}
        data-empty={rows.length === 0 || undefined}
        tabIndex={0}
        onKeyDown={onKeyDown}
        onContextMenu={onEmptyMenu}
      >
        {createWhere && 'ctx' in createWhere && <CreateFileInput ctx={createWhere.ctx} prefill={prefill} />}
        <div ref={rowsBox} style={{ height: v.getTotalSize(), position: 'relative' }}>
          {items.map((item) => {
            const row = rows[item.index];
            return (
              <Row
                key={row.id}
                tint={row.kind === 'file' ? colours.fileTint(row.target.path) : colours.folderTint(row.path)}
                id={rowId(item.index)}
                index={item.index}
                row={row}
                mode={mode}
                active={row.id === activeId}
                context={row.id === contextRow}
                top={item.start}
                height={rowH}
                filterQuery={filterQuery}
                onPress={onRowPress}
                onMenu={onRowMenu}
                renderActions={renderActions}
              />
            );
          })}
        </div>
      </div>
      </RulerFrame>
    </div>
  );
}
