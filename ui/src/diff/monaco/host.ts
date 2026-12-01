import type * as MonacoNs from 'monaco-editor/editor/editor.api';
import { changedLineEstimate, diffAlgorithmFor, diffEditorOptions, editorDisplayOptions, editorFontFamily, editorSettingsChanged } from '../options';
import { enableDeletedLineCopy } from './deletedCopy';
import { installLazyDeletedZones } from './deletedZone';
import { installPairAlgorithms, restartEditorWorker, setPairAlgorithm } from './diffWork';
import { pairChars } from './modelCache';
import { keepOriginalWrap } from './originalWrap';
import { HexPanes, type HexView } from './hexPanes';
import { LineGutter, type LineGutterSpec } from './lineGutter';
import { overflowLayer } from './overflow';
import { ReviewGutter, type ReviewGutterSpec } from './reviewGutter';
import { ReviewZones, type ReviewZoneSpec } from './reviewZones';
import { followEditorSettings, loadEditorFont, monaco, openLinksInBrowser } from './setup';
import { useAppState } from '../../app/state';
import { bindEditorTheme } from '../../theme/editorThemes';
import { appEditorTheme, ensureLanguage, ensureTheme, setAppEditorTheme } from './shiki';
import { ANCHOR_HOLD_MS, DiffPlace, REVEAL_CONTEXT_LINES } from './diffPlace';
import { editorSettings, SCROLL_IMMEDIATE, setHidden, type Pair } from './hostBase';
import type { DiffContent, DiffLines, DiffSelection, DiffShowRequest, EditorContextMenuEvent, EditorProbe, HunkZone, MonacoHost } from './hostTypes';

export type { DiffContent, DiffLine, DiffLines, DiffSelection, DiffShowRequest, EditorContextMenuEvent, EditorProbe, FileContent, FileShowRequest, HunkZone, HunkZoneRequest, MonacoHost } from './hostTypes';
export type { LineGutterSpec };
export type { FileMargin } from './fileMargin';
export type { ReviewZoneItem, ReviewZoneSpec } from './reviewZones';
export type { ReviewGutterSpec } from './reviewGutter';
export type { HexShowRequest, HexView } from './hexPanes';
export { HUNK_ZONE_PX, REVEAL_CONTEXT_LINES } from './diffPlace';

/** How long a diff may take to compute before it's shown anyway (without its decorations). */
const DIFF_BACKSTOP_MS = 5000;
/** A diff no longer wanted that has computed this long is cut short (`restartEditorWorker`), so
 * the next one doesn't wait for it in the one worker. A quicker one is let finish: a new worker
 * costs more than what's left of it. */
const RESTART_AFTER_MS = 200;
/** A diff whose view has left (`leaveDiff`) lets its models go after this long (a reopen within
 * it costs nothing), or at once above `RELEASE_AT_ONCE_CHARS`; the pairs kept then shrink to
 * `IDLE_CACHED_CHARS`. A closed 50,000-line diff (3.7 M characters) held ~3 MB of the editor
 * worker's heap and ~2 MB of the page's until another diff showed. */
const RELEASE_AFTER_MS = 10_000;
const RELEASE_AT_ONCE_CHARS = 1_000_000;
const IDLE_CACHED_CHARS = 1_000_000;
/** How long a save's kept cursor and scroll wait for the reload's show. */
const KEPT_VIEW_MS = 5000;
/** At most this long waiting for the editor font before the first editor is made. */
const FONT_BACKSTOP_MS = 1000;

/** A modified model as made: no edit to undo or redo (an original one is read-only). Only such a
 * pair is kept for later: an edited one's text and undo history are the working copy's. */
const unedited = (m: MonacoNs.editor.ITextModel) => !m.canUndo() && !m.canRedo();

/**
 * Puts both sides of a diff whose models were just swapped back in step with Monaco's scroll
 * sync. A new model gives each editor a new view at the top without a scroll event, while the
 * sync (DiffEditorViewZones) follows each side's scroll top through a value cached from the last
 * event: still the previous diff's. A reveal to that same scroll top (the same file opened again,
 * its first change where it was) then isn't a change to it, so the original side stays at the top
 * while the modified one is at the change. Scrolling away and back fires the events that bring
 * the cache to the real top first.
 */
