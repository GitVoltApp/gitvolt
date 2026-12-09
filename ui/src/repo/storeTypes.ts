import type { StoreApi } from 'zustand/vanilla';
import type { BlobSource } from '../api/gen/BlobSource';
import type { CommitDetailsPayload } from '../api/gen/CommitDetailsPayload';
import type { CommitMessage } from '../api/gen/CommitMessage';
import type { DiffSpec } from '../api/gen/DiffSpec';
import type { FileChange } from '../api/gen/FileChange';
import type { FileListPayload } from '../api/gen/FileListPayload';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import type { DiffLine } from '../diff/monaco/host';
import type { RepoServices } from './services';

/** Keyboard focus areas. `sidebar` is registered by the app. */
export type FocusZone = 'sidebar' | 'graph' | 'files' | 'diff';

export type Loadable<T> = { status: 'idle' } | { status: 'loading' } | { status: 'ready'; data: T } | { status: 'error'; message: string };

export type Selection =
  | { kind: 'none' }
  | { kind: 'commit'; index: number; id: string }
  | { kind: 'wip'; index: number; worktree: string; name: string | null }
  | { kind: 'compare'; from: string; to: string }
  | { kind: 'compareWorktree'; from: string; worktree: string }
  /** A collapsed branch's ⋮ row (branch presets): it takes the keyboard cursor, but it's no
   * commit, so nothing loads and the panel shows nothing. `id` is the row's (`collapsed:<branch>@<newest sha>`). */
  | { kind: 'collapsed'; index: number; id: string }
  /** Three or more rows: their ids, top row (newest) first, and the id of the row a Shift
   * range starts from. No diff, no file lists. */
  | { kind: 'multi'; ids: readonly string[]; anchor: string };

/** What the center panel shows. `key` is stable for the same file in the same diff. */
export interface DiffTarget {
  key: string;
  path: string;
  oldPath: string | null;
  status: string;
  old: BlobSource;
  new: BlobSource;
  /** `file` = File View (the whole file, read-only); `diff` = Diff View. */
  view: 'diff' | 'file';
  /** Diff View opens at this line instead of the first change (a diff note's `file:line`). Each
   * open's own object: opening the same file at a line again goes there again. */
  line?: DiffLine;
  /** The file list's added + deleted lines, when it has them: what the diff's algorithm goes by. */
  changedLines?: number;
}

export interface FileSection { title: string | null; spec: DiffSpec; list: Loadable<FileListPayload> }

/** What the right panel shows: one selection with everything loaded for it. */
export interface PanelContent {
  selection: Exclude<Selection, { kind: 'none' }>;
  parent: number;
  details: Loadable<CommitDetailsPayload>;
  message: Loadable<CommitMessage>;
  sections: FileSection[];
}
/** A picked row: a graph row's index, or the id of a commit a branch preset hides (a reveal
 * panel's row, `RepoViewState.hidden` knows where it sits). */
export type Spot = number | string;

/** A commit a branch preset hides, as a reveal panel showed it: its row, its place in graph
 * order, the `k`th after graph row `after` (by id: a commit's, or the ⋮ row's of its run), and
 * the panel's (the id of the row it opens on). */
export interface HiddenPick { row: RowPayload; after: string; k: number; panel: string }

/** A reveal panel's rows, as a click in it hands them to the selection: its Shift ranges take the
 * hidden ones in between. `at`: the graph row it's open on (its ⋮ row or folded merge). */
export interface PanelRows { rows: readonly RowPayload[]; at: number }

/**
 * The selected rows of a compare or a multi-selection, graph rows by index and hidden commits by
 * id. Empty for a single selection (its row is the selection's `index`). All of them show as
 * selected.
 */
