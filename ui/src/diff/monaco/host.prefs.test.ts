// @vitest-environment happy-dom
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { fresh, prefs, type FakeState, type FakeCodeEditor } from './hostTesting';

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
  describe('a mode or toggle change keeps the line at the viewport centre there', () => {
    const lines = (n: number) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join('\n') + '\n';
    // 200 lines; lines 150-152 deleted (inline: a 57 px zone after modified line 149).
    const deletion = { originalStartLineNumber: 150, originalEndLineNumber: 152, modifiedStartLineNumber: 149, modifiedEndLineNumber: 0 };
    async function shown(mode: 'inline' | 'split' | 'hunk', ignoreWhitespace = false) {
      const { host, state } = await fresh();
      const el = document.createElement('div');
      host.attachDiff(el);
      state.lineChanges = [deletion];
      await host.showDiff({ path: 'f.txt', original: lines(200), modified: lines(197), language: 'plaintext', prefs: { ...prefs, mode, ignoreWhitespace } });
      const [ed] = state.diffs;
      // Somewhere inside the diff editor's DOM (a scrollbar, a line, the minimap).
      const inside = el.firstElementChild!.appendChild(document.createElement('div'));
      return { host, state, ed, el, inside, m: ed.modified, o: ed.original };
    }
    /** The user, by input: a pointer (scrollbar drags included), the wheel, or a key. */
    const user = (inside: Element, e: Event = new Event('pointerdown', { bubbles: true })) => inside.dispatchEvent(e);
    const centre = (e: FakeCodeEditor) => e.scrollTop + 250;
    const split = { mode: 'split', ignoreWhitespace: false, wordWrap: false } as const;
    const flush = () => new Promise<void>((r) => setTimeout(r, 0));
    const diffDone = (state: FakeState) => [...state.diffs[0].listeners].forEach((l) => l());

    /**
     * What Monaco's DiffEditorWidget does when view zones change (applyViewZones): capture a
     * StableEditorScrollState of the modified editor (its first visible line and the offset into
     * it), change the layout, fire onDidContentSizeChange from inside, then restore the state
     * (scroll so that first visible line keeps its offset). Monaco's own code, not ours: any
     * scroll we make from inside the event is undone by that restore.
     */
    function relayout(m: FakeCodeEditor, change: () => void) {
      const scrollTop = m.scrollTop;
      const contentHeight = m.getContentHeight();
      const first = scrollTop === 0 ? null : (m.getVisibleRanges()[0]?.startLineNumber ?? null);
      const delta = first === null ? 0 : scrollTop - m.getTopForPosition(first);
      change();
      m.sizeListeners.forEach((l) => l({}));
      if (contentHeight === m.getContentHeight() && scrollTop === m.scrollTop) return;
      if (first !== null) (m.setScrollTop as unknown as (top: number) => void)(m.getTopForPosition(first) + delta);
    }

    /**
     * What Monaco's ViewModel does when hidden areas (Hunk's collapsed regions: setHiddenAreas) or
     * line breaks (word wrap: _onConfigurationChanged) change: inside beginEmitViewEvents, change
     * the layout and recover the viewport start (scroll so its first line keeps its offset, unless
     * that line is now hidden). The outgoing events wait for endEmitViewEvents, so the content-size
     * event arrives with the scroll position already moved, by Monaco, not the user.
     */
    function viewModelChange(m: FakeCodeEditor, change: () => void) {
      const contentHeight = m.getContentHeight();
      const first = m.scrollTop === 0 ? null : (m.getVisibleRanges()[0]?.startLineNumber ?? null);
      const delta = first === null ? 0 : m.scrollTop - m.getTopForPosition(first);
      m.collecting = true;
      change();
      if (first !== null && !m.isHidden(first)) (m.setScrollTop as unknown as (top: number) => void)(m.getTopForPosition(first) + delta);
      m.collecting = false;
      if (contentHeight !== m.getContentHeight()) m.sizeListeners.forEach((l) => l({}));
      if (m.pendingScroll) {
        m.pendingScroll = false;
        m.scrollListeners.forEach((l) => l({ scrollTopChanged: true }));
      }
    }

    it('a modified line at the centre stays there, sub-line offset included, whatever the new layout', async () => {
      const { host, ed, m } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) + 5 - 250;
      // Split: an alignment zone above line 50 moves everything below it down.
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => { m.zones = [{ after: 49, height: 57 }]; }));
      host.setDiffPrefs(split);
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(100) + 5);
    });

    it('in a deleted-lines zone, it anchors on the original line (through the original editor) and finds it on the other side', async () => {
      const { host, ed, m, o } = await shown('inline');
      m.zones = [{ after: 149, height: 57 }];
      // 25 px into the zone: original line 151, 6 px down. (The original strip is aligned: its
      // lines 150-152 sit where the modified side's zone is.)
      m.scrollTop = m.getTopForLineNumber(150, true) + 25 - 250;
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => {
        m.zones = [{ after: 20, height: 38 }, { after: 149, height: 57 }]; // Split: filler for the deletion, and an alignment above
        o.zones = [{ after: 20, height: 38 }];
      }));
      host.setDiffPrefs(split);
      await flush();
      expect(centre(m)).toBe(o.getTopForLineNumber(151) + 6);
    });

    it('and back from Split: an original line lands in the inline deleted-lines zone', async () => {
      const { host, ed, m, o } = await shown('split');
      m.zones = [{ after: 149, height: 57 }];
      // In Split the centre falls in the modified side's filler: the original side has line 152.
      m.scrollTop = o.getTopForLineNumber(152) + 3 - 250;
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => {
        m.zones = [{ after: 10, height: 19 }, { after: 149, height: 57 }];
        o.zones = [{ after: 10, height: 19 }];
      }));
      host.setDiffPrefs({ ...split, mode: 'inline' });
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(150, true) + 2 * 19 + 3);
    });

    it('at the very top it stays at the top, at the very bottom at the bottom', async () => {
      const { host, ed, m, inside } = await shown('inline');
      m.scrollTop = 0;
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => { m.zones = [{ after: 0, height: 57 }]; }));
      host.setDiffPrefs(split);
      await flush();
      expect(m.scrollTop).toBe(0);
      user(inside);
      m.scrollTop = m.getScrollHeight() - 500;
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => { m.zones = [{ after: 0, height: 57 }, { after: 100, height: 190 }]; }));
      host.setDiffPrefs({ ...split, mode: 'inline' });
      await flush();
      expect(m.scrollTop).toBe(m.getScrollHeight() - 500);
    });

    it("Ignore whitespace: the recompute's relayout (Monaco restoring its own scroll state) is followed, then the user takes over", async () => {
      const { host, m, state, inside } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
      // The result lands: the view zones change between the viewport's top and its centre, inside
      // Monaco's capture/restore (which keeps the top line, so the centre would move), and then
      // onDidUpdateDiff.
      relayout(m, () => { m.zones = [{ after: 95, height: 95 }]; });
      [...state.diffs[0].listeners].forEach((l) => l());
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
      // The user takes over: a later relayout doesn't pull the view back.
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: false });
      user(inside);
      const mine = m.scrollTop - 400;
      m.scrollTop = mine;
      relayout(m, () => { m.zones = [{ after: 95, height: 95 }, { after: 190, height: 95 }]; });
      [...state.diffs[0].listeners].forEach((l) => l());
      await flush();
      expect(m.scrollTop).toBe(mine);
    });

    it('holds the place for as long as the recompute takes, not a fixed 2 s', async () => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      const { host, m, state } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      await vi.advanceTimersByTimeAsync(5000); // a slow recompute
      relayout(m, () => { m.zones = [{ after: 95, height: 95 }]; }); // between the top and the centre
      [...state.diffs[0].listeners].forEach((l) => l());
      await vi.advanceTimersByTimeAsync(0);
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
      // After the result, only a short hold for late relayouts: past it, a relayout is Monaco's alone.
      await vi.advanceTimersByTimeAsync(2500);
      relayout(m, () => { m.zones = [{ after: 95, height: 190 }]; });
      await vi.advanceTimersByTimeAsync(0);
      expect(centre(m)).not.toBe(m.getTopForLineNumber(100));
      vi.useRealTimers();
    });

    it('showing a new file is not a mode switch: it opens at its own first change, and a held place never pulls it back', async () => {
      const { host, m, state } = await shown('inline');
      // Held: line 100, 3 px down (a recompute pending).
      m.scrollTop = m.getTopForLineNumber(100) + 3 - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      expect(m.scrollTop).toBe(1634);
      // The next file's first change is line 90 (1691-1710 px), centred. Its layout has a zone
      // between 90 and 100, so restoring line 100 would scroll 57 px further.
      state.lineChanges = [{ originalStartLineNumber: 90, originalEndLineNumber: 90, modifiedStartLineNumber: 90, modifiedEndLineNumber: 90 }];
      m.zones = [{ after: 95, height: 57 }];
      await host.showDiff({ path: 'g.txt', original: lines(200), modified: lines(200), language: 'plaintext', prefs: { mode: 'inline', ignoreWhitespace: true, wordWrap: false } });
      expect(m.scrollTop).toBe(1700.5 - 250);
      await flush(); // the new model's onDidUpdateDiff
      m.sizeListeners.forEach((l) => l({}));
      await flush();
      expect(m.scrollTop).toBe(1700.5 - 250);
    });

    it('Ignore whitespace removing the anchored change: the original line maps to its modified line', async () => {
      const { host, m, state } = await shown('inline');
      m.zones = [{ after: 149, height: 57 }];
      m.scrollTop = m.getTopForLineNumber(150, true) + 25 - 250; // original line 151
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      // The recompute finds lines 150-152 equal after all: no change, no zone; original 151 is
      // modified 151 (nothing above it shifts lines).
      state.lineChanges = [];
      (m as unknown as { model: unknown }).model = { getLineCount: () => 200 };
      relayout(m, () => { m.zones = []; });
      [...state.diffs[0].listeners].forEach((l) => l());
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(151) + 6);
    });

    it('Split filler after a modification with more old lines than new anchors on the original side', async () => {
      const { host, ed, m, o, state } = await shown('split');
      // Old 60-63 became new 60: Split pads the modified side after line 60 (3 lines of filler).
      state.lineChanges = [{ originalStartLineNumber: 60, originalEndLineNumber: 63, modifiedStartLineNumber: 60, modifiedEndLineNumber: 60 }];
      m.zones = [{ after: 60, height: 57 }];
      m.scrollTop = o.getTopForLineNumber(62) + 4 - 250;
      // Inline: old 60-63 above new 60; the original strip faces new 60 with a zone after old 63.
      ed.updateOptions.mockImplementationOnce(() => relayout(m, () => { m.zones = [{ after: 59, height: 76 }]; o.zones = [{ after: 63, height: 19 }]; }));
      host.setDiffPrefs({ ...split, mode: 'inline' });
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(60, true) + 2 * 19 + 4);
    });

    it('word wrap: unevenly wrapped deleted lines are found through the original editor, and the late relayout is followed', async () => {
      const { host, m, o, inside } = await shown('inline');
      m.zones = [{ after: 149, height: 57 }];
      m.scrollTop = m.getTopForLineNumber(150, true) + 25 - 250; // original 151, 6/19 down it
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: true });
      // The wrap lands later (Monaco's RunOnceScheduler), through a relayout: old line 151 now
      // wraps to two visual lines (the zone grows to 76 px, and the original strip gets a 19 px
      // wrap zone after 151), and modified line 100 above wraps too (the strip aligns after 100).
      relayout(m, () => {
        m.zones = [{ after: 149, height: 76 }];
        m.heights = { 100: 38 };
        o.zones = [{ after: 100, height: 19 }, { after: 151, height: 19 }];
      });
      await flush();
      // 6/19 of line 151's extent, which is now 38 px.
      expect(centre(m)).toBe(o.getTopForLineNumber(151) + 12);
      // The next deleted line: the uneven wrap above it doesn't throw the count off.
      user(inside);
      m.scrollTop = o.getTopForLineNumber(152) + 5 - 250;
      host.setDiffPrefs({ mode: 'split', ignoreWhitespace: false, wordWrap: true });
      await flush();
      expect(centre(m)).toBe(o.getTopForLineNumber(152) + 5);
    });

    it('Hunk: Monaco maps hidden lines onto the visible line above; each spot of a collapsed view anchors right', async () => {
      // Lines 110-140 collapse behind a 24 px bar after line 109.
      const cases: [string, (m: FakeCodeEditor) => number, (m: FakeCodeEditor) => number][] = [
        // A visible line after the region, 7 px down it.
        ['after', (m) => m.getTopForLineNumber(141) + 7, (m) => m.getTopForLineNumber(141) + 7],
        // The visible line right above the region (the search lands on a hidden line mapped onto it).
        ['above', (m) => m.getTopForLineNumber(109) + 25, (m) => m.getTopForLineNumber(109) + 25],
        // The "N hidden lines" bar: the first line after the region.
        ['bar', (m) => m.getBottomForLineNumber(109) + 12, (m) => m.getTopForLineNumber(141)],
      ];
      for (const [name, at, expected] of cases) {
        const { host, ed, m } = await shown('hunk');
        m.hidden = [[110, 140]];
        m.zones = [{ after: 109, height: 24 }];
        // Line 109 wraps (38 px): its height must come from its own box, not from the (hidden)
        // line after it, which Monaco maps back onto 109.
        m.heights = { 109: 38 };
        expect(m.getTopForLineNumber(125)).toBe(m.getTopForLineNumber(109));
        m.scrollTop = at(m) - 250;
        ed.updateOptions.mockImplementationOnce(() => relayout(m, () => { m.hidden = []; m.zones = []; }));
        host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: false });
        await flush();
        expect(centre(m), name).toBe(expected(m));
      }
    });

    it('Hunk + Ignore whitespace: the collapsed regions change first, Monaco recovering its viewport start, and the place is still kept', async () => {
      // Ignore whitespace on: a whitespace-only change above the viewport is collapsed with the
      // lines around it (20-70, behind a bar after 19).
      const { host, m, state } = await shown('hunk', true);
      m.hidden = [[20, 70]];
      m.zones = [{ after: 19, height: 24 }];
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      const top = m.getVisibleRanges()[0].startLineNumber;
      host.setDiffPrefs({ mode: 'hunk', ignoreWhitespace: false, wordWrap: false });
      // The result: in one transaction the regions split around the change (setHiddenAreas, which
      // recovers the viewport start and emits the content-size event after the scroll), then the
      // view zones change (its deleted lines, and a zone between the top and the centre), then
      // onDidUpdateDiff.
      viewModelChange(m, () => { m.hidden = [[20, 40], [48, 70]]; m.zones = [{ after: 19, height: 24 }, { after: 47, height: 24 }]; });
      expect(m.getVisibleRanges()[0].startLineNumber).toBe(top); // Monaco kept the top line
      relayout(m, () => { m.zones = [{ after: 19, height: 24 }, { after: 43, height: 38 }, { after: 47, height: 24 }, { after: 95, height: 95 }]; });
      diffDone(state);
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
    });

    it("word wrap: Monaco's line-break recovery moves the scroll before its content-size event, and the place is still kept", async () => {
      const { host, m } = await shown('inline');
      m.zones = [{ after: 95, height: 57 }];
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: true });
      // The line breaks land later: line 20, above the viewport, wraps (the viewport start is
      // recovered, inside the view-model change), then the deleted lines between the top and the
      // centre wrap (their zone grows, inside Monaco's own scroll capture/restore).
      viewModelChange(m, () => { m.heights = { 20: 38 }; });
      relayout(m, () => { m.zones = [{ after: 95, height: 114 }]; });
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
    });

    it('a second prefs change while a recompute is pending keeps waiting for it, whatever Monaco scrolled meanwhile', async () => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      const { host, m, state } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      // Monaco moves the view on its own (no input, no event we see), then Word wrap goes on.
      m.scrollTop += 40;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: true });
      await vi.advanceTimersByTimeAsync(5000); // the recompute is slow
      relayout(m, () => { m.zones = [{ after: 95, height: 95 }]; });
      diffDone(state);
      await vi.advanceTimersByTimeAsync(0);
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
      vi.useRealTimers();
    });

    it('Ignore whitespace on and straight off: the place is held until the second result, not just the first', async () => {
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
      const { host, m, state } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: true, wordWrap: false });
      host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: false });
      relayout(m, () => { m.zones = [{ after: 95, height: 95 }]; });
      diffDone(state);
      await vi.advanceTimersByTimeAsync(3000); // the second compute takes longer than the hold
      relayout(m, () => { m.zones = [{ after: 95, height: 190 }]; });
      diffDone(state);
      await vi.advanceTimersByTimeAsync(0);
      expect(centre(m)).toBe(m.getTopForLineNumber(100));
      vi.useRealTimers();
    });

    it('the user takes over by input only: a pointer, the wheel, a key that is not a lone modifier, or Next/Previous change', async () => {
      const { host, m, inside } = await shown('inline');
      // Each relayout grows a zone between the top and the centre by one more line.
      let grown = 0;
      const relayoutAbove = () => relayout(m, () => { m.zones = [{ after: 95, height: 19 * ++grown }]; });
      const kept = async (after: () => void) => {
        m.scrollTop = m.getTopForLineNumber(100) - 250;
        toggle();
        after();
        relayoutAbove();
        await flush();
        return centre(m) === m.getTopForLineNumber(100);
      };
      let wrap = false;
      const toggle = () => host.setDiffPrefs({ mode: 'inline', ignoreWhitespace: false, wordWrap: (wrap = !wrap) });
      const key = (k: string) => () => user(inside, new KeyboardEvent('keydown', { key: k, bubbles: true }));
      expect(await kept(() => {})).toBe(true);
      for (const k of ['Shift', 'Control', 'Alt', 'Meta']) expect(await kept(key(k)), k).toBe(true);
      // A pointer that doesn't scroll (a scrollbar press, a click): the place is the user's now.
      expect(await kept(() => user(inside)), 'pointerdown').toBe(false);
      expect(await kept(() => user(inside, new Event('wheel', { bubbles: true }))), 'wheel').toBe(false);
      expect(await kept(key('PageDown')), 'PageDown').toBe(false);
      expect(await kept(() => host.goToChange('next')), 'goToChange').toBe(false);
      expect(m.setPosition).toHaveBeenLastCalledWith({ lineNumber: 150, column: 1 });
    });

    it('detaching the diff lets the place go', async () => {
      const { host, el, m } = await shown('inline');
      m.scrollTop = m.getTopForLineNumber(100) - 250;
      host.setDiffPrefs(split);
      host.detachDiff(el);
      // A relayout after that is Monaco's alone: its restore keeps the top line, so the new zone
      // between the top and the centre pushes line 100 below the centre.
      relayout(m, () => { m.zones = [{ after: 95, height: 57 }]; });
      await flush();
      expect(centre(m)).toBe(m.getTopForLineNumber(100) - 57);
    });

    it("an old line of a change with more old lines than new: its extent ends with the deleted lines, not Inline's filler for the new ones", async () => {
      // Old 60-63 became new 60. Split pads the modified side with 3 lines after new 60; Inline
      // shows old 60-63 in a zone above new 60, and pads the original strip after old 63 to face
      // new 60 (19 px).
      const change = { originalStartLineNumber: 60, originalEndLineNumber: 63, modifiedStartLineNumber: 60, modifiedEndLineNumber: 60 };
      const inline = (m: FakeCodeEditor, o: FakeCodeEditor) => { m.zones = [{ after: 59, height: 76 }]; o.zones = [{ after: 63, height: 19 }]; };
      const sideBySide = (m: FakeCodeEditor, o: FakeCodeEditor) => { m.zones = [{ after: 60, height: 57 }]; o.zones = []; };
      // Split -> Inline: 9 px into old line 63 (in Split, the modified side's filler).
      {
        const { host, ed, m, o, state } = await shown('split');
        state.lineChanges = [change];
        sideBySide(m, o);
        m.scrollTop = o.getTopForLineNumber(63) + 9 - 250;
        ed.updateOptions.mockImplementationOnce(() => relayout(m, () => inline(m, o)));
        host.setDiffPrefs({ ...split, mode: 'inline' });
        await flush();
        expect(centre(m), 'Split -> Inline').toBe(o.getTopForLineNumber(63) + 9);
      }
      // Inline -> Split: 9 px into old line 63 (in Inline, the deleted-lines zone).
      {
        const { host, ed, m, o, state } = await shown('inline');
        state.lineChanges = [change];
        inline(m, o);
        m.scrollTop = o.getTopForLineNumber(63) + 9 - 250;
        ed.updateOptions.mockImplementationOnce(() => relayout(m, () => sideBySide(m, o)));
        host.setDiffPrefs(split);
        await flush();
        expect(centre(m), 'Inline -> Split').toBe(o.getTopForLineNumber(63) + 9);
      }
    });
  });
});