function resyncScroll(ed: MonacoNs.editor.IStandaloneDiffEditor): void {
  const m = ed.getModifiedEditor();
  m.setScrollTop(1, SCROLL_IMMEDIATE);
  m.setScrollTop(0, SCROLL_IMMEDIATE);
}
/** Keys that are only modifiers: pressing one alone isn't the user taking over the scroll. */
const MODIFIER_KEYS = new Set(['Shift', 'Control', 'Alt', 'AltGraph', 'Meta', 'OS', 'Super', 'Hyper', 'Fn', 'FnLock', 'CapsLock', 'NumLock', 'ScrollLock', 'Symbol', 'SymbolLock']);

/** Resolves when `p` does, or after `ms`, whichever is first, leaving no timer behind. */
function withBackstop(p: Promise<void>, ms: number): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  return Promise.race([p, new Promise<void>((r) => { timer = setTimeout(r, ms); })]).finally(() => clearTimeout(timer));
}

const sameDiff = (a: DiffContent, b: DiffContent) => a.path === b.path && a.original === b.original && a.modified === b.modified;

/** One diff editor and one file editor for the whole app, re-parented into whichever
 * container attaches. Its parts: `HostBase` (the state, layout, the context menu), `FileHost`
 * (File View), `DiffPlace` (where the diff is, Hunk mode's rows); here, the diff's show, its
 * models' cache and release, review mode, editing, focus and find. */
class Host extends DiffPlace implements MonacoHost {
  constructor() {
    super();
    this.diffEl.className = 'monaco-host';
    this.fileEl.className = 'monaco-host';
    followEditorSettings();
    // The editor settings (Settings › Diffs and editors, the font zoom keys) apply in place.
    useAppState.subscribe((s, prev) => {
      if (!editorSettingsChanged(s.settings, prev.settings)) return;
      const display = editorDisplayOptions(s.settings);
      this.diff?.updateOptions(display);
      this.file?.updateOptions(display);
    });
  }

  attachDiff(el: HTMLElement, next?: DiffContent): void {
    this.diffSeq++;
    this.keepModels();
    this.hideDiff(!!this.diffShown && !!next && !sameDiff(this.diffShown, next));
    // A previous box never detached (a kept panel unmounted while hidden): stop observing it.
    if (this.diffBox && this.diffBox !== el) this.ro.unobserve(this.diffBox);
    this.diffBox = el;
    el.appendChild(this.diffEl);
    if (this.review) el.appendChild(this.review.layer);
    this.ro.observe(el);
    if (!this.diff) {
      installPairAlgorithms();
      installLazyDeletedZones();
      this.diff = monaco.editor.createDiffEditor(this.diffEl, { ...diffEditorOptions(this.prefs, this.menu === null, editorSettings()), theme: appEditorTheme(monaco), overflowWidgetsDomNode: overflowLayer() });
      openLinksInBrowser();
      // A plain DOM signal that a diff (or a prefs recompute) is done, for e2e waits.
      this.diff.onDidUpdateDiff(() => {
        this.diffEl.dataset.diffComputed = String(++this.computedCount);
        // A recompute (Ignore whitespace) relayouts again once done: keep the anchored place, and
        // once the last one is in, the hold only waits for late relayouts (word wrap).
        if (this.anchor && this.pendingDiffs > 0 && --this.pendingDiffs === 0) this.holdFor(ANCHOR_HOLD_MS);
        this.onRelayout();
        // A recompute (Ignore whitespace) moves an old line's card in Inline and Hunk.
        this.review?.relayout();
      });
      this.wireMenu(this.diff.getOriginalEditor(), 'original');
      this.wireMenu(this.diff.getModifiedEditor(), 'modified');
      enableDeletedLineCopy(this.diff);
      keepOriginalWrap(this.diff.getOriginalEditor(), monaco.editor.EditorOption.wordWrapOverride2);
      // A relayout that lands later still (word wrap's line breaks, a recompute's view zones and
      // collapsed regions), or Monaco moving the view itself (recovering its viewport start):
      // keep the anchored place.
      const m = this.diff.getModifiedEditor();
      m.onDidContentSizeChange(() => this.onRelayout());
      m.onDidLayoutChange(() => this.onRelayout());
      m.onDidScrollChange((e) => {
        if (e.scrollTopChanged && !this.restoring) this.onRelayout();
      });
      // The user takes over by input anywhere in the diff editor: a pointer (scrollbar drags, the
      // minimap, a click), the wheel, a key other than a lone modifier. Capture phase, before
      // Monaco handles (and maybe stops) it. Next/Previous change: see `goToChange`.
      const drop = () => this.dropAnchor();
      this.diffEl.addEventListener('pointerdown', drop, { capture: true });
      this.diffEl.addEventListener('wheel', drop, { capture: true, passive: true });
      this.diffEl.addEventListener('keydown', (e) => {
        if (!MODIFIER_KEYS.has(e.key)) this.dropAnchor();
      }, { capture: true });
    }
    if (this.reviewSpec && !this.review) this.setReviewZones(this.reviewSpec);
    this.layout();
  }

