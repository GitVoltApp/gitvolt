import { vi } from 'vitest';
import type { MonacoHost } from './host';

// Tests only: what the host*.test.ts files share.

// A fake Monaco that models what matters here: an editor created with an undefined theme falls
// back to `vs` (light), as Monaco 0.57's theme service does, and a later defineTheme doesn't
// re-apply it. shiki.ts runs against it with a fake highlight worker client. Mocked modules
// survive vi.resetModules, so `reset()` restores a pristine fake. Each test file mocks `./setup`
// with it: `vi.mock('./setup', async () => (await import('./hostTesting')).fakeSetup())`.
export function fakeSetup() {
  type Listener = (e: unknown) => void;
  const state = {
    defined: new Set(['vs', 'vs-dark', 'hc-black']),
    applied: 'vs',
    themeAtCreate: [] as string[],
    diffAutoUpdate: true,
    lineChanges: null as unknown,
    diffs: [] as ReturnType<typeof diffEditor>[],
    files: [] as ReturnType<typeof codeEditor>[],
    // Every model's text as made, in order.
    models: [] as string[],
  };
  const apply = (theme?: string) => {
    if (theme) state.applied = state.defined.has(theme) ? theme : 'vs';
  };
  // Layout, as Monaco's view layout does it: model lines map to view lines (a hidden line, in
  // Hunk's collapsed regions, maps onto the last visible line above it, as Monaco's
  // convertModelPositionToViewPosition does by default), 19 px per visible line unless `heights`
  // says otherwise (wrapped lines), plus view zones ({ after: model line, height }) placed after
  // the view line their model line maps to. `top(n, true)` is the top of the zones above line n,
  // `top(n)` line n's own top, `bottom(n)` the bottom of its (last wrapped) visual line.
  function codeEditor() {
    const menus: Listener[] = [];
    const mouseUps: Listener[] = [];
    const inputs: Listener[] = [];
    // A real element so `getBoundingClientRect` (the keyboard menu's position) is a
    // normal DOM stub, not another fake to maintain.
    const domNode = document.createElement('div');
    vi.spyOn(domNode, 'getBoundingClientRect').mockReturnValue({ left: 100, top: 200, right: 0, bottom: 0, width: 0, height: 0, x: 100, y: 200, toJSON: () => ({}) });
    const ed = {
      menus,
      mouseUps,
      inputs,
      model: null as unknown as { getLineCount(): number } | null,
      zones: [] as { after: number; height: number }[],
      // Hunk's collapsed lines ([first, last]).
      hidden: [] as [number, number][],
      // Per-line heights other than 19 px (wrapped lines).
      heights: {} as Record<number, number>,
      sizeListeners: [] as Listener[],
      scrollListeners: [] as Listener[],
      scrollTop: 0,
      // Inside a view-model change (Monaco's beginEmitViewEvents … endEmitViewEvents): a scroll
      // event waits for the end, as Monaco's outgoing events do.
      collecting: false,
      pendingScroll: false,
      scrolled: () => {
        if (ed.collecting) ed.pendingScroll = true;
        else ed.scrollListeners.forEach((l) => l({ scrollTopChanged: true }));
      },
      getModel() { return ed.model; },
      count: () => ed.model?.getLineCount() ?? 1,
      isHidden: (n: number) => ed.hidden.some(([a, b]) => a <= n && n <= b),
      /** The visible model line that line `n` shows as (itself, or the last visible one above). */
      shownAs: (n: number) => {
        let v = Math.max(1, Math.min(n, ed.count()));
        while (v > 1 && ed.isHidden(v)) v--;
        return v;
      },
      /** Zones whose view position (the visible line they come after; 0 = above line 1) is `test`ed. */
      zonesAt: (test: (pos: number) => boolean) => ed.zones.filter((z) => test(z.after === 0 ? 0 : ed.shownAs(z.after))).reduce((acc, z) => acc + z.height, 0),
      getTopForLineNumber: (n: number, includeViewZones = false) => {
        const v = ed.shownAs(n);
        const above = v === 1 ? 0 : ed.shownAs(v - 1); // the visible line right above v (0: none)
        let top = 0;
        for (let i = 1; i < v; i++) if (!ed.isHidden(i)) top += ed.heights[i] ?? 19;
        return top + ed.zonesAt((pos) => pos < above) + (includeViewZones ? 0 : ed.zonesAt((pos) => pos === above));
      },
      getBottomForLineNumber: (n: number) => {
        const v = ed.shownAs(n);
        return ed.getTopForLineNumber(v) + (ed.heights[v] ?? 19);
      },
      getContentHeight: () => ed.getBottomForLineNumber(ed.count()) + ed.zonesAt((pos) => pos === ed.shownAs(ed.count())),
      getScrollTop: () => ed.scrollTop,
      getScrollHeight: () => ed.getContentHeight() + 500 - 19,
      // The visible lines in the viewport (500 px), as ranges.
      getVisibleRanges: () => {
        const out: { startLineNumber: number; endLineNumber: number }[] = [];
        for (let i = 1; i <= ed.count(); i++) {
          if (ed.isHidden(i)) continue;
          if (ed.getBottomForLineNumber(i) <= ed.scrollTop || ed.getTopForLineNumber(i) >= ed.scrollTop + 500) continue;
          const last = out.at(-1);
          if (last && last.endLineNumber === i - 1) last.endLineNumber = i;
          else out.push({ startLineNumber: i, endLineNumber: i });
        }
        return out;
      },
      getTopForPosition: (n: number) => ed.getTopForLineNumber(n),
      onDidContentSizeChange: (cb: Listener) => { ed.sizeListeners.push(cb); return { dispose() {} }; },
      onDidScrollChange: (cb: Listener) => { ed.scrollListeners.push(cb); return { dispose() {} }; },
      onMouseDown: (cb: Listener) => { inputs.push(cb); return { dispose() {} }; },
      onKeyDown: (cb: Listener) => { inputs.push(cb); return { dispose() {} }; },
      onContextMenu: (cb: Listener) => {
        menus.push(cb);
        return { dispose() {} };
      },
      onMouseUp: (cb: Listener) => {
        mouseUps.push(cb);
        return { dispose() {} };
      },
      layoutListeners: new Set<Listener>(),
      onDidLayoutChange: (cb: Listener) => { ed.layoutListeners.add(cb); return { dispose: () => ed.layoutListeners.delete(cb) }; },
      createDecorationsCollection: () => ({ set: vi.fn(), clear: vi.fn() }),
      // View zones added through the API (the hunk header rows): their place, ordinal and node, and
      // whether the editor had rendered since its last model when each was added.
      apiZones: new Map<string, { after: number; height: number; ordinal?: number; domNode: HTMLElement; renderedFirst: boolean }>(),
      renderedSinceModel: false,
      changeViewZones: (cb: (acc: { addZone(z: { afterLineNumber: number; heightInPx: number; ordinal?: number; domNode: HTMLElement }): string; removeZone(id: string): void; layoutZone(id: string): void }) => void) => {
        cb({
          addZone: (z) => {
            const id = `z${ed.apiZones.size + 1}-${Math.random()}`;
            ed.apiZones.set(id, { after: z.afterLineNumber, height: z.heightInPx, ordinal: z.ordinal, domNode: z.domNode, renderedFirst: ed.renderedSinceModel });
            return id;
          },
          removeZone: (id) => void ed.apiZones.delete(id),
          layoutZone: () => {},
        });
      },
      getSelection: vi.fn((): unknown => null),
      setPosition: vi.fn(),
      setSelection: vi.fn(),
      setScrollTop: vi.fn((top: number) => {
        const before = ed.scrollTop;
        ed.scrollTop = Math.max(0, Math.min(top, ed.getScrollHeight() - 500));
        if (ed.scrollTop !== before) ed.scrolled();
      }),
      render: vi.fn(() => { ed.renderedSinceModel = true; }),
      getLayoutInfo: () => ({ height: 500, contentLeft: 60, contentWidth: 800, verticalScrollbarWidth: 10 }),
      getOption: () => 19,
      focus: vi.fn(),
      hasTextFocus: vi.fn(() => false),
      // Monaco's find widget: `getAction('actions.find').run()`.
      findRun: vi.fn(async () => {}),
      getAction: vi.fn((id: string) => (id === 'actions.find' ? { run: ed.findRun } : null)),
      updateOptions: vi.fn(),
      setModel: vi.fn((m: never) => { ed.model = m; }),
      getValue: () => (ed.model as { text?: string } | null)?.text ?? '',
      layout: vi.fn(),
      // Shift+F10 / the ContextMenu key: keyed by the keybinding number, as
      // the real `addCommand` is (there is no separate "get the handler for this key" API).
      commands: new Map<number, () => void>(),
      addCommand: vi.fn((keybinding: number, handler: () => void) => { ed.commands.set(keybinding, handler); return 'cmd'; }),
      getPosition: vi.fn((): { lineNumber: number; column: number } | null => ({ lineNumber: 7, column: 1 })),
      getDomNode: vi.fn(() => domNode),
      getScrolledVisiblePosition: vi.fn((): { top: number; left: number; height: number } | null => ({ top: 30, left: 5, height: 19 })),
      saveViewState: vi.fn(() => ({ file: true })),
      restoreViewState: vi.fn(),
    };
    return ed;
  }
  function diffEditor() {
    const listeners = new Set<() => void>();
    const original = codeEditor();
    const modified = codeEditor();
    return {
      listeners,
      original,
      modified,
      getOriginalEditor: () => original,
      getModifiedEditor: () => modified,
      onDidUpdateDiff: (cb: () => void) => {
        listeners.add(cb);
        return { dispose: () => listeners.delete(cb) };
      },
      // A view model computes its diff on its own, attached or not (Monaco 0.57's
      // DiffEditorViewModel). `finish()` completes it; with `diffAutoUpdate` it's automatic.
      createViewModel: vi.fn((model: unknown) => {
        let finish!: () => void;
        const done = new Promise<void>((r) => { finish = r; });
        const vm = { model, computed: false, dispose: vi.fn(), waitForDiff: () => done, finish: () => { vm.computed = true; finish(); } };
        if (state.diffAutoUpdate) queueMicrotask(vm.finish);
        return vm;
      }),
      // Attaching a model reports its diff, as Monaco's onDidUpdateDiff does.
      setModel: vi.fn((vm: { model: { original: { getLineCount(): number }; modified: { getLineCount(): number } } } | null) => {
        original.model = vm?.model.original ?? null;
        modified.model = vm?.model.modified ?? null;
        if (!vm) return;
        original.renderedSinceModel = false;
        modified.renderedSinceModel = false;
        // A new model starts at the top, as in Monaco.
        original.scrollTop = 0;
        modified.scrollTop = 0;
        queueMicrotask(() => [...listeners].forEach((l) => l()));
      }),
      getLineChanges: () => state.lineChanges,
      updateOptions: vi.fn(),
      layout: vi.fn(),
      saveViewState: vi.fn(() => ({ saved: true })),
      restoreViewState: vi.fn(),
    };
  }
  const editor = () => ({
    defineTheme: (name: string) => void state.defined.add(name),
    setTheme: (name: string) => apply(name),
    create: (_el: HTMLElement, opts?: { theme?: string }) => {
      apply(opts?.theme);
      state.themeAtCreate.push(state.applied);
      const ed = codeEditor();
      state.files.push(ed);
      return ed;
    },
    createDiffEditor: (_el: HTMLElement, opts?: { theme?: string }) => {
      apply(opts?.theme);
      state.themeAtCreate.push(state.applied);
      const ed = diffEditor();
      state.diffs.push(ed);
      return ed;
    },
    // Not Monaco's real value (8), so a hard-coded one would fail.
    MouseTargetType: { GUTTER_VIEW_ZONE: 105, CONTENT_TEXT: 106, CONTENT_VIEW_ZONE: 108 },
    EditorOption: { lineHeight: 75 },
    // `text` is what it holds now (a test types by setting it): an edit to undo once it differs from `made`.
    createModel: (text: string, language: string) => {
      state.models.push(text);
      const m = { text, made: text, language, dispose: vi.fn(), getValue: () => m.text, getValueLength: () => m.text.length, canUndo: () => m.text !== m.made, canRedo: () => false, getLineContent: (n: number) => m.text.split('\n')[n - 1], getLineMaxColumn: (n: number) => (m.text.split('\n')[n - 1] ?? '').length + 1, getLineCount: () => m.text.split('\n').length };
      return m;
    },
  });
  const monaco = {
    editor: editor(),
    languages: { getLanguages: () => [{ id: 'plaintext' }], register: vi.fn(), setTokensProvider: vi.fn() },
    // The real numeric values: Shift+F10 / the ContextMenu key.
    KeyMod: { CtrlCmd: 2048, Shift: 1024, Alt: 512, WinCtrl: 256 },
    KeyCode: { ContextMenu: 58, F10: 68 },
  };
  const reset = () => {
    Object.assign(state, { defined: new Set(['vs', 'vs-dark', 'hc-black']), applied: 'vs', themeAtCreate: [], diffAutoUpdate: true, lineChanges: null, diffs: [], files: [], models: [] });
    monaco.editor = editor();
  };
  return { monaco, state, reset, openLinksInBrowser: () => {}, followEditorSettings: () => {}, loadEditorFont: async () => {} };
}