export interface Picks {
  /** In the order they were picked: a click, then each Ctrl+click; a Shift range from its anchor
   * out. A compare's FROM is the first, its TO the second. */
  rows: readonly Spot[];
  /** Where a Shift+click range starts: the row plain- or Ctrl+clicked last. `null`: not in the
   * loaded graph. */
  anchor: Spot | null;
  /** The keyboard's position: the row clicked last. `null`: not in the loaded graph. */
  cursor: Spot | null;
}

/** Row-click modifiers: `ctrl` toggles the row in or out, `shift` selects a range. */
export interface SelectMods { ctrl?: boolean; shift?: boolean }

/** A selection by row id, with the merge parent shown and the open file (`snapshotSelection`):
 * what a center view that drives the details panel puts back when it closes (the rebase editor). */
export interface SelectionSnapshot {
  rows: readonly string[];
  anchor: string | null;
  cursor: string | null;
  parent: number;
  diff: DiffTarget | null;
}

export interface RepoViewState {
  repo: number;
  repoPath: string;
  services: RepoServices;
  graph: GraphPayload;
  indexById: Map<string, number>;
  selection: Selection;
  /** A compare's or multi-selection's rows; empty for a single selection. */
  picks: Picks;
  /** The hidden commits of the reveal panels clicked in, by id: what the picks' string spots are. */
  hidden: ReadonlyMap<string, HiddenPick>;
  parent: number;
  /** The selected commit's header; `idle` unless a single commit is selected. */
  details: Loadable<CommitDetailsPayload>;
  /**
   * The selected commit's full message, from `services.messages` (the `commitMessage`
   * cache the graph tooltip shares): `CommitDetailsPayload` carries no message. `idle` unless a
   * single commit is selected.
   */
  message: Loadable<CommitMessage>;
  sections: FileSection[];
  /**
   * What the right panel shows (stale-while-loading): the selection's content
   * once its details, message (a single commit) and every file list have settled (loaded or
   * failed), else the previous selection's, unchanged, so the panel swaps in one render with no
   * empty or partial frame. `null` while nothing is selected, and until the first selection's
   * content has arrived.
   */
  panel: PanelContent | null;
  /** The selection's content is still loading: `panel` shows an earlier one. */
  panelPending: boolean;
  diff: DiffTarget | null;
  focus: FocusZone;
  /**
   * Bumped by every focus request (`setFocus`, and the actions that move focus). `useFocusZone`
   * re-focuses its element on each bump, even when `focus` already names its zone: `focus`
   * follows DOM focus-in only, so it can be stale after focus moved outside every zone.
   */
  focusRequest: number;
  /**
   * The file list (its `filesKey`) the keyboard cursor was last put in. With no diff open, only
   * that list shows its cursor row, so a WIP's two lists never both show one.
   */
  fileListCursor: string | null;
  setFileListCursor(key: string): void;
  /**
   * Find (Ctrl+F): the commit ids that match, or `null` for no search. While
   * set, the graph dims every other row's text at the row-dim mechanism's `'filter'` level
   * (rowDim.ts). By id, so a refresh that moves the rows keeps dimming the same commits.
   */
  filterKeep: ReadonlySet<string> | null;
  setFilterKeep(keep: ReadonlySet<string> | null): void;
  setGraph(graph: GraphPayload): void;
  /**
   * A write the user started is running (`watchHeadMove`). Once it has finished (`headWriteDone`),
   * the first graph (of the next two) whose HEAD differs from the one before it reveals the new
   * tip (`revealHead`): a rebase moves HEAD many times on the way, only its end counts. A passive
   * refresh (a fetch, the watcher, another process) never reveals. `endHeadWatch` on failure.
   */
  watchHeadMove(): void;
  headWriteDone(): void;
  endHeadWatch(): void;
  /** The tip to bring into view: a new object per HEAD move, so the same commit twice still scrolls. */
  revealHead: { id: string } | null;
  /**
   * The tab's watch is up (`true`, once `watchRepo` returned) or stopped: while it's up,
   * the WIP rows' lists are held in memory (`services.wip`) and loaded ahead, so selecting a WIP
   * row renders them at once. Stopped, they're dropped and read on selection again.
   */
  setWatched(on: boolean): void;
  /**
   * A plain click selects the row alone. A Ctrl+click adds the row to the
   * selection, or removes it if it's selected (never the only one). Shift+click selects the
   * rows from the anchor to this one; with Ctrl too, it adds them. Two rows are a compare, the
   * first picked as FROM; three or more, a multi-selection.
   */
  selectRow(index: number, mods?: SelectMods): void;
  selectCommitById(id: string): boolean;
  /**
   * A click on a reveal panel's row (`panel`: its rows), with `mods` as on a graph row
   * (`selectRow`). A commit a branch preset hides, selected alone, is a single selection with
   * `index: -1`, as it has no graph row; it joins a compare or multi-selection by id. It's kept
   * across `setGraph` while a preset is on (the commit may still be in the window), and takes its
   * row's index once it has one ("Expand in graph"). A commit that is a row is selected as one.
   */
  selectRevealed(id: string, mods?: SelectMods, panel?: PanelRows): void;
  /** The selection as it is now, by row id. */
  snapshotSelection(): SelectionSnapshot;
  /** Selects `snap`'s rows again, those still in the graph; none left, nothing is selected. With
   * every row back, its merge parent and open file come back too. */
  restoreSelection(snap: SelectionSnapshot): void;
  /** Compares commit `from` (FROM) with `to` (TO), with the anchor and the keyboard on `from`
   * ("Compare with HEAD"). False when either isn't in the loaded graph. */
  compareCommits(from: string, to: string): boolean;
  /** Reverses a two-commit compare. An open diff moves to the same file in the reversed list,
   * or closes. */
  swapCompare(): void;
  /** Leaves a compare or multi-selection for the anchor row alone. */
  exitCompare(): void;
  compareWithWorktree(from: string, worktree: string): void;
  setParent(parent: number): void;
  /** Opens `target` and prefetches `neighbours`' contents (object-addressed ones only). */
  openFile(target: DiffTarget, neighbours?: DiffTarget[]): void;
  /** Opens the first file of the first non-empty section. `order` gives a section's files as
   * its list displays them (Tree mode, Sort by status); the default is the backend's order. */
  openFirstFile(order?: FileOrder): void;
  setView(view: 'diff' | 'file'): void;
  closeDiff(): void;
  /** Closes the diff, focusing `zone` instead of the graph (the file list's toggle, H5b). */
  closeDiffTo(zone: FocusZone): void;
  setFocus(zone: FocusZone): void;
  /** Asked before the open file is left (`openFile`, `closeDiff`, `closeDiffTo`,
   * `selectRow`). It returns `true` when it took over: it calls `go` itself, or never. */
  setLeaveGuard(guard: ((go: () => void) => boolean) | null): void;
  /** Runs `go` once leaving the open file is settled: at once, or after the leave guard's prompt
   * (never, if it's cancelled). For what opens a file another way: Back/Forward and
   * Markdown links ask once, not once per step. */
  leaveThen(go: () => void): void;
  /**
   * File History's sticky mode, this tab's: set while File History is open
   * (`history/open.ts`), and cleared when it closes. Meanwhile a file opened from the right panel
   * (a click, Up/Down, Enter, the step after a stage) opens in File History too, Blame or not as
   * this says (`registerStickyOpener`). `null`: files open as usual.
   */
  stickyHistory: StickyHistory | null;
  setStickyHistory(mode: StickyHistory | null): void;
}

/** File History's mode while it's sticky: Blame on (`true`) or History alone. */
export interface StickyHistory { blame: boolean }

export type RepoViewStore = StoreApi<RepoViewState>;

/** A section's files in display order, as diff targets. */
export type FileOrder = (files: FileChange[], spec: DiffSpec) => DiffTarget[];
