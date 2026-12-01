import type * as MonacoNs from 'monaco-editor/editor/editor.api';
import { DEFAULT_DIFF_PREFS, type EditorDiffPrefs } from '../diffPrefs';
import { zoneAfter } from './deletedCopy';
import { PairCache, type ModelPair } from './modelCache';
import type { HexPanes } from './hexPanes';
import type { FileMarginStrip } from './fileMargin';
import { deletedLineAt, type LineGutter } from './lineGutter';
import type { ScrollAnchor } from './scrollAnchor';
import type { ReviewGutter } from './reviewGutter';
import type { ReviewZones, ReviewZoneSpec } from './reviewZones';
import { monaco } from './setup';
import { useAppState } from '../../app/state';
import type { DiffContent, DiffLine, EditorContextMenuEvent, FileContent, HunkZone, HunkZoneRequest } from './hostTypes';

type Side = EditorContextMenuEvent['side'];

/** Recently shown diffs' models kept (`PairCache`): this many pairs, this many characters. A
 * 30,000-line lock file's pair is ~2.8 M. */
const CACHED_PAIRS = 4;
const CACHED_CHARS = 6_000_000;
/** Monaco's `ScrollType.Immediate`: no smooth scrolling. */
export const SCROLL_IMMEDIATE = 1;
/** A held place: a line at the viewport centre (a prefs change), the first change (an open), or
 * a note's lines (an open at a range, `revealRange`). */
export type Hold = ScrollAnchor | 'first' | Required<DiffLine>;

export type Pair = ModelPair<MonacoNs.editor.ITextModel>;

/** The editor settings now (Settings › Diffs and editors). */
export const editorSettings = () => useAppState.getState().settings;

/** Hides (or shows) an editor's element. `opacity` does the hiding: Monaco's diff editor
 * sets `visibility: visible` on its two inner editors, which wins over a `visibility: hidden`
 * inherited from here, so that alone left the held diff painted. `visibility` stays too: it keeps
 * the element itself out of hit-testing and the accessibility tree.
 *
 * Hidden, it's inert as well (`inert`, and `pointer-events: none` for good measure): the inner
 * editors' forced `visibility: visible` would otherwise keep them clickable and focusable. Focus
 * inside it goes to the focus zone around it (the diff panel) first, rather than to `<body>`. */
export function setHidden(el: HTMLElement, hidden: boolean): void {
  if (hidden && el.contains(document.activeElement)) {
    const zone = el.parentElement?.closest<HTMLElement>('[data-focus-zone]');
    if (zone) zone.focus({ preventScroll: true });
    else (document.activeElement as HTMLElement | null)?.blur();
  }
  el.style.visibility = hidden ? 'hidden' : '';
  el.style.opacity = hidden ? '0' : '';
  el.style.pointerEvents = hidden ? 'none' : '';
  el.toggleAttribute('inert', hidden);
}

/** The host's state, and what every part of it uses: the boxes the editors are laid out in, and
 * the context menu. The host is one object, its parts in a chain of classes (`FileHost`,
 * `DiffPlace`, `Host`), each in its own file; every field is here, in one place. */
export abstract class HostBase {
  protected readonly diffEl = document.createElement('div');
  protected readonly fileEl = document.createElement('div');
  protected diff: MonacoNs.editor.IStandaloneDiffEditor | null = null;
  protected file: MonacoNs.editor.IStandaloneCodeEditor | null = null;
  /** The models on screen, and what they were made for. */
  protected shownPair: Pair | null = null;
  /** Recently shown pairs, kept for a show of the same texts again. */
  protected readonly cache = new PairCache<MonacoNs.editor.ITextModel>(CACHED_PAIRS, CACHED_CHARS);
  protected diffView: MonacoNs.editor.IDiffEditorViewModel | null = null;
  /** The view model last made, while its diff computes (`abandonCompute`). */
  protected computing: { view: MonacoNs.editor.IDiffEditorViewModel; started: number; done: boolean } | null = null;
  protected releaseTimer: ReturnType<typeof setTimeout> | undefined;
  /** The place a prefs change keeps while its relayouts may still land (a recompute, word wrap's
   * line breaks), until the user takes over by input. Scroll positions can't tell: Monaco moves
   * the view itself while it relayouts (recovering its viewport start, restoring its scroll
   * state), and reports that before or after the relayout's own events, depending on the path. */
  protected anchor: Hold | null = null;
  /** The change a reveal (the open's, a step's) put the view on, and the scroll it left: the next
   * step goes on from that change while the view is still there (`stepTarget`'s `current`). */
  protected revealed: { index: number; top: number } | null = null;
  protected anchorTimer: ReturnType<typeof setTimeout> | undefined;
  /** Recomputes (Ignore whitespace) that prefs changes asked for and whose results aren't in: the
   * place is held until the last one is. Monaco computes each to the end (a later one doesn't
   * cancel an earlier one), and each result fires onDidUpdateDiff. */
  protected pendingDiffs = 0;
  /** A re-anchor is queued for after the current relayout (see `onRelayout`). */
  protected reanchorQueued = false;
  /** Our own re-anchor is scrolling: its scroll events aren't a relayout to follow. */
  protected restoring = false;
  protected fileModel: MonacoNs.editor.ITextModel | null = null;
  /** What each editor has on screen (null: nothing yet). */
  protected diffShown: DiffContent | null = null;
  protected fileShown: FileContent | null = null;
  // The latest diff prefs and File View wrap, whoever set them last: a show call adopts its own
  // at call time, and a later set* call during its grammar load still wins.
  protected prefs: EditorDiffPrefs = DEFAULT_DIFF_PREFS;
  protected fileWrap = DEFAULT_DIFF_PREFS.wordWrap;
  protected computedCount = 0;
  protected menu: ((e: EditorContextMenuEvent) => void) | null = null;
  protected margin: FileMarginStrip | null = null;
  protected diffPath = '';
  protected diffIdentity: string | undefined;
  protected fileIdentity: string | undefined;
  protected filePathShown: string | undefined;
  protected filePath = '';
  protected diffSeq = 0;
  protected fileSeq = 0;
  protected readonly ro = new ResizeObserver(() => this.layout());
  /** The boxes the editors were last attached to (and are observed in), until detached. */
  protected diffBox: HTMLElement | null = null;
  protected fileBox: HTMLElement | null = null;
  protected keptTimer: ReturnType<typeof setTimeout> | undefined;
  protected modEdit: { dispose(): void } | null = null;
  /** The shown diff's hunk header rows: what it asked for, and the view zones laid out now. */
  protected hunkZones: { req: HunkZoneRequest; zones: HunkZone[] } | null = null;
  protected zoneIds: string[] = [];
  protected zoneNodes: HTMLElement[] = [];
  protected zoneWidthSub: { dispose(): void } | null = null;
  protected gutter: LineGutter | null = null;
  /** Review mode's cards (once a view asks), the spec asked for (kept for an editor not created
   * yet), and its gutter. */
  protected review: ReviewZones | null = null;
  protected reviewSpec: ReviewZoneSpec | null = null;
  protected reviewGutter: ReviewGutter | null = null;
  protected selSubs: { dispose(): void }[] = [];
  protected fileEditSub: { dispose(): void } | null = null;
  /** The hex view on screen, if any (`hexView`). */
  protected hex: HexPanes | null = null;
  /** A save's place, and the text each editor held then (the text its reload brings back). */
  protected keptView: { diffPath: string; diff: MonacoNs.editor.IDiffEditorViewState | null; diffText: string | null; filePath: string; file: MonacoNs.editor.ICodeEditorViewState | null; fileText: string | null } | null = null;