  keepDiff(el: HTMLElement, next: DiffContent): boolean {
    if (!this.diff || this.diffEl.parentElement !== el) return false;
    this.diffSeq++;
    this.keepModels();
    this.hideDiff(!!this.diffShown && !!next && !sameDiff(this.diffShown, next));
    return true;
  }

  detachDiff(el: HTMLElement): void {
    this.dropAnchor();
    this.ro.unobserve(el);
    if (this.diffBox === el) this.diffBox = null;
    if (this.diffEl.parentElement === el) el.removeChild(this.diffEl);
    if (this.review?.layer.parentElement === el) el.removeChild(this.review.layer);
  }

  leaveDiff(el: HTMLElement): void {
    if (this.diffBox !== el) return;
    // Its show, if still on its way, is no longer wanted; nor its diff, if still computing.
    this.diffSeq++;
    this.abandonCompute();
    this.keepModels();
    const pair = this.shownPair;
    if (!pair) return;
    if (pairChars(pair) > RELEASE_AT_ONCE_CHARS) this.releaseModels();
    else this.releaseTimer = setTimeout(() => this.releaseModels(), RELEASE_AFTER_MS);
  }

  /** Calls off a release `leaveDiff` scheduled. */
  private keepModels(): void {
    clearTimeout(this.releaseTimer);
    this.releaseTimer = undefined;
  }

  /** The editor lets the shown diff's models go (`leaveDiff`), unless they hold a working copy's
   * edits: a pair within `IDLE_CACHED_CHARS` is kept for a show of it again, and the pairs kept
   * shrink to that. Monaco's own diff editor takes no model then: nothing else holds them. */
  private releaseModels(): void {
    this.keepModels();
    const pair = this.shownPair;
    const ed = this.diff;
    if (!pair || !ed || !unedited(pair.modified)) return;
    this.dropAnchor();
    this.clearHunkZones();
    this.hunkZones = null;
    this.review?.clear();
    ed.setModel(null);
    this.diffView?.dispose();
    this.diffView = null;
    this.shownPair = null;
    this.diffShown = null;
    if (pairChars(pair) <= IDLE_CACHED_CHARS) this.cache.put(pair);
    else {
      pair.original.dispose();
      pair.modified.dispose();
    }
    this.cache.trim(IDLE_CACHED_CHARS);
  }

  /** A failed show un-hides the editor: the view's error UI (and its Retry) takes over. Not a
   * replaced one's: the editor is the newer show's then. */
  async showDiff(req: DiffShowRequest): Promise<void> {
    const seq = ++this.diffSeq;
    this.keepModels();
    try {
      await this.presentDiff(req, seq);
    } catch (e) {
      if (seq === this.diffSeq) this.hideDiff(false);
      throw e;
    }
  }

