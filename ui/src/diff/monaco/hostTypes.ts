import type * as MonacoNs from 'monaco-editor/editor/editor.api';
import type { EditorDiffPrefs } from '../diffPrefs';
import type { FileMargin } from './fileMargin';
import type { HexView } from './hexPanes';
import type { LineGutterSpec } from './lineGutter';
import type { ReviewGutterSpec } from './reviewGutter';
import type { ReviewZoneSpec } from './reviewZones';

/** A line to open a diff at (a diff note's `file:line`): on the new side (`modified`) or the old;
 * with `end`, the lines `line` to `end` (a multi-line note's `file:start-end`). */
export interface DiffLine { side: 'original' | 'modified'; line: number; end?: number }
export interface DiffShowRequest {
  /** The target's key (repo/worktree and path): what `modifiedText` checks. */
  identity?: string; path: string; original: string; modified: string; language: string; prefs: EditorDiffPrefs; hunkZones?: HunkZoneRequest;
  /** Opens at this line, centred with the cursor on it, instead of at the first change. */
  line?: DiffLine;
  /** The file list's added + deleted lines (numstat), for the diff's algorithm (`diffAlgorithmFor`);
   * estimated from the texts when absent. */
  changedLines?: number;
}
/** Lines of one side of the diff (`start` to `end`, 1-based). */
export interface DiffLines { side: 'original' | 'modified'; start: number; end: number }
/** A hunk's header row: after modified line `after` (0: above line 1). */
export interface HunkZone { after: number }
/** A WIP diff's hunk header rows, shown with the diff (Hunk mode only): `zones` is waited for with
 * the diff's own computation, so the rows are laid out in the frame the diff appears in and
 * nothing moves when they fill. `placed` gets the rows' DOM nodes (`[]` outside Hunk mode) each
 * time they're laid out: this show, and a mode change after it. */
export interface HunkZoneRequest { zones: Promise<HunkZone[]>; placed(nodes: HTMLElement[]): void }
export interface FileShowRequest { identity?: string; path: string; text: string; language: string; wordWrap: boolean }
/** What an editor holds, to tell whether a re-attached one still shows the right content. */
export type DiffContent = Pick<DiffShowRequest, 'path' | 'original' | 'modified'>;
export type FileContent = Pick<FileShowRequest, 'path' | 'text'>;
export interface EditorContextMenuEvent {
  path: string;
  side: 'original' | 'modified' | 'file';
  line: number;
  selection: { startLine: number; endLine: number } | null;
  /** The selected text, `''` when `selection` is null (the Monaco `Copy` row). */
  selectionText: string;
  /** Inline and Hunk mode: the old-side line of the deleted-lines zone the click was on. */
  deletedLine?: number;
  x: number;
  y: number;
}

