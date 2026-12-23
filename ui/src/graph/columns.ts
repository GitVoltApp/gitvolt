import { create } from 'zustand';
import { SHORT_SHA_LEN } from '../format/sha';
import type { Metrics } from './geometry';

/** The graph table's columns, in their default order (columnOrder.ts): Branch/Tag · Graph · Pipeline status (an icon, `PIPELINE_W`, never resized) · Message · Author · Date · SHA.
 * Every column has a drag handle on its RIGHT edge; the last one's is the table's end. */
export type ResizableColumn = 'labels' | 'graph' | 'message' | 'author' | 'date' | 'sha';
/** The columns with a stored preference (Message flexes: it takes what is left over). */
export type PrefColumn = 'labels' | 'graph' | 'author' | 'date' | 'sha';

/** The SHA cell's monospace glyph (13 px ui-monospace, 1ch, measured in Chromium and WebKit) and
 * its 6 + 6 px padding (fixed at every density, graph.css): SHA ranges from the app-wide
 * SHORT_SHA_LEN hex characters to the whole id. The cell shows whole characters only
 * (graph.css), so a wider column reveals more of the hash. */
const SHA_CH = 7.83;
const SHA_PAD = 12;
/** Room over the minimum's exact fit (6 × 7.83 + 12 leaves ~0.02 px): a slightly wider `ch`
 * under another browser, another font or a zoom level still shows all SHORT_SHA_LEN characters. */
const SHA_SLACK = 1;
/** Minimum widths, CSS px (Task 15). Message's minimum is where the smart fit starts squeezing
 * Author and Date. */
export const COLUMN_MIN = { labels: 80, graph: 48, author: 60, date: 90, message: 160, sha: Math.ceil(SHORT_SHA_LEN * SHA_CH + SHA_PAD) + SHA_SLACK } as const;
/** SHA's default width, its minimum: exactly SHORT_SHA_LEN characters, like everywhere else;
 * and its maximum: a whole id of the repository's (`shaLengthOf`; SHA_MAX, a SHA-1 one's). */
export const SHA_W = COLUMN_MIN.sha;
export const shaMax = (idLength: number) => Math.ceil(idLength * SHA_CH + SHA_PAD);
export const SHA_MAX = shaMax(40);
/** The widest Message, Author and Date can be dragged. Their handles aren't limited by the window
 * (Branch/Tag and Graph have columnMax): a table wider than the window scrolls horizontally. */
export const COLUMN_MAX = { message: 4000, author: 800, date: 800 } as const;

/** The Pipeline status column's width: its icon's. */
export const PIPELINE_W = 26;

/** The user's preferred widths. `graph: null` means "fit the lanes" (autoGraphWidth). */
export interface ColumnPrefs { labels: number; graph: number | null; author: number; date: number; sha: number;
  /** The Message width the user dragged it to; `null` = it fills the table (until dragged once).
   * A number is a hand-set width, honoured at any window width (allocateColumns). */
  message: number | null }
export const DEFAULT_COLUMN_PREFS: ColumnPrefs = { labels: 200, graph: null, author: 160, date: 170, sha: SHA_W, message: null };

export interface ColumnWidths { labels: number; graph: number; pipeline: number; message: number; author: number; date: number; sha: number; total: number }

/** The width every lane of the graph needs, node padding included. Below it the graph is cut off
 * (the overflow strip shows). */
export const lanesWidth = (maxLanes: number, m: Pick<Metrics, 'laneW' | 'padX'>) => maxLanes * m.laneW + 2 * m.padX;

/**
 * The graph column's width before the user resizes it, and its MAX width: every lane plus
 * padding, at least 64 px. Uncapped by the window, so no lane (and no commit on it) is ever
 * clipped at the default width; a table wider than the window scrolls horizontally. Narrowing
 * the column by hand can clip lanes (the overflow strip marks it; the collapse zone).
 */
export const autoGraphWidth = (maxLanes: number, m: Pick<Metrics, 'laneW' | 'padX'>) =>
  Math.max(64, lanesWidth(maxLanes, m));

const MIN_TOTAL = COLUMN_MIN.labels + COLUMN_MIN.graph + COLUMN_MIN.message + COLUMN_MIN.author + COLUMN_MIN.date + COLUMN_MIN.sha;

/** The widest Branch/Tag or Graph can be dragged in an `available`-px table: whatever is left
 * once every other column is at its minimum (never below the column's own minimum). */
export const columnMax = (col: 'labels' | 'graph', available: number) =>
  Math.max(COLUMN_MIN[col], available - (MIN_TOTAL - COLUMN_MIN[col]));