  private async presentDiff(req: DiffShowRequest, seq: number): Promise<void> {
    this.prefs = req.prefs;
    const lang = await ensureLanguage(monaco, req.language);
    const ed = this.diff;
    if (seq !== this.diffSeq || !ed) return;
    this.dropAnchor();
    // The same file with the text its modified side holds, or held when it was saved (a save's
    // reload): that side keeps its model, so what's typed meanwhile, before the new pair is
    // computed or after the save, lands in it and stays (and so does the undo history).
    const held = this.shownPair;
    const keep = held && this.diffIdentity === req.identity && held.path === req.path && held.language === lang
      && (held.modified.getValue() === req.modified || (this.keptView?.diffPath === req.path && this.keptView.diffText === req.modified)) ? held.modified : null;
    // A new file shows read-only until its view turns editing on again.
    if (!keep) this.setModifiedEditable(false);
    this.applyDiffPrefs(this.prefs);
    // Models made for these texts already: a pair kept from a recent show (a reopen), or the
    // shown original (a show again: a tab switched back to, a save's reload). Monaco keeps the
    // diffs it computed by model: an unchanged pair's comes back at once.
    const cached = keep ? null : this.cache.take(req.path, lang, req.original, req.modified);
    const heldOriginal = held && held.path === req.path && held.language === lang && held.originalText === req.original ? held.original : null;
    const original = cached?.original ?? heldOriginal ?? monaco.editor.createModel(req.original, lang);
    const modified = keep ?? cached?.modified ?? monaco.editor.createModel(req.modified, lang);
    const pair: Pair = { path: req.path, language: lang, originalText: req.original, modifiedText: req.modified, original, modified };
    // A large diff with many changes takes `legacy`: `advanced` would take seconds, or time out.
    const changed = req.changedLines ?? changedLineEstimate(req.original, req.modified);
    setPairAlgorithm(modified, diffAlgorithmFor(changed, original.getValueLength() + modified.getValueLength(), original.getLineCount() + modified.getLineCount()));
    this.abandonCompute();
    // Off-screen: a view model computes its diff before it's attached, so the previous diff stays
    // on screen meanwhile, and the new one appears whole in one frame. Attaching an
    // uncomputed pair would draw the plain file first: no decorations, and in Hunk mode the whole
    // file for a frame before its regions collapse.
    const view = ed.createViewModel({ original, modified });
    const computing = { view, started: performance.now(), done: false };
    this.computing = computing;
    // The hunk rows come with the diff (fetched alongside it), so they're laid out in its frame.
    let zones: HunkZone[] = [];
    const zonesIn = req.hunkZones?.zones.then((z) => { zones = z; }, () => {});
    // Resolves on the diff, or when `abandonCompute` disposes the view model.
    const diffIn = view.waitForDiff().then(() => { computing.done = true; });
    await withBackstop(Promise.all([diffIn, zonesIn]).then(() => {}), DIFF_BACKSTOP_MS);
    if (seq !== this.diffSeq) {
      view.dispose();
      if (this.computing === computing) this.computing = null;
      // Back to the cache as taken; what this show made goes. The shown pair's stay on screen.
      if (cached) this.cache.put(cached);
      else for (const m of [original, modified]) if (m !== held?.original && m !== held?.modified) m.dispose();
      return;
    }
    this.diffPath = req.path;
    this.diffIdentity = req.identity;
    // A new presentation: whatever place a prefs change was keeping is gone.
    this.dropAnchor();
    this.clearHunkZones();
    // Zones belong to the view a model change replaces.
    this.review?.clear();
    ed.setModel(view);
    resyncScroll(ed);
    this.hunkZones = req.hunkZones ? { req: req.hunkZones, zones } : null;
    this.layHunkZones();
    // Review mode's cards, in this frame too.
    this.review?.shown(req.path, this.prefs.mode);
    // A save's reload keeps its place (below): the saved one, or where typing since has moved it.
    // Any other show opens at the first change, before the next frame renders, so the diff shows
    // up already there.
    const saved = this.keptView?.diff && this.keptView.diffPath === req.path ? this.keptView.diff : null;
    const kept = saved && keep && ed.getModifiedEditor().getValue() !== req.modified ? ed.saveViewState() : saved;
    this.revealed = null;
    if (!kept && req.line) this.openAtLine(ed, req.line);
    else if (!kept) this.openAtFirstChange(ed);
    // A new model gets a new view, which Monaco would paint empty and fill a frame later (the
    // "black frame"): draw both sides now, in this task.
    ed.getOriginalEditor().render(true);
    ed.getModifiedEditor().render(true);
    this.diffShown = { path: req.path, original: req.original, modified: req.modified };
    this.hideDiff(false);
    this.diffView?.dispose();
    if (held) this.letGo(held, pair);
    this.diffView = view;
    this.shownPair = pair;
    if (kept) ed.restoreViewState(kept);
    this.keptView = null;
  }

