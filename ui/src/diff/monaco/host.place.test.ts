// @vitest-environment happy-dom
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { fresh, prefs, diffReq } from './hostTesting';

// The fake Monaco (hostTesting.ts). Mocked modules survive vi.resetModules, so `fresh()`'s
// `reset()` restores a pristine fake.
vi.mock('./setup', async () => (await import('./hostTesting')).fakeSetup());

// Monaco's diff internals (diffWork.ts has its own test against the real Monaco): what the host
// asks of them.
const work = vi.hoisted(() => ({ algorithms: new Map<unknown, string>(), restarts: 0 }));
vi.mock('./diffWork', () => ({
  installPairAlgorithms: () => {},
  setPairAlgorithm: (modified: unknown, algorithm: string) => void work.algorithms.set(modified, algorithm),
  restartEditorWorker: () => { work.restarts++; return true; },
}));
// Its lazy deleted-lines zones too (deletedZone.test.ts).
vi.mock('./deletedZone', () => ({ installLazyDeletedZones: () => true }));

// A grammar load the test can hold open (`gate.wait`), to reorder prefs changes around it.
const gate = vi.hoisted(() => ({ wait: null as Promise<void> | null }));
vi.mock('../highlight/client', () => ({
  highlightClient: async () => ({
    themes: [{ name: 'dark-plus', theme: { type: 'dark', colors: { 'editor.background': '#1e1e1e' }, settings: [] }, colors: [] }],
    loadLanguage: async (lang: string) => {
      if (gate.wait) await gate.wait;
      return [lang];
    },
  }),
}));
vi.mock('../highlight/modelTokens', () => ({ useWorkerTokens: () => {}, setTokenTheme: () => {} }));
const copyText = vi.hoisted(() => vi.fn(async (_text: string) => {}));
vi.mock('../../api/transport', () => ({ copyText }));

// The first import of the host's module graph (host.ts, shiki.ts, the theme registrations)
// is its transform: ~100 ms idle, 3 s and more under load, which the first test paid inside its own
// timeout. Paid once here, with the hook's budget; each test's fresh() then re-evaluates cached
// modules.
beforeAll(async () => { await fresh(); }, 60_000);
beforeEach(() => {
  vi.useRealTimers();
  gate.wait = null;
  work.algorithms.clear();
  work.restarts = 0;
});
afterEach(() => vi.useRealTimers());