export interface FakeCodeEditor { setPosition: ReturnType<typeof vi.fn>; setSelection: ReturnType<typeof vi.fn>; apiZones: Map<string, { after: number; height: number; ordinal?: number; domNode: HTMLElement; renderedFirst: boolean }>; isHidden(n: number): boolean; collecting: boolean; pendingScroll: boolean; scrollListeners: ((e: unknown) => void)[]; getContentHeight(): number; getBottomForLineNumber(n: number): number; getTopForPosition(n: number): number; getVisibleRanges(): { startLineNumber: number; endLineNumber: number }[]; zones: { after: number; height: number }[]; hidden: [number, number][]; heights: Record<number, number>; sizeListeners: ((e: unknown) => void)[]; scrollTop: number; inputs: ((e: unknown) => void)[]; getTopForLineNumber(n: number, includeViewZones?: boolean): number; getScrollHeight(): number; menus: ((e: unknown) => void)[]; mouseUps: ((e: unknown) => void)[]; focus: ReturnType<typeof vi.fn>; hasTextFocus: ReturnType<typeof vi.fn>; getPosition: ReturnType<typeof vi.fn>; findRun: ReturnType<typeof vi.fn>; updateOptions: ReturnType<typeof vi.fn>; setModel: ReturnType<typeof vi.fn>; setScrollTop: ReturnType<typeof vi.fn>; render: ReturnType<typeof vi.fn>; layoutListeners: Set<(e: unknown) => void> }
export interface FakeModel { text: string; dispose: ReturnType<typeof vi.fn> }
export interface FakeViewModel { model: { original: FakeModel; modified: FakeModel }; computed: boolean; dispose: ReturnType<typeof vi.fn>; finish(): void }
export interface FakeState {
  defined: Set<string>;
  applied: string;
  themeAtCreate: string[];
  diffAutoUpdate: boolean;
  lineChanges: unknown;
  diffs: {
    listeners: Set<() => void>;
    original: FakeCodeEditor;
    modified: FakeCodeEditor;
    updateOptions: ReturnType<typeof vi.fn>;
    createViewModel: ReturnType<typeof vi.fn> & { mock: { results: { value: FakeViewModel }[] } };
    setModel: ReturnType<typeof vi.fn>;
    restoreViewState: ReturnType<typeof vi.fn>;
  }[];
  files: FakeCodeEditor[];
  models: string[];
}

export async function fresh(): Promise<{ host: MonacoHost; state: FakeState }> {
  vi.resetModules();
  const { state, reset } = (await import('./setup')) as unknown as { state: FakeState; reset(): void };
  reset();
  const { loadMonacoHost } = await import('./load');
  return { host: await loadMonacoHost(), state };
}

export const prefs = { mode: 'inline', ignoreWhitespace: false, wordWrap: false } as const;
// 200 lines each (the fake, as Monaco, clamps line numbers to the model).
export const diffReq = (path: string, language = 'plaintext', p: typeof prefs | { mode: 'hunk' | 'split' | 'inline'; ignoreWhitespace: boolean; wordWrap: boolean } = prefs) => ({ path, original: `${path} old\n`.repeat(200), modified: `${path} new\n`.repeat(200), language, prefs: p });
export const menuEvent = () => ({ target: { position: { lineNumber: 7 } }, event: { posx: 10, posy: 20, preventDefault: vi.fn() } });