  /** The pair that was on screen, replaced by `next`: kept for a show of it again when it's whole
   * and unedited, else its models `next` doesn't use are disposed. */
  private letGo(pair: Pair, next: Pair | null): void {
    const reused = next !== null && (pair.original === next.original || pair.modified === next.modified);
    if (!reused && unedited(pair.modified)) return this.cache.put(pair);
    for (const m of [pair.original, pair.modified]) if (m !== next?.original && m !== next?.modified) m.dispose();
  }

  /**
   * A new diff is wanted: the one last asked for, if still computing, won't be shown. A superseded
   * show's view model is disposed (its show wakes and lets its models go), and one shown before
   * its diff came in (past `DIFF_BACKSTOP_MS`) stays on screen as it is. Monaco computes every
   * diff to its end in the one editor worker, the next one queued behind it: after
   * `RESTART_AFTER_MS`, the worker is restarted, so the new diff doesn't wait seconds for a lock
   * file's no one will see.
   */
  private abandonCompute(): void {
    const c = this.computing;
    this.computing = null;
    if (!c || c.done) return;
    if (c.view !== this.diffView) c.view.dispose();
    if (performance.now() - c.started >= RESTART_AFTER_MS) restartEditorWorker();
  }

  /** Hides the diff editor while it holds another diff than the view's (`hideUnless`), and review
   * mode's cards over it with it. */
  private hideDiff(hidden: boolean): void {
    setHidden(this.diffEl, hidden);
    if (this.review) setHidden(this.review.layer, hidden);
  }

  setReviewZones(spec: ReviewZoneSpec | null): void {
    this.reviewSpec = spec;
    // No review: its cards' layer and listeners go, so the diffs shown next (file history, a
    // commit) carry none of it. The next review makes them again.
    if (!spec) {
      this.review?.dispose();
      this.review = null;
      return;
    }
    if (!this.diff) return;
    if (!this.review) {
      const review = new ReviewZones(this.diff);
      this.review = review;
      if (this.diffBox) this.diffBox.appendChild(review.layer);
      setHidden(review.layer, this.diffEl.hasAttribute('inert'));
      // Input in a card is the user taking over, as in the editor (`attachDiff`).
      const drop = () => this.dropAnchor();
      for (const type of ['pointerdown', 'wheel', 'keydown'] as const) review.layer.addEventListener(type, drop, { capture: true, passive: true });
      // A drag from a folded thread's icon picks lines, as one from the +.
      review.pressIcon = (side, line, click) => this.reviewGutter?.press(side, line, click) ?? false;
      review.shown(this.shownPair ? this.diffPath : null, this.prefs.mode);
    }
    this.review.set(spec);
  }

  setReviewGutter(spec: ReviewGutterSpec | null): void {
    // As the cards (`setReviewZones`): no review, no + and none of its listeners on the editor.
    if (!spec) {
      this.reviewGutter?.dispose();
      this.reviewGutter = null;
      return;
    }
    if (!this.diff) return;
    if (!this.reviewGutter) {
      this.reviewGutter = new ReviewGutter(this.diff);
      // A folded thread's icon has its line: no + over it.
      this.reviewGutter.occupied = (side, line) => this.review?.iconAt(side, line) ?? false;
    }
    this.reviewGutter.set(spec);
  }