describe('MonacoHost', () => {
  it('a new diff opens with its first change centred, in every mode, the cursor on it; at the top when it shows there whole', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const m = () => state.diffs[0].modified;
    // Line 120 (2261-2280 px) centred in the 500 px view.
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    await host.showDiff(diffReq('a.txt'));
    expect(m().scrollTop).toBe(2270.5 - 250);
    expect(m().setPosition).toHaveBeenLastCalledWith({ lineNumber: 120, column: 1 });
    // A deletion only: Monaco reports the line above it. Its removed lines (the original side's
    // 150-152, 2831-2888 px) are the change; the cursor goes to the line below them.
    state.lineChanges = [{ originalStartLineNumber: 150, originalEndLineNumber: 152, modifiedStartLineNumber: 149, modifiedEndLineNumber: 0 }];
    await host.showDiff(diffReq('b.txt', 'plaintext', { mode: 'split', ignoreWhitespace: false, wordWrap: false }));
    expect(m().scrollTop).toBe(2859.5 - 250);
    expect(m().setPosition).toHaveBeenLastCalledWith({ lineNumber: 150, column: 1 });
    // Once per presentation: a prefs change keeps the place.
    const kept = m().scrollTop;
    host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: false });
    expect(m().scrollTop).toBe(kept);
    // Hunk too.
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    await host.showDiff(diffReq('c.txt', 'plaintext', { mode: 'hunk', ignoreWhitespace: false, wordWrap: false }));
    expect(m().scrollTop).toBe(2270.5 - 250);
    // Whole on the first screen (500 px, 19 px lines: lines 1-26): at the top.
    state.lineChanges = [{ originalStartLineNumber: 25, originalEndLineNumber: 26, modifiedStartLineNumber: 25, modifiedEndLineNumber: 26 }];
    await host.showDiff(diffReq('d.txt'));
    expect(m().scrollTop).toBe(0);
    expect(m().setPosition).toHaveBeenLastCalledWith({ lineNumber: 25, column: 1 });
    // One line further, it would be cut: centred.
    state.lineChanges = [{ originalStartLineNumber: 26, originalEndLineNumber: 27, modifiedStartLineNumber: 26, modifiedEndLineNumber: 27 }];
    await host.showDiff(diffReq('e.txt'));
    expect(m().scrollTop).toBe(494 - 250);
    // No change: nothing moves the cursor.
    const moves = m().setPosition.mock.calls.length;
    state.lineChanges = [];
    await host.showDiff(diffReq('f.txt'));
    expect(m().scrollTop).toBe(0);
    expect(m().setPosition).toHaveBeenCalledTimes(moves);
  });

  it("the open's place is held through late relayouts (zones, wrapped lines, the editor's size) until the user takes over", async () => {
    const { host, state } = await fresh();
    const el = document.createElement('div');
    host.attachDiff(el);
    const { modified: m, original: o } = state.diffs[0];
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    await host.showDiff(diffReq('a.txt'));
    const flush = () => new Promise<void>((r) => setTimeout(r, 0));
    await flush(); // the new model's onDidUpdateDiff
    const centred = () => m.scrollTop + 250 === m.getTopForLineNumber(120) + 9.5;
    expect(centred()).toBe(true);
    // A zone lands above the change (Monaco's restore keeps the top line: the change moves down).
    // The original side is laid out level with it, as Monaco aligns the two.
    m.zones = o.zones = [{ after: 50, height: 57 }];
    m.sizeListeners.forEach((l) => l({}));
    await flush();
    expect(centred()).toBe(true);
    // Lines above it wrap later still, and Monaco moves the view itself.
    m.heights = o.heights = { 60: 38, 61: 38 };
    m.scrollTop += 7;
    m.scrollListeners.forEach((l) => l({ scrollTopChanged: true }));
    await flush();
    expect(centred()).toBe(true);
    // The user takes over (a wheel): a later relayout is Monaco's alone.
    el.firstElementChild!.dispatchEvent(new Event('wheel', { bubbles: true }));
    m.zones = o.zones = [{ after: 50, height: 114 }];
    m.sizeListeners.forEach((l) => l({}));
    await flush();
    expect(centred()).toBe(false);
  });

  it("a save's reload keeps its view: no jump to the first change, and nothing held", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const m = state.diffs[0].modified;
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    await host.showDiff(diffReq('a.txt'));
    host.keepViewOnNextShow();
    await host.showDiff({ ...diffReq('a.txt'), modified: 'edited\n'.repeat(200) });
    expect(state.diffs[0].restoreViewState).toHaveBeenCalledWith({ saved: true });
    // The fake's restore doesn't scroll: the new model's top stays, and a relayout doesn't reveal.
    expect(m.scrollTop).toBe(0);
    m.sizeListeners.forEach((l) => l({}));
    await new Promise<void>((r) => setTimeout(r, 0));
    expect(m.scrollTop).toBe(0);
  });

  it("a save's reload keeps the modified side's model: what's typed after the save, or while the pair computes, stays, and it never goes read-only", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const d = state.diffs[0];
    await host.showDiff(diffReq('a.txt'));
    host.setModifiedEditable(true);
    const held = d.createViewModel.mock.results[0].value.model.modified;
    // Typed and saved; typed on after the save, before its reload shows.
    held.text = 'saved\n';
    host.keepViewOnNextShow();
    held.text = 'saved\nmore';
    d.updateOptions.mockClear();
    d.modified.updateOptions.mockClear();
    state.diffAutoUpdate = false;
    const shown = host.showDiff({ ...diffReq('a.txt'), modified: 'saved\n' });
    await new Promise<void>((r) => setTimeout(r, 0));
    const readOnly = expect.objectContaining({ readOnly: true });
    expect(d.updateOptions).not.toHaveBeenCalledWith(readOnly);
    expect(d.modified.updateOptions).not.toHaveBeenCalledWith(readOnly);
    const vm = d.createViewModel.mock.results[1].value;
    vm.finish();
    await shown;
    expect(vm.model.modified).toBe(held);
    expect(held.dispose).not.toHaveBeenCalled();
    expect(host.modifiedText()).toBe('saved\nmore');
    // Nor does a prefs change.
    host.setDiffPrefs({ ...prefs, mode: 'split' });
    expect(d.updateOptions).not.toHaveBeenCalledWith(readOnly);
    // Text the editor never held (a change on disk, a Reload) replaces it, read-only meanwhile.
    state.diffAutoUpdate = true;
    await host.showDiff({ ...diffReq('a.txt'), modified: 'changed outside\n' });
    expect(d.modified.updateOptions).toHaveBeenCalledWith({ readOnly: true });
    expect(held.dispose).toHaveBeenCalled();
    expect(host.modifiedText()).toBe('changed outside\n');
  });

  it("a diff opened at a line (a note's file:line) centres that line, not the first change, the cursor on it in its side; held through relayouts", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const { modified: m, original: o } = state.diffs[0];
    const flush = () => new Promise<void>((r) => setTimeout(r, 0));
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    // New line 92 (1729-1748 px) centred in the 500 px view.
    await host.showDiff({ ...diffReq('a.txt'), line: { side: 'modified', line: 92 } });
    await flush();
    expect(m.scrollTop).toBe(1738.5 - 250);
    expect(m.setPosition).toHaveBeenLastCalledWith({ lineNumber: 92, column: 1 });
    // A zone lands above it later: the line stays centred.
    m.zones = o.zones = [{ after: 50, height: 57 }];
    m.sizeListeners.forEach((l) => l({}));
    await flush();
    expect(m.scrollTop).toBe(1738.5 + 57 - 250);
    m.zones = o.zones = [];
    // An old line (Split's left side), in a deletion: the cursor goes to the original side.
    state.lineChanges = [{ originalStartLineNumber: 150, originalEndLineNumber: 152, modifiedStartLineNumber: 149, modifiedEndLineNumber: 0 }];
    const moves = m.setPosition.mock.calls.length;
    await host.showDiff({ ...diffReq('b.txt', 'plaintext', { mode: 'split', ignoreWhitespace: false, wordWrap: false }), line: { side: 'original', line: 151 } });
    expect(m.scrollTop).toBe(2859.5 - 250);
    expect(o.setPosition).toHaveBeenLastCalledWith({ lineNumber: 151, column: 1 });
    expect(m.setPosition).toHaveBeenCalledTimes(moves);
    // Past the file's end (it changed since the note): its last line.
    await host.showDiff({ ...diffReq('c.txt'), line: { side: 'modified', line: 900 } });
    expect(m.setPosition).toHaveBeenLastCalledWith({ lineNumber: 201, column: 1 });
    // Without a line, a new diff opens at its first change again.
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    await host.showDiff(diffReq('d.txt'));
    expect(m.scrollTop).toBe(2270.5 - 250);
    expect(m.setPosition).toHaveBeenLastCalledWith({ lineNumber: 120, column: 1 });
  });

  it("a diff opened at a range (a note's file:start-end) selects its lines in its side, the cursor on the first, the range centred; held through relayouts", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const { modified: m, original: o } = state.diffs[0];
    const flush = () => new Promise<void>((r) => setTimeout(r, 0));
    state.lineChanges = [{ originalStartLineNumber: 120, originalEndLineNumber: 120, modifiedStartLineNumber: 120, modifiedEndLineNumber: 120 }];
    // New lines 100-105 (1881-1995 px) centred in the 500 px view; "a.txt new" ends at column 10.
    await host.showDiff({ ...diffReq('a.txt'), line: { side: 'modified', line: 100, end: 105 } });
    await flush();
    expect(m.scrollTop).toBe(1938 - 250);
    expect(m.setSelection).toHaveBeenLastCalledWith({ selectionStartLineNumber: 105, selectionStartColumn: 10, positionLineNumber: 100, positionColumn: 1 });
    // A zone lands above it later: the range stays centred.
    m.zones = o.zones = [{ after: 50, height: 57 }];
    m.sizeListeners.forEach((l) => l({}));
    await flush();
    expect(m.scrollTop).toBe(1938 + 57 - 250);
    m.zones = o.zones = [];
    // Taller than the view: its first line at the top, below three lines of context.
    await host.showDiff({ ...diffReq('b.txt'), line: { side: 'modified', line: 10, end: 80 } });
    expect(m.scrollTop).toBe(171 - 57);
    expect(m.setSelection).toHaveBeenLastCalledWith(expect.objectContaining({ selectionStartLineNumber: 80, positionLineNumber: 10 }));
    // Old lines (Split's left side), in a deletion: selected in the original side.
    state.lineChanges = [{ originalStartLineNumber: 150, originalEndLineNumber: 152, modifiedStartLineNumber: 149, modifiedEndLineNumber: 0 }];
    const selections = m.setSelection.mock.calls.length;
    await host.showDiff({ ...diffReq('c.txt', 'plaintext', { mode: 'split', ignoreWhitespace: false, wordWrap: false }), line: { side: 'original', line: 150, end: 152 } });
    expect(m.scrollTop).toBe(2859.5 - 250);
    expect(o.setSelection).toHaveBeenLastCalledWith({ selectionStartLineNumber: 152, selectionStartColumn: 10, positionLineNumber: 150, positionColumn: 1 });
    expect(m.setSelection).toHaveBeenCalledTimes(selections);
    // Past the file's end (it changed since the note): to its last line.
    await host.showDiff({ ...diffReq('d.txt'), line: { side: 'modified', line: 195, end: 900 } });
    expect(m.setSelection).toHaveBeenLastCalledWith(expect.objectContaining({ selectionStartLineNumber: 201, positionLineNumber: 195 }));
  });

  it('Next/Previous change go by the scroll: on from the change the view was put on, else from the centre line', async () => {
    const { host, state } = await fresh();
    const el = document.createElement('div');
    host.attachDiff(el);
    const m = state.diffs[0].modified;
    const at = (line: number) => ({ originalStartLineNumber: line, originalEndLineNumber: line, modifiedStartLineNumber: line, modifiedEndLineNumber: line });
    state.lineChanges = [at(30), at(100), at(190)];
    await host.showDiff(diffReq('a.txt'));
    const centredOn = (line: number) => m.scrollTop + 250 === m.getTopForLineNumber(line) + 9.5;
    const cursor = () => (m.setPosition.mock.lastCall?.[0] as { lineNumber: number }).lineNumber;
    expect(centredOn(30)).toBe(true);
    // Opened on the first change: Next is the second.
    host.goToChange('next');
    expect(centredOn(100)).toBe(true);
    expect(cursor()).toBe(100);
    host.goToChange('next');
    expect(centredOn(190)).toBe(true);
    host.goToChange('previous');
    expect(centredOn(100)).toBe(true);
    // The user scrolls back to the top: Next is the first change below the centre line.
    const scrollTo = (top: number) => {
      el.firstElementChild!.dispatchEvent(new Event('wheel', { bubbles: true }));
      m.scrollTop = top;
    };
    scrollTo(0);
    host.goToChange('next');
    expect(centredOn(30)).toBe(true);
    expect(cursor()).toBe(30);
    // To the end: Previous is the last change above the centre line, not one before the cursor.
    scrollTo(3781);
    host.goToChange('previous');
    expect(centredOn(190)).toBe(true);
    // Between changes 1 and 2 (the centre at line 140): Next is 190, Previous 100.
    scrollTo(m.getTopForLineNumber(140) - 250);
    host.goToChange('next');
    expect(centredOn(190)).toBe(true);
    scrollTo(m.getTopForLineNumber(140) - 250);
    host.goToChange('previous');
    expect(centredOn(100)).toBe(true);
    // Past the last, it wraps to the first.
    host.goToChange('next');
    host.goToChange('next');
    expect(centredOn(30)).toBe(true);
  });

  it("a mode switch that keeps a line, not the change, isn't on that change any more, even at the same scroll", async () => {
    const { host, state } = await fresh();
    const el = document.createElement('div');
    host.attachDiff(el);
    const m = state.diffs[0].modified;
    const at = (line: number) => ({ originalStartLineNumber: line, originalEndLineNumber: line, modifiedStartLineNumber: line, modifiedEndLineNumber: line });
    // Hunk shows its first change on the first screen: the view opens at the top.
    state.lineChanges = [at(25), at(100)];
    await host.showDiff(diffReq('a.txt', 'plaintext', { mode: 'hunk', ignoreWhitespace: false, wordWrap: false }));
    expect(m.scrollTop).toBe(0);
    // A click, then Inline, where the change is further down (the fake's layout doesn't change, so
    // the place kept is the top). Next goes to the first change below the centre line.
    el.firstElementChild!.dispatchEvent(new Event('pointerdown', { bubbles: true }));
    state.lineChanges = [at(40), at(100)];
    host.setDiffPrefs(prefs);
    host.goToChange('next');
    expect(m.setPosition).toHaveBeenLastCalledWith({ lineNumber: 40, column: 1 });
  });

  it("Hunk mode's header rows are laid out with the diff, before it renders; Inline and Split have none", async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    const placed = vi.fn();
    let release!: (z: { after: number }[]) => void;
    const zones = new Promise<{ after: number }[]>((r) => { release = r; });
    const hunk = { mode: 'hunk', ignoreWhitespace: false, wordWrap: false } as const;
    const shown = host.showDiff({ ...diffReq('a.txt', 'plaintext', hunk), hunkZones: { zones, placed } });
    // The diff waits for its rows: nothing is attached until they're in.
    await new Promise((r) => setTimeout(r, 0));
    expect(state.diffs[0].setModel).not.toHaveBeenCalled();
    release([{ after: 1 }, { after: 16 }]);
    await shown;
    const mod = state.diffs[0].modified;
    const rows = [...mod.apiZones.values()];
    expect(rows.map((z) => [z.after, z.height, z.renderedFirst])).toEqual([[1, 24, false], [16, 24, false]]);
    // After Monaco's own zones at the same line (the "N hidden lines" bar).
    expect(rows.every((z) => (z.ordinal ?? 0) > 10000)).toBe(true);
    const nodes = placed.mock.lastCall?.[0] as HTMLElement[];
    expect(nodes.map((n) => [n.className, n.parentElement?.className])).toEqual([['hunk-row', 'hunk-zone'], ['hunk-row', 'hunk-zone']]);
    expect(nodes[0].parentElement?.style.minWidth).toBe('786px');
    // Inline and Split: no rows between lines; back in Hunk, they're laid out again.
    host.setDiffPrefs({ ...hunk, mode: 'split' });
    expect(mod.apiZones.size).toBe(0);
    expect(placed).toHaveBeenLastCalledWith([]);
    host.setDiffPrefs(hunk);
    expect(mod.apiZones.size).toBe(2);
    expect(placed.mock.lastCall?.[0]).toHaveLength(2);
    // A show without rows (another diff) clears them.
    await host.showDiff(diffReq('b.txt', 'plaintext', hunk));
    expect(mod.apiZones.size).toBe(0);
  });

  it('review cards: laid with the diff before it renders, its own file only, in a layer beside the editor; Split moves an old-side card to the old editor', async () => {
    const { host, state } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    const placed = vi.fn();
    host.setReviewZones({ path: 'a.txt', items: [{ key: 't:1', side: 'modified', line: 4, startLine: null, stop: true }, { key: 'd:2', side: 'original', line: 9, startLine: null, stop: true }], placed });
    // Outside Monaco's own element (and its key handling): beside it in the view's box.
    expect(box.querySelector(':scope > .review-layer')).not.toBeNull();
    expect(box.querySelector('.monaco-host .review-layer')).toBeNull();
    // Old line 9 was deleted: Inline shows it in the block after new line 8.
    state.lineChanges = [{ originalStartLineNumber: 9, originalEndLineNumber: 9, modifiedStartLineNumber: 8, modifiedEndLineNumber: 0 }];
    await host.showDiff(diffReq('a.txt'));
    const { original, modified } = state.diffs[0];
    expect([...modified.apiZones.values()].map((z) => [z.after, z.renderedFirst, (z.ordinal ?? 0) > 10001])).toEqual([[4, false, true], [8, false, true]]);
    expect([...(placed.mock.lastCall?.[0] as Map<string, HTMLElement>).keys()]).toEqual(['t:1', 'd:2']);
    host.setDiffPrefs({ ...prefs, mode: 'split' });
    expect([...modified.apiZones.values()].map((z) => z.after)).toEqual([4]);
    expect([...original.apiZones.values()].map((z) => z.after)).toEqual([9]);
    // Another file: none of these cards.
    await host.showDiff(diffReq('b.txt'));
    expect(modified.apiZones.size + original.apiZones.size).toBe(0);
    expect(host.goToReviewZone('next')).toBeNull();
    host.setReviewZones(null);
  });

  it('no review: its layer, zones and listeners leave the shared editor, so later diffs carry none of it; the next review brings them back', async () => {
    const { host, state } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    await host.showDiff(diffReq('a.txt'));
    const { original, modified } = state.diffs[0];
    const listening = () => original.layoutListeners.size + modified.layoutListeners.size;
    const before = listening();
    host.setReviewZones({ path: 'a.txt', items: [{ key: 't:1', side: 'modified', line: 4, startLine: null, stop: true }], placed: vi.fn() });
    expect(box.querySelector(':scope > .review-layer')).not.toBeNull();
    expect(modified.apiZones.size).toBe(1);
    expect(listening()).toBe(before + 2);
    host.setReviewZones(null);
    expect(box.querySelector('.review-layer')).toBeNull();
    expect(modified.apiZones.size).toBe(0);
    expect(listening()).toBe(before);
    // Another diff (a commit's), then another review.
    await host.showDiff(diffReq('b.txt'));
    expect(box.querySelector('.review-layer')).toBeNull();
    host.setReviewZones({ path: 'b.txt', items: [{ key: 't:2', side: 'modified', line: 1, startLine: null, stop: true }], placed: vi.fn() });
    expect(box.querySelector(':scope > .review-layer')).not.toBeNull();
    expect(modified.apiZones.size).toBe(1);
    host.setReviewZones(null);
  });

  it('review cards hide and show with the diff they are over: re-attached for another diff, they wait for it too', async () => {
    const { host } = await fresh();
    const first = document.createElement('div');
    host.attachDiff(first);
    await host.showDiff(diffReq('a.txt'));
    host.setReviewZones({ path: 'a.txt', items: [], placed: vi.fn() });
    host.detachDiff(first);
    const second = document.createElement('div');
    const b = { ...diffReq('a.txt'), modified: 'another commit\n' };
    host.attachDiff(second, b);
    const layer = second.querySelector<HTMLElement>(':scope > .review-layer')!;
    expect([layer.style.visibility, layer.hasAttribute('inert')]).toEqual(['hidden', true]);
    await host.showDiff(b);
    expect([layer.style.visibility, layer.hasAttribute('inert')]).toEqual(['', false]);
    host.setReviewZones(null);
  });
});