/** The columns that can be hidden, per repo (every one but Graph and Message). */
export type HideableColumn = 'labels' | 'pipeline' | 'author' | 'date' | 'sha';
export const HIDEABLE_COLUMNS: readonly HideableColumn[] = ['labels', 'author', 'date', 'pipeline', 'sha'];
const NONE_HIDDEN: ReadonlySet<HideableColumn> = new Set();
/** The columns of a repository without a forge: none hidden but Pipeline status. */
const NO_PIPELINES: ReadonlySet<HideableColumn> = new Set(['pipeline'] as const);

/** A column shrunk to its minimum shows an icon instead of its header text (and its
 * cells collapse: icon-only chips, the avatar only). SHA is a preference column: never collapsed. */
export function isCollapsed(col: 'labels' | 'graph' | 'message' | 'author' | 'date', width: number): boolean {
  return width <= COLUMN_MIN[col];
}

/**
 * Smart fit: turns preferred widths into the widths actually rendered for a table
 * `available` px wide. Pure, whole pixels in and out.
 * 1. Branch/Tag, Graph, Pipeline status and SHA always get their width (clamped to their minimums; SHA also to
 *    `shaWidest`).
 * 2. A hand-set Message (`prefs.message` a number) gets exactly that width, and Author and Date
 *    their preferences: nothing is squeezed. A wider window leaves empty space past the last
 *    column; a narrower one makes `total` exceed `available`, and the table scrolls.
 * 3. Otherwise Message fills: it takes whatever is left over, as long as that's at least its
 *    minimum; so widening the window only ever grows Message, and narrowing shrinks it first.
 * 4. Once a filling Message is at its minimum, Author and Date shrink toward their minimums, each
 *    in proportion to its room above its minimum (so both reach their minimums together).
 * 5. Below the sum of the minimums, `total` exceeds `available` and the table scrolls.
 * `hidden` columns get width 0, give their space to Message and have no room to give
 * when squeezing.
 */
export function allocateColumns(prefs: { labels: number; graph: number; author: number; date: number; sha?: number; message?: number | null }, available: number, hidden: ReadonlySet<HideableColumn> = NO_PIPELINES, shaWidest = SHA_MAX): ColumnWidths {
  const labels = hidden.has('labels') ? 0 : Math.max(COLUMN_MIN.labels, prefs.labels);
  const graph = Math.max(COLUMN_MIN.graph, prefs.graph);
  const pipeline = hidden.has('pipeline') ? 0 : PIPELINE_W;
  const sha = hidden.has('sha') ? 0 : Math.min(shaWidest, Math.max(COLUMN_MIN.sha, prefs.sha ?? SHA_W));
  const hideA = hidden.has('author');
  const hideD = hidden.has('date');
  let author = hideA ? 0 : Math.max(COLUMN_MIN.author, prefs.author);
  let date = hideD ? 0 : Math.max(COLUMN_MIN.date, prefs.date);
  if (prefs.message != null) {
    // The user's Message width (S.1): never shrunk to fit, and it squeezes no other column. Only
    // the empty space past the last column comes and goes with the window; then the table scrolls.
    const message = Math.max(COLUMN_MIN.message, prefs.message);
    return { labels, graph, pipeline, message, author, date, sha, total: labels + graph + pipeline + message + author + date + sha };
  }
  const leftover = available - (labels + graph + pipeline + author + date + sha);
  if (leftover >= COLUMN_MIN.message) {
    return { labels, graph, pipeline, message: leftover, author, date, sha, total: available };
  }
  const deficit = COLUMN_MIN.message - leftover;
  const roomA = hideA ? 0 : author - COLUMN_MIN.author;
  const roomD = hideD ? 0 : date - COLUMN_MIN.date;
  if (deficit >= roomA + roomD) {
    if (!hideA) author = COLUMN_MIN.author;
    if (!hideD) date = COLUMN_MIN.date;
  } else {
    const fromA = Math.round((deficit * roomA) / (roomA + roomD));
    author -= fromA;
    date -= deficit - fromA;
  }
  const message = COLUMN_MIN.message;
  return { labels, graph, pipeline, message, author, date, sha, total: labels + graph + pipeline + message + author + date + sha };
}

type PrefsPatch = Partial<Record<PrefColumn, number>> & { message?: number | null };

/**
 * The range a handle's column can be resized to from the rendered widths `w` (for aria-valuemin
 * and aria-valuemax): Branch/Tag and Graph up to columnMax (never below their current width, and
 * Graph never past `graphMax`); SHA up to `shaWidest`; Message, Author and Date up to COLUMN_MAX
 * however narrow the window (the table scrolls), never limited by what a neighbour can give.
 */