  diffLines(): DiffLines | null {
    const ed = this.diff;
    if (!ed || !this.diffEl.parentElement) return null;
    const side = ed.getOriginalEditor().hasTextFocus() ? 'original' : 'modified';
    const s = (side === 'original' ? ed.getOriginalEditor() : ed.getModifiedEditor()).getSelection();
    if (!s) return null;
    // A selection ending at column 1 of the next line covers the line above only.
    const end = s.endColumn === 1 && s.endLineNumber > s.startLineNumber ? s.endLineNumber - 1 : s.endLineNumber;
    return { side, start: s.startLineNumber, end };
  }

  diffLineText(side: 'original' | 'modified', start: number, end: number): string[] | null {
    const ed = this.diff;
    const model = (side === 'original' ? ed?.getOriginalEditor() : ed?.getModifiedEditor())?.getModel();
    if (!model || !this.shownPair) return null;
    const out: string[] = [];
    for (let n = Math.max(1, start); n <= Math.min(end, model.getLineCount()); n++) out.push(model.getLineContent(n));
    return out;
  }

  goToReviewZone(direction: 'next' | 'previous'): string | null {
    const ed = this.diff;
    if (!ed || !this.review) return null;
    // The user's own move, as Next/Previous change: a kept place mustn't pull the view back.
    this.dropAnchor();
    return this.review.goTo(direction, REVEAL_CONTEXT_LINES * ed.getModifiedEditor().getOption(monaco.editor.EditorOption.lineHeight));
  }

  releaseDetached(): void {
    if (this.diffBox && !this.diffBox.isConnected) this.detachDiff(this.diffBox);
    if (this.fileBox && !this.fileBox.isConnected) this.detachFile(this.fileBox);
  }

  setModifiedEditable(on: boolean): void {
    this.diff?.updateOptions({ readOnly: !on });
    this.diff?.getModifiedEditor().updateOptions({ readOnly: !on });
    this.diffEl.dataset.editable = String(on);
  }

  modifiedText(identity?: string): string | null {
    if (identity !== undefined && identity !== this.diffIdentity) return null;
    return this.diff && this.diffEl.parentElement && this.shownPair ? this.diff.getModifiedEditor().getValue() : null;
  }

  setLineGutter(spec: LineGutterSpec | null): void {
    if (!this.diff || (!spec && !this.gutter)) return;
    (this.gutter ??= new LineGutter(this.diff)).set(spec);
  }

  onDiffSelection(cb: ((s: DiffSelection | null) => void) | null): void {
    for (const d of this.selSubs) d.dispose();
    this.selSubs = [];
    const ed = this.diff;
    if (!cb || !ed) return;
    for (const [side, e] of [['original', ed.getOriginalEditor()], ['modified', ed.getModifiedEditor()]] as const) {
      const report = () => {
        const s = e.getSelection();
        if (!s || s.isEmpty()) return cb(null);
        // A selection ending at column 1 of the next line covers the line above only.
        const end = s.endColumn === 1 && s.endLineNumber > s.startLineNumber ? s.endLineNumber - 1 : s.endLineNumber;
        const at = e.getScrolledVisiblePosition({ lineNumber: end, column: 1 });
        const box = e.getDomNode()?.getBoundingClientRect();
        const top = (box?.top ?? 0) + (at?.top ?? 0);
        // Scrolled out of the editor's box: no bar floating over other panels. Scrolling back reports again.
        if (box && (top < box.top || top > box.bottom - 4)) return cb(null);
        cb({ side, start: s.startLineNumber, end, rect: { top, left: (box?.left ?? 0) + (at?.left ?? 0), bottom: top + (at?.height ?? 18) } });
      };
      this.selSubs.push(e.onDidChangeCursorSelection((ev) => { if (ev.selection.isEmpty()) cb(null); else report(); }));
      let frame = 0;
      this.selSubs.push(e.onDidScrollChange(() => {
        if (frame) return;
        frame = requestAnimationFrame(() => { frame = 0; if (e.getSelection()?.isEmpty() === false) report(); });
      }));
      this.selSubs.push({ dispose: () => { if (frame) cancelAnimationFrame(frame); frame = 0; } });
    }
  }