  layout(): void {
    const size = (el: HTMLElement) => ({ width: el.parentElement?.clientWidth ?? 0, height: el.parentElement?.clientHeight ?? 0 });
    const shown = (d: { width: number; height: number }) => d.width > 0 && d.height > 0;
    const diff = size(this.diffEl);
    const file = size(this.fileEl);
    if (this.diff && this.diffEl.parentElement && shown(diff)) this.diff.layout(diff);
    if (this.file && this.fileEl.parentElement && shown(file)) this.file.layout(file);
  }

  /** Builds and shows the menu for `ed`/`side` at `(x, y)`, from the current selection (or the
   * cursor, keyboard-triggered). Shared by the mouse and keyboard paths. A no-op while no
   * handler is set: with `contextmenu: false` (`setContextMenuHandler`),
   * Monaco's own `editor.action.showContextMenu` is inert too (it checks the same option), so
   * there is nothing to fall back to either way. */
  private openMenuAt(ed: MonacoNs.editor.IStandaloneCodeEditor, side: Side, line: number, x: number, y: number, deletedLine?: number): void {
    if (!this.menu) return;
    const sel = ed.getSelection();
    const hasSelection = !!sel && !sel.isEmpty();
    this.menu({
      path: side === 'file' ? this.filePath : this.diffPath,
      side,
      line,
      selection: hasSelection ? { startLine: sel.startLineNumber, endLine: sel.endLineNumber } : null,
      selectionText: hasSelection ? (ed.getModel()?.getValueInRange(sel) ?? '') : '',
      x,
      y,
      ...(deletedLine === undefined ? {} : { deletedLine }),
    });
  }

  /** Shift+F10 / the ContextMenu key: `onContextMenu` is mouse-only, so a
   * keyboard invocation never reaches it. Opens at the cursor's screen position
   * (`getScrolledVisiblePosition`, relative to the editor; the editor's own box origin makes it
   * a page position), just below the line, like a real context menu would. */
  private openMenuAtCursor(ed: MonacoNs.editor.IStandaloneCodeEditor, side: Side): void {
    const pos = ed.getPosition();
    if (!pos) return;
    const rect = ed.getDomNode()?.getBoundingClientRect();
    const visible = ed.getScrolledVisiblePosition(pos);
    const x = (rect?.left ?? 0) + (visible?.left ?? 0);
    const y = (rect?.top ?? 0) + (visible?.top ?? 0) + (visible?.height ?? 0);
    this.openMenuAt(ed, side, pos.lineNumber, x, y);
  }

  protected wireMenu(ed: MonacoNs.editor.IStandaloneCodeEditor, side: Side): void {
    ed.onContextMenu((e) => {
      if (!this.menu) return;
      // With `contextmenu: false` Monaco no longer suppresses the webview's native menu.
      e.event.preventDefault();
      const t = e.target;
      const zone = side === 'modified' && this.diff && (t.type === monaco.editor.MouseTargetType.CONTENT_VIEW_ZONE || t.type === monaco.editor.MouseTargetType.GUTTER_VIEW_ZONE)
        ? deletedLineAt(this.diff, ed, t.detail.viewZoneId, zoneAfter(t.detail), e.event.posy)
        : null;
      this.openMenuAt(ed, side, t.position?.lineNumber ?? ed.getSelection()?.startLineNumber ?? 1, e.event.posx, e.event.posy, zone?.line);
    });
    const fromKeyboard = () => this.openMenuAtCursor(ed, side);
    ed.addCommand(monaco.KeyMod.Shift | monaco.KeyCode.F10, fromKeyboard);
    ed.addCommand(monaco.KeyCode.ContextMenu, fromKeyboard);
  }
}