export function handleRange(col: ResizableColumn, w: ColumnWidths, available: number, graphMax = Infinity, shaWidest = SHA_MAX): { min: number; max: number } {
  if (col === 'labels') return { min: COLUMN_MIN.labels, max: Math.max(columnMax('labels', available), w.labels) };
  if (col === 'graph') return { min: COLUMN_MIN.graph, max: Math.min(Math.max(columnMax('graph', available), w.graph), Math.max(COLUMN_MIN.graph, graphMax)) };
  return { min: COLUMN_MIN[col], max: Math.max(w[col], col === 'sha' ? shaWidest : COLUMN_MAX[col]) };
}

/**
 * One resize gesture step (pure): the preference patch that moves `col`'s right-edge handle `dx`
 * px from where it was at gesture start (`start`, the rendered widths then). Positive `dx` is
 * rightward. Each edge resizes only the column on its left (W.1), between its minimum and
 * handleRange's max; past the window's width the table scrolls. `fill`: Message was filling (no
 * hand-set width) when the gesture started.
 * - Branch/Tag and Graph: a filling Message flexes against them (the smart fit: once Message is at
 *   its minimum Author and Date give way); a hand-set one keeps its width. A column already wider
 *   than columnMax (the window narrowed after it was widened) is never pulled back by a widening
 *   gesture.
 * - Message: becomes hand-set at the dragged width.
 * - Author, Date and SHA: a hand-set Message keeps its width, so the edge follows the pointer 1:1.
 *   A filling Message gives up its room above its minimum first (it keeps filling, so the growth
 *   comes out of it, as before); past that it is pinned at its minimum and the table grows. A
 *   narrowing gesture pins Message at its width, leaving empty space past the last column.
 * Author and Date are written at what is rendered, so a squeezed preference doesn't jump back
 * when the fit is recomputed (nor when the window widens again).
 */
export function resizeColumn(col: ResizableColumn, start: ColumnWidths, dx: number, available: number, graphMax = Infinity, fill = false, shaWidest = SHA_MAX): PrefsPatch {
  dx = Math.round(dx);
  const { min, max } = handleRange(col, start, available, graphMax, shaWidest);
  const width = Math.min(max, Math.max(min, start[col] + dx));
  if (col === 'labels' || col === 'graph') return { [col]: width };
  const keep = { author: start.author, date: start.date };
  if (col === 'message') return { ...keep, message: width };
  const grow = width - start[col];
  const message = !fill || grow < 0 ? start.message : grow <= start.message - COLUMN_MIN.message ? null : COLUMN_MIN.message;
  return { ...keep, message, [col]: width };
}

/**
 * THE persistence seam for column widths, keyed by repo (`repoId`: a stable per-repo key, the
 * repository's path today). The app points it at the per-repo settings (`RepoSettings.columns`,
 * app/columnsPersistence.ts); until then it's
 * session-only. `save` is called once per gesture that changed something (pointer up, key
 * press), never per pointer move.
 */
export interface ColumnPrefsPersistence { load(repoId: string): ColumnPrefs | null; save(repoId: string, prefs: ColumnPrefs): void }
export const columnPrefsPersistence: ColumnPrefsPersistence = { load: () => null, save: () => {} };

/**
 * THE persistence seam for the hidden columns (all except Graph and Message can be
 * hidden), keyed by repo like the widths. The app points it at the per-repo settings
 * (`RepoSettings.hiddenColumns`, app/columnsPersistence.ts); until then it's session-only. `save`
 * is called once per toggle. Unknown
 * names from storage are dropped on load.
 */
export interface HiddenColumnsPersistence { load(repoId: string): readonly string[] | null; save(repoId: string, hidden: readonly HideableColumn[]): void }
export const hiddenColumnsPersistence: HiddenColumnsPersistence = { load: () => null, save: () => {} };

const loadHidden = (repoId: string): ReadonlySet<HideableColumn> =>
  new Set((hiddenColumnsPersistence.load(repoId) ?? []).filter((c): c is HideableColumn => (HIDEABLE_COLUMNS as readonly string[]).includes(c)));

/** `prefs`: the preferences at gesture start, which every step's patch applies to. */
interface Gesture { col: ResizableColumn; start: ColumnWidths; prefs: ColumnPrefs; available: number; graphMax: number; shaWidest: number; changed: boolean }