export interface MonacoHost {
  /** `next`: the diff the attaching view will show. The one editor is shared, so it may still
   * hold another view's diff (the panel closed, then another commit's file opened); it's
   * hidden until `showDiff` puts `next` on screen, so that one is never presented for a frame.
   * A show still in flight is the previous view's: dropped, so it can't land (and un-hide the
   * editor) under the attaching view before that view's own `showDiff`. */
  attachDiff(el: HTMLElement, next?: DiffContent): void;
  detachDiff(el: HTMLElement): void;
  /** The view showing the diff in `el` went away, hidden or unmounted (a closed panel, another
   * tab): a show still in flight is dropped, and after `RELEASE_AFTER_MS` (at once for a large
   * diff) the editor lets its models go, a small pair kept for a show of it again. Never an edited
   * working copy's: its unsaved edits and undo history stay. An attach or a show calls it off. */
  leaveDiff(el: HTMLElement): void;
  /** A kept (hidden, then shown again) panel's view: true when the diff editor is still in
   * `el`, so it needn't attach again. It hides a diff other than `next` until `showDiff` puts
   * `next` on screen, as `attachDiff` does. False (nothing done) when it's elsewhere. */
  keepDiff(el: HTMLElement, next: DiffContent): boolean;
  /** Resolves once the diff is on screen. Monaco computes it off-screen first, so the previous
   * diff stays until the new one swaps in whole: decorations, Hunk mode's collapsed regions and
   * its first change centred, with the cursor on it (at the top instead when it shows there whole),
   * or `line` centred when asked for. That place is held through late relayouts until the user takes over, as `setDiffPrefs`'s.
   * A newer call makes an older one a no-op.
   * `attachDiff` must have run first: before that there's no diff editor, and it resolves
   * without showing anything. */
  showDiff(req: DiffShowRequest): Promise<void>;
  /** The user's mode and toggles, applied to the shown diff. The line at the viewport centre
   * stays there (the top or bottom, when scrolled to one), including after a recompute
   * (Ignore whitespace), until the user takes over (a pointer, the wheel, a key, Next/Previous
   * change) or another file shows. No jump to the first change: that's for a new file only. */
  setDiffPrefs(prefs: EditorDiffPrefs): void;
  /** Next: the first change starting below the viewport's centre line; Previous: the last one
   * ending above it (`stepTarget`), centred, with the cursor on it. Right after a step (or the
   * open), while the view is still where it was put, it goes on from that change. Wraps. */
  goToChange(direction: 'next' | 'previous'): void;
  /** `next`: as `attachDiff`'s, for File View. */
  attachFile(el: HTMLElement, next?: FileContent): void;
  detachFile(el: HTMLElement): void;
  /** As `keepDiff`, for File View. */
  keepFile(el: HTMLElement, next: FileContent): boolean;
  /** `attachFile` must have run first: before that there's no file editor, and it resolves
   * without showing anything. */
  showFile(req: FileShowRequest): Promise<void>;
  /** File View's word wrap, applied in place: the model (and so the scroll position) is kept. */
  setFileWordWrap(on: boolean): void;
  /** File View's margin strip (the blame gutter): `width` px reserved left of the
   * line numbers (at most `maxShare` of the editor), with a node laid over it; 0 removes it. `null` for 0, or before the file editor exists. */
  setFileMargin(width: number, maxShare?: number): FileMargin | null;
  /** Puts the keyboard in the attached editor: the diff's modified side, else the file editor.
   * A no-op while neither is attached. */
  focus(): void;
  /** Opens Monaco's find widget (Ctrl+F while a file is open) in the attached
   * editor: the diff's side holding the keyboard (else its modified side), else the file editor.
   * A no-op while neither is attached. */
  openFind(): void;
  /** A seam for the app's context menu, which replaces Monaco's. `null` restores Monaco's own menu. */
  setContextMenuHandler(handler: ((e: EditorContextMenuEvent) => void) | null): void;
  /** Lays the attached editors out in their boxes, except a hidden (0×0) one: a kept panel
   * closed with `display: none` keeps its layout for when it shows again. */
  layout(): void;
  /** Detaches an editor whose box has left the document without a detach: a kept panel
   *  unmounted while hidden, whose attach cleanup already ran (and kept the editor) when it
   * was hidden. The view calls it on unmount (`releaseDetachedEditors`); the next attach elsewhere
   * lets such a box go too. */
  releaseDetached(): void;
  /** The diff's modified side is the working-tree file: editable. Its host element
   * gets `data-editable="true"` (key routing: an editable Monaco keeps its own Ctrl+Z). */
  setModifiedEditable(on: boolean): void;
  /** The modified side's text as edited, or `null` with no diff shown. */
  modifiedText(identity?: string): string | null;
  /** Called on each user edit of the modified side (never for a `showDiff`); `null` removes it. */
  onModifiedEdit(cb: (() => void) | null): void;
  setFileEditable(on: boolean): void;
  fileText(identity?: string): string | null;
  onFileEdit(cb: (() => void) | null): void;
  /** The next `showDiff`/`showFile` of the same path restores today's cursor and scroll (a save's reload). */
  keepViewOnNextShow(): void;
  /** File View's scroll position; `null` with no file shown (a place's scroll). */
  fileScrollTop(): number | null;
  /** Scrolls File View to `top`, at once (Back/Forward). */
  setFileScrollTop(top: number): void;
  /** File View at lines `line`–`end` (a pasted `path:12-20`): selected, the cursor on the
   * first, centred. Clamped to the file. */
  revealFileLines(line: number, end: number): void;
  /** File View's cursor and scroll, to put back after the rendered Markdown view. */
  fileViewState(): MonacoNs.editor.ICodeEditorViewState | null;
  restoreFileViewState(state: MonacoNs.editor.ICodeEditorViewState | null): void;
  /** The gutter's per-line stage/unstage button (`LineGutter`); `null` removes it. */
  setLineGutter(spec: LineGutterSpec | null): void;
  /** Each selection in either editor (and again when it scrolls), as the lines it covers on that
   * side and where its last line is on screen; `null` when it's empty. `null` removes the listener. */
  onDiffSelection(cb: ((s: DiffSelection | null) => void) | null): void;
  /** The diff editor's cursor: its line, on the side holding the keyboard, else the new side
   * (where Next/Previous change puts it). `null` while no diff is attached. */
  diffCursor(): { side: 'original' | 'modified'; line: number } | null;
  /** Review mode's cards: a view zone under each item's line, its card in a
   * layer over the editor (`spec.placed` gets the cards' nodes). Laid with each show of
   * `spec.path` (before it renders), and again on a mode change or a recompute; `null` removes them. */
  setReviewZones(spec: ReviewZoneSpec | null): void;
  /** Review mode's "+" in the glyph margin, on the lines that take a comment; `null` removes it. */
  setReviewGutter(spec: ReviewGutterSpec | null): void;
  /** The selection's lines on the side holding the keyboard (else the new side), or the cursor's
   * line when nothing is selected. `null` while no diff is attached. */
  diffLines(): DiffLines | null;
  /** Lines `start` to `end` of a side, as shown (`null` with no diff shown). */
  diffLineText(side: 'original' | 'modified', start: number, end: number): string[] | null;
  /** Next: the first review card (thread or draft) starting below the view's centre; Previous:
   * the last one ending above it; centred. Wraps. Its key, or `null` with none. */
  goToReviewZone(direction: 'next' | 'previous'): string | null;
  /** A binary's hex view in `el`: editors of its own, hex | text per side,
   * until `dispose` (which the view calls when `el` goes). While it's on screen, Next/Previous
   * change, `focus` and `openFind` act on it, and the context menu is this host's. */
  hexView(el: HTMLElement): HexView;
}

/** A non-empty selection in the diff: the 1-based lines it covers on `side`, and
 * where its last line is on screen. */
export interface DiffSelection { side: 'original' | 'modified'; start: number; end: number; rect: { top: number; left: number; bottom: number } }

/** What the diff's editor is drawn with, as Monaco resolved it (e2e: `window.__gbEditor`). */
export interface EditorProbe { fontFamily: string; fontSize: number; lineHeight: number; fontLigatures: string; renderWhitespace: string; minimap: boolean; tabSize: number | null }
declare global {
  interface Window { __gbEditor?: () => EditorProbe | null }
}
