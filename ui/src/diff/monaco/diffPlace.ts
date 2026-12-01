import type * as MonacoNs from 'monaco-editor/editor/editor.api';
import type { EditorDiffPrefs } from '../diffPrefs';
import { diffEditorOptions, EDITOR_SCROLLBAR } from '../options';
import { captureAnchor, restoreAnchor, revealRange } from './scrollAnchor';
import { openTop, revealTop, stepTarget, type ChangeBox } from '../changeNav';
import { monaco } from './setup';
import { FileHost } from './fileHost';
import { editorSettings, SCROLL_IMMEDIATE, type Hold } from './hostBase';
import type { DiffLine } from './hostTypes';

/** The height of a hunk's header row. */
export const HUNK_ZONE_PX = 24;
/** Monaco's own zones take its default ordinal (10000): a header row comes after them. */
const HUNK_ZONE_ORDINAL = 10001;

/** Lines of context above a change taller than the view when it's revealed (as Hunk mode's). */
export const REVEAL_CONTEXT_LINES = 3;
/** How long a prefs change keeps its anchor for relayouts that land later (word wrap's line
 * breaks), counted from the change or, when it recomputes the diff (Ignore whitespace), from the
 * recompute's result. */
export const ANCHOR_HOLD_MS = 2000;
/** The longest a recompute is waited for before the place is let go anyway. */
const ANCHOR_RECOMPUTE_MAX_MS = 15_000;

type LineChange = MonacoNs.editor.ILineChange;

/** Each change's extent in the diff's scroll space, from whichever sides have its lines. Both
 * editors share that space: in Inline and Hunk the original editor is the old-line-number strip,
 * its deleted lines level with the modified side's zone for them (see `scrollAnchor.ts`). */
function changeBoxes(ed: MonacoNs.editor.IStandaloneDiffEditor, changes: LineChange[]): ChangeBox[] {
  const o = ed.getOriginalEditor();
  const m = ed.getModifiedEditor();
  return changes.map((c) => {
    const tops: number[] = [];
    const bottoms: number[] = [];
    if (c.originalEndLineNumber > 0) {
      tops.push(o.getTopForLineNumber(c.originalStartLineNumber));
      bottoms.push(o.getBottomForLineNumber(c.originalEndLineNumber));
    }
    if (c.modifiedEndLineNumber > 0) {
      tops.push(m.getTopForLineNumber(c.modifiedStartLineNumber));
      bottoms.push(m.getBottomForLineNumber(c.modifiedEndLineNumber));
    }
    return { top: Math.min(...tops), bottom: Math.max(...bottoms) };
  });
}
/** The modified line a change's cursor goes to. A pure deletion reports the line above it; its
 * removed lines show below that line. */
const changeLine = (c: LineChange) => (c.modifiedEndLineNumber === 0 ? c.modifiedStartLineNumber + 1 : c.modifiedStartLineNumber);

/** Where the diff is: the open's first change (or the line asked for), Next/Previous change, and
 * the place a prefs change holds through the relayouts after it; with Hunk mode's header rows,
 * which a prefs change lays out again. */
export abstract class DiffPlace extends FileHost {
  /** A new diff opens at its first change (`openTop`: centred, or at the top when it shows there
   * whole), in every mode, with the cursor on it. Once per `showDiff`, never on a prefs change, so
   * it doesn't fight the user's own scrolling. The place is held like a prefs change's: what lays
   * out later (word wrap's line breaks, view zones, Hunk's collapsed regions, the editor's own
   * size) would move the change, so it's revealed again until the user takes over. */
  protected openAtFirstChange(ed: MonacoNs.editor.IStandaloneDiffEditor): void {
    const first = ed.getLineChanges()?.[0];
    if (!first) return;
    ed.getModifiedEditor().setPosition({ lineNumber: this.clampLine(changeLine(first)), column: 1 });
    this.revealChange(ed, 0, true);
    this.anchor = 'first';
    this.holdFor(ANCHOR_HOLD_MS);
  }

