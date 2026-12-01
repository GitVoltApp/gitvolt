import type * as MonacoNs from 'monaco-editor/editor/editor.api';
import { editorSettings, HostBase, setHidden, SCROLL_IMMEDIATE } from './hostBase';
import type { FileContent, FileShowRequest } from './hostTypes';
import { fileViewOptions } from '../options';
import { FileMarginStrip, type FileMargin } from './fileMargin';
import { overflowLayer } from './overflow';
import { monaco, openLinksInBrowser } from './setup';
import { appEditorTheme, ensureLanguage } from './shiki';

const sameFile = (a: FileContent, b: FileContent) => a.path === b.path && a.text === b.text;

/** Hides `el` while the editor in it holds content (`shown`) other than what the attaching view
 * will show (`next`). Visible again once that is shown. */
function hideUnless<T>(el: HTMLElement, shown: T | null, next: T | undefined, same: (a: T, b: T) => boolean): void {
  setHidden(el, !!shown && !!next && !same(shown, next));
}

/** File View's editor: attached, shown, edited and scrolled. */
export abstract class FileHost extends HostBase {
  attachFile(el: HTMLElement, next?: FileContent): void {
    this.fileSeq++;
    hideUnless(this.fileEl, this.fileShown, next, sameFile);
    if (this.fileBox && this.fileBox !== el) this.ro.unobserve(this.fileBox);
    this.fileBox = el;
    el.appendChild(this.fileEl);
    this.ro.observe(el);
    if (!this.file) {
      this.file = monaco.editor.create(this.fileEl, { ...fileViewOptions(this.fileWrap, this.menu === null, editorSettings()), theme: appEditorTheme(monaco), overflowWidgetsDomNode: overflowLayer() });
      openLinksInBrowser();
      this.wireMenu(this.file, 'file');
    }
    this.layout();
  }

  keepFile(el: HTMLElement, next: FileContent): boolean {
    if (!this.file || this.fileEl.parentElement !== el) return false;
    this.fileSeq++;
    hideUnless(this.fileEl, this.fileShown, next, sameFile);
    return true;
  }

  detachFile(el: HTMLElement): void {
    this.ro.unobserve(el);
    if (this.fileBox === el) this.fileBox = null;
    if (this.fileEl.parentElement === el) el.removeChild(this.fileEl);
  }

  async showFile(req: FileShowRequest): Promise<void> {
    const seq = ++this.fileSeq;
    try {
      await this.presentFile(req, seq);
    } catch (e) {
      if (seq === this.fileSeq) setHidden(this.fileEl, false);
      throw e;
    }
  }

  private async presentFile(req: FileShowRequest, seq: number): Promise<void> {
    this.fileWrap = req.wordWrap;
    const lang = await ensureLanguage(monaco, req.language);
    const ed = this.file;
    if (seq !== this.fileSeq || !ed) return;
    this.filePath = req.path;
    this.fileIdentity = req.identity;
    this.setFileEditable(false);
    ed.updateOptions({ ...fileViewOptions(this.fileWrap, this.menu === null, editorSettings()), ...this.margin?.options() });
    // The same content we already show, or showed when it was saved (a save's reload): keep the
    // model, so Monaco's undo stack, and what was typed since the save, survive.
    const saved = this.keptView?.filePath === req.path ? this.keptView : null;
    const typedSince = ed.getValue() !== req.text;
    const same = this.fileModel && this.filePathShown === req.path && (!typedSince || saved?.fileText === req.text) && ed.getModel() === this.fileModel;
    const model = same ? this.fileModel! : monaco.editor.createModel(req.text, lang);
    if (!same) ed.setModel(model);
    this.filePathShown = req.path;
    this.fileShown = { path: req.path, text: req.text };
    setHidden(this.fileEl, false);
    if (this.fileModel !== model) this.fileModel?.dispose();
    this.fileModel = model;
    // Typing since the save has moved the place on from the saved one.
    if (saved?.file && !(same && typedSince)) ed.restoreViewState(saved.file);
    this.keptView = null;
  }

  setFileEditable(on: boolean): void {
    this.file?.updateOptions({ readOnly: !on });
    this.fileEl.dataset.editable = String(on);
  }

  fileText(identity?: string): string | null {
    if (identity !== undefined && identity !== this.fileIdentity) return null;
    return this.file && this.fileEl.parentElement && this.fileModel ? this.file.getValue() : null;
  }

  onFileEdit(cb: (() => void) | null): void {
    this.fileEditSub?.dispose();
    this.fileEditSub = cb && this.file ? this.file.onDidChangeModelContent((e) => { if (!e.isFlush) cb(); }) : null;
  }

  fileScrollTop(): number | null {
    return this.file && this.fileEl.parentElement && this.fileModel ? this.file.getScrollTop() : null;
  }

  setFileScrollTop(top: number): void {
    if (this.file && this.fileEl.parentElement) this.file.setScrollTop(top, SCROLL_IMMEDIATE);
  }

  revealFileLines(line: number, end: number): void {
    const ed = this.file;
    const model = this.fileModel;
    if (!ed || !model || !this.fileEl.parentElement) return;
    const clamp = (n: number) => Math.max(1, Math.min(n, model.getLineCount()));
    const from = clamp(line);
    const to = clamp(end);
    ed.setSelection({ selectionStartLineNumber: to, selectionStartColumn: model.getLineMaxColumn(to), positionLineNumber: from, positionColumn: 1 });
    ed.revealRangeInCenter({ startLineNumber: from, startColumn: 1, endLineNumber: to, endColumn: 1 }, SCROLL_IMMEDIATE);
  }

  fileViewState(): MonacoNs.editor.ICodeEditorViewState | null {
    return this.file && this.fileEl.parentElement ? this.file.saveViewState() : null;
  }

  restoreFileViewState(state: MonacoNs.editor.ICodeEditorViewState | null): void {
    if (state && this.file) this.file.restoreViewState(state);
  }

  setFileWordWrap(on: boolean): void {
    this.fileWrap = on;
    this.file?.updateOptions({ wordWrap: on ? 'on' : 'off' });
  }

  setFileMargin(width: number, maxShare?: number): FileMargin | null {
    const ed = this.file;
    if (!ed) return null;
    return (this.margin ??= new FileMarginStrip(ed, () => ed.getOption(monaco.editor.EditorOption.fontInfo))).set(width, maxShare);
  }
}