  onModifiedEdit(cb: (() => void) | null): void {
    this.modEdit?.dispose();
    this.modEdit = cb && this.diff ? this.diff.getModifiedEditor().onDidChangeModelContent((e) => { if (!e.isFlush) cb(); }) : null;
  }

  probe(): EditorProbe | null {
    const ed = this.diff?.getModifiedEditor();
    if (!ed) return null;
    const O = monaco.editor.EditorOption;
    return {
      fontFamily: ed.getOption(O.fontFamily), fontSize: ed.getOption(O.fontSize), lineHeight: ed.getOption(O.lineHeight), fontLigatures: ed.getOption(O.fontLigatures),
      renderWhitespace: ed.getOption(O.renderWhitespace), minimap: ed.getOption(O.minimap).enabled, tabSize: ed.getModel()?.getOptions().tabSize ?? null,
    };
  }

  keepViewOnNextShow(): void {
    this.keptView = {
      diffPath: this.diffPath, diff: this.diff?.saveViewState() ?? null, diffText: this.shownPair ? this.diff?.getModifiedEditor().getValue() ?? null : null,
      filePath: this.filePath, file: this.file?.saveViewState() ?? null, fileText: this.fileModel ? this.file?.getValue() ?? null : null,
    };
    // A save that changed nothing shows nothing again: the kept place isn't held for a later show.
    clearTimeout(this.keptTimer);
    this.keptTimer = setTimeout(() => { this.keptView = null; }, KEPT_VIEW_MS);
  }

  hexView(el: HTMLElement): HexView {
    const view: HexPanes = new HexPanes(el, {
      menu: () => this.menu,
      onDispose: () => { if (this.hex === view) this.hex = null; },
    });
    this.hex = view;
    return view;
  }

  focus(): void {
    if (this.hex?.isShown()) return this.hex.focus();
    if (this.diff && this.diffEl.parentElement) this.diff.getModifiedEditor().focus();
    else if (this.file && this.fileEl.parentElement) this.file.focus();
  }

  openFind(): void {
    if (this.hex?.isShown()) return this.hex.openFind();
    let ed: MonacoNs.editor.ICodeEditor | null = null;
    if (this.diff && this.diffEl.parentElement) {
      const original = this.diff.getOriginalEditor();
      ed = original.hasTextFocus() ? original : this.diff.getModifiedEditor();
    } else if (this.file && this.fileEl.parentElement) ed = this.file;
    if (!ed) return;
    ed.focus();
    void ed.getAction('actions.find')?.run();
  }

  setContextMenuHandler(handler: ((e: EditorContextMenuEvent) => void) | null): void {
    this.menu = handler;
    this.diff?.updateOptions({ contextmenu: handler === null });
    this.file?.updateOptions({ contextmenu: handler === null });
    this.hex?.setContextMenu(handler === null);
  }
}

let host: Host | undefined;
let themeBound = false;
function bindEditorThemeOnce(): void {
  if (themeBound) return;
  themeBound = true;
  // Defined as it comes: each colour edit of a custom theme is a new name (shiki.ts).
  bindEditorTheme(() => setAppEditorTheme(monaco));
}

/** The app's one host. The editor theme is defined before it's handed out, so the first editor
 * is created in it (see `ensureTheme`), and the editor font is loaded, so the first editor measures
 * its own characters, not a fallback's (`loadEditorFont`; a font that doesn't load within
 * `FONT_BACKSTOP_MS` holds nothing up, and is measured again once it does). Reached only through
 * `loadMonacoHost`. */
export async function createHost(): Promise<MonacoHost> {
  await Promise.all([ensureTheme(monaco), withBackstop(loadEditorFont(editorFontFamily(editorSettings().editorFontFamily)), FONT_BACKSTOP_MS)]);
  // Monaco's setTheme is global: the shared editors all follow the app theme, no re-creation.
  bindEditorThemeOnce();
  host ??= new Host();
  if (import.meta.env.DEV || import.meta.env.MODE === 'e2e') window.__gbEditor = () => host?.probe() ?? null;
  return host;
}