  /** As `openAtFirstChange`, for a line asked for (a note's `file:line`): centred, with the cursor
   * on it in its side, and held through late relayouts as a prefs change's line is. A range
   * (`file:start-end`) is selected, the cursor on its first line, and centred (`revealRange`). */
  protected openAtLine(ed: MonacoNs.editor.IStandaloneDiffEditor, at: DiffLine): void {
    const side = at.side === 'original' ? ed.getOriginalEditor() : ed.getModifiedEditor();
    const model = side.getModel();
    const clamp = (n: number) => Math.max(1, Math.min(n, model?.getLineCount() ?? n));
    const line = clamp(at.line);
    const end = clamp(at.end ?? line);
    if (end > line && model) {
      side.setSelection({ selectionStartLineNumber: end, selectionStartColumn: model.getLineMaxColumn(end), positionLineNumber: line, positionColumn: 1 });
      this.anchor = { side: at.side, line, end };
    } else {
      side.setPosition({ lineNumber: line, column: 1 });
      this.anchor = { side: at.side, line, fraction: 0.5 };
    }
    this.restore(ed, this.anchor);
    this.holdFor(ANCHOR_HOLD_MS);
  }

  /** Scrolls change `index` into place: `openTop` for the open, else `revealTop` (centred).
   * False when there's no such change. */
  private revealChange(ed: MonacoNs.editor.IStandaloneDiffEditor, index: number, open: boolean): boolean {
    const box = changeBoxes(ed, ed.getLineChanges() ?? [])[index];
    if (!box) return false;
    const m = ed.getModifiedEditor();
    const height = m.getLayoutInfo().height;
    const margin = REVEAL_CONTEXT_LINES * m.getOption(monaco.editor.EditorOption.lineHeight);
    this.restoring = true;
    try {
      m.setScrollTop(open ? openTop(box, height, margin) : revealTop(box, height, margin), SCROLL_IMMEDIATE);
    } finally {
      this.restoring = false;
    }
    this.revealed = { index, top: m.getScrollTop() };
    return true;
  }

  /** The change the view is still on, where a reveal left it; null once it's moved. */
  private revealedChange(): number | null {
    const m = this.diff?.getModifiedEditor();
    return m && this.revealed && Math.abs(m.getScrollTop() - this.revealed.top) <= 1 ? this.revealed.index : null;
  }

  private clampLine(line: number): number {
    return Math.max(1, Math.min(line, this.diff?.getModifiedEditor().getModel()?.getLineCount() ?? line));
  }

  setDiffPrefs(prefs: EditorDiffPrefs): void {
    const ed = this.diff;
    const recomputes = prefs.ignoreWhitespace !== this.prefs.ignoreWhitespace;
    // An anchor still held (a relayout or recompute not in yet) is the truer place than the
    // scroll now, whatever Monaco scrolled meanwhile. The open's first change only while the view
    // is still on it: a move we saw no input for is the user's too.
    const held = this.anchor === 'first' && this.revealedChange() === null ? null : this.anchor;
    const anchor = ed && this.shownPair ? (held ?? captureAnchor(ed, this.prefs.mode)) : null;
    this.applyDiffPrefs(prefs);
    // The view keeps a line now, not a change (and a recompute renumbers them): the steps go by
    // the centre line again, even where the scroll happens to be the same. The open's first
    // change is revealed again (`restore`).
    this.revealed = null;
    if (!ed || !anchor) return;
    this.anchor = anchor;
    this.restore(ed, anchor);
    if (recomputes) this.pendingDiffs++;
    this.holdFor(this.pendingDiffs > 0 ? ANCHOR_RECOMPUTE_MAX_MS : ANCHOR_HOLD_MS);
  }

  /** Scrolls back to `at`. */
  private restore(ed: MonacoNs.editor.IStandaloneDiffEditor, at: Hold): void {
    if (at === 'first') {
      this.revealChange(ed, 0, true);
      return;
    }
    this.restoring = true;
    try {
      if (typeof at === 'object' && 'end' in at) revealRange(ed, at, REVEAL_CONTEXT_LINES * ed.getModifiedEditor().getOption(monaco.editor.EditorOption.lineHeight));
      else restoreAnchor(ed, at);
    } finally {
      this.restoring = false;
    }
  }

  protected holdFor(ms: number): void {
    clearTimeout(this.anchorTimer);
    this.anchorTimer = setTimeout(() => this.dropAnchor(), ms);
  }

  /**
   * A relayout, or Monaco moving the view, while a place is held: re-anchor once it's over.
   * Monaco relayouts view zones inside a StableEditorScrollState capture/restore
   * (DiffEditorWidget's applyViewZones) and fires onDidContentSizeChange from inside it, so a
   * scroll right away would be undone by that restore. Hidden areas (Hunk) and line breaks (word
   * wrap) recover the viewport start inside a view-event collector, and their events come after
   * that scroll. So the re-anchor runs in a microtask, after Monaco's own restore, whatever the
   * order. Only input lets the place go (see `attachDiff`).
   */
  protected onRelayout(): void {
    if (!this.anchor || this.reanchorQueued) return;
    this.reanchorQueued = true;
    queueMicrotask(() => {
      this.reanchorQueued = false;
      if (this.anchor && this.diff) this.restore(this.diff, this.anchor);
    });
  }