interface ColumnPrefsState {
  repoId: string | null;
  prefs: ColumnPrefs;
  /** The repo's hidden columns. */
  hidden: ReadonlySet<HideableColumn>;
  /** Switches to `repoId`'s saved widths and hidden columns (or the defaults). */
  loadFor(repoId: string): void;
  /** Starts a resize gesture on `col` from the widths currently rendered in an `available`-px
   * table. `graphMax`: the widest the Graph column may get (every lane plus padding); `shaWidest`:
   * SHA (a whole id). */
  beginResize(col: ResizableColumn, start: ColumnWidths, available: number, graphMax?: number, shaWidest?: number): void;
  /**
   * Moves the gesture's handle `dx` px from its start (resizeColumn). Nothing is written until
   * the first step that actually changes a width, so a stray click, or a key press against a
   * wall, never makes squeezed Author/Date widths permanent.
   */
  resizeBy(dx: number): void;
  /** Ends the gesture: hands the prefs to the persistence seam if the gesture changed them. */
  endResize(): void;
  /** Sets a column's preferred width, clamped to its minimum and rounded to a whole pixel. */
  /** Double-click on a handle: that column back to its default (Graph: auto), persisted. */
  resetWidth(col: ResizableColumn): void;
  setWidth(col: PrefColumn, width: number): void;
  /** Hides a shown column or shows a hidden one, and hands the new set to its seam. */
  toggleHidden(col: HideableColumn): void;
  reset(): void;
}

// The gesture in progress. Not React state: nothing renders from it.
let gesture: Gesture | null = null;

export const useColumnPrefs = create<ColumnPrefsState>((set, get) => ({
  repoId: null,
  prefs: DEFAULT_COLUMN_PREFS,
  hidden: NONE_HIDDEN,
  loadFor: (repoId) => {
    // Re-mounting the same repo's view keeps the session's widths (the seam loads nothing yet).
    if (get().repoId === repoId) return;
    // Merged over the defaults: a stored set from before a column became resizable (SHA) still loads.
    set({ repoId, prefs: { ...DEFAULT_COLUMN_PREFS, ...columnPrefsPersistence.load(repoId) }, hidden: loadHidden(repoId) });
  },
  beginResize: (col, start, available, graphMax = Infinity, shaWidest = SHA_MAX) => {
    gesture = { col, start, prefs: get().prefs, available, graphMax, shaWidest, changed: false };
  },
  resizeBy: (dx) => {
    const g = gesture;
    if (!g) return;
    const patch = resizeColumn(g.col, g.start, dx, g.available, g.graphMax, g.prefs.message === null, g.shaWidest);
    // Every other width in the patch is the one rendered at gesture start: only the dragged one moves.
    if (patch[g.col] === g.start[g.col] && !g.changed) return;
    g.changed = true;
    set({ prefs: { ...g.prefs, ...patch } });
  },
  endResize: () => {
    const g = gesture;
    gesture = null;
    // A Graph gesture ending at its lanes' width stores "auto", so more lanes auto-fit again.
    if (g?.changed && g.col === 'graph') {
      const w = get().prefs.graph;
      if (w !== null && w >= g.graphMax) set((s) => ({ prefs: { ...s.prefs, graph: null } }));
    }
    const { repoId, prefs } = get();
    if (g?.changed && repoId !== null) columnPrefsPersistence.save(repoId, prefs);
  },
  resetWidth: (col) => {
    // Message's default is no hand-set width: it fills the table again.
    const patch: Partial<ColumnPrefs> = col === 'message' ? { message: null } : { [col]: DEFAULT_COLUMN_PREFS[col] };
    set((s) => ({ prefs: { ...s.prefs, ...patch } }));
    const { repoId, prefs } = get();
    if (repoId !== null) columnPrefsPersistence.save(repoId, prefs);
  },
  setWidth: (col, width) => set((s) => ({ prefs: { ...s.prefs, [col]: Math.min(col === 'sha' ? SHA_MAX : Infinity, Math.max(COLUMN_MIN[col], Math.round(width))) } })),
  toggleHidden: (col) => {
    const next = new Set(get().hidden);
    if (!next.delete(col)) next.add(col);
    set({ hidden: next });
    const { repoId } = get();
    // In the canonical column order, whatever order they were toggled in.
    if (repoId !== null) hiddenColumnsPersistence.save(repoId, HIDEABLE_COLUMNS.filter((c) => next.has(c)));
  },
  reset: () => {
    gesture = null;
    set({ repoId: null, prefs: DEFAULT_COLUMN_PREFS, hidden: NONE_HIDDEN });
  },
}));