  protected applyDiffPrefs(prefs: EditorDiffPrefs): void {
    const modeChanged = prefs.mode !== this.prefs.mode;
    this.prefs = prefs;
    // Editing stays as the view set it: a prefs change, or a save's reload, never makes the
    // working copy read-only under the user's typing.
    this.diff?.updateOptions({ ...diffEditorOptions(prefs, this.menu === null, editorSettings()), readOnly: this.diffEl.dataset.editable !== 'true' });
    if (modeChanged && this.shownPair) {
      this.layHunkZones();
      this.review?.shown(this.diffPath, prefs.mode);
    }
  }

  /** Removes the hunk header rows. */
  protected clearHunkZones(): void {
    const ids = this.zoneIds;
    this.zoneIds = [];
    this.zoneNodes = [];
    if (ids.length) this.diff?.getModifiedEditor().changeViewZones((acc) => { for (const id of ids) acc.removeZone(id); });
  }

  /** Lays out the shown diff's hunk header rows: in Hunk mode only; Inline and
   * Split keep their lines together, with the gutter's line buttons instead. Each row is right
   * above its hunk's first line: after Monaco's own zones there (the "N hidden lines" bar). */
  protected layHunkZones(): void {
    this.clearHunkZones();
    const ed = this.diff;
    const hz = this.hunkZones;
    if (!ed || !hz) return;
    const nodes: HTMLElement[] = [];
    if (this.prefs.mode === 'hunk' && hz.zones.length) {
      const mod = ed.getModifiedEditor();
      // A zone is as wide as the widest line; a row spans the editor's view, its buttons at the end.
      this.zoneWidthSub ??= mod.onDidLayoutChange(() => this.sizeHunkZones());
      mod.changeViewZones((acc) => {
        for (const z of hz.zones) {
          // Monaco sets the zone's own `display`: the row is a box inside it.
          const domNode = document.createElement('div');
          domNode.className = 'hunk-zone';
          const row = domNode.appendChild(document.createElement('div'));
          row.className = 'hunk-row';
          nodes.push(row);
          this.zoneIds.push(acc.addZone({ afterLineNumber: z.after, heightInPx: HUNK_ZONE_PX, domNode, ordinal: HUNK_ZONE_ORDINAL }));
        }
      });
      this.zoneNodes = nodes;
      this.sizeHunkZones();
    }
    hz.req.placed(nodes);
  }

  private sizeHunkZones(): void {
    const info = this.diff?.getModifiedEditor().getLayoutInfo();
    if (!info) return;
    // Clear of the vertical scrollbar, which Monaco lays over the content's right edge.
    const width = `${Math.max(0, info.contentWidth - Math.max(info.verticalScrollbarWidth, EDITOR_SCROLLBAR.verticalScrollbarSize) - 4)}px`;
    for (const n of this.zoneNodes) if (n.parentElement) n.parentElement.style.minWidth = width;
  }

  protected dropAnchor(): void {
    this.anchor = null;
    this.pendingDiffs = 0;
    clearTimeout(this.anchorTimer);
  }

  goToChange(direction: 'next' | 'previous'): void {
    if (this.hex?.isShown()) return this.hex.goToChange(direction);
    // The user's own move (F7, Next/Previous change): a kept place mustn't pull the view back.
    this.dropAnchor();
    const ed = this.diff;
    if (!ed) return;
    const changes = ed.getLineChanges() ?? [];
    const m = ed.getModifiedEditor();
    const view = { top: m.getScrollTop(), height: m.getLayoutInfo().height };
    const i = stepTarget(changeBoxes(ed, changes), view, direction, this.revealedChange());
    if (i === null) return;
    m.setPosition({ lineNumber: this.clampLine(changeLine(changes[i]!)), column: 1 });
    this.revealChange(ed, i, false);
  }

  diffCursor(): { side: 'original' | 'modified'; line: number } | null {
    const ed = this.diff;
    if (!ed || !this.diffEl.parentElement) return null;
    // As `openFind`: the side holding the keyboard, else the new one (where Next/Previous change
    // puts the cursor).
    const side = ed.getOriginalEditor().hasTextFocus() ? 'original' : 'modified';
    const pos = (side === 'original' ? ed.getOriginalEditor() : ed.getModifiedEditor()).getPosition();
    return pos ? { side, line: pos.lineNumber } : null;
  }
}
