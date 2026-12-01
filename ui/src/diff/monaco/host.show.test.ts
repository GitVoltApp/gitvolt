// @vitest-environment happy-dom
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { fresh, diffReq, type FakeViewModel } from './hostTesting';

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
  it('computes the next diff off-screen: the editor gets it only once computed, and the previous one stays until then', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    await host.showDiff(diffReq('a.txt'));
    const ed = state.diffs[0];
    const first = ed.createViewModel.mock.results[0].value;
    expect(ed.setModel).toHaveBeenLastCalledWith(first);
    state.diffAutoUpdate = false;
    const shown = host.showDiff(diffReq('b.txt'));
    await vi.waitFor(() => expect(ed.createViewModel).toHaveBeenCalledTimes(2));
    const next = ed.createViewModel.mock.results[1].value;
    await Promise.resolve();
    // Still computing: the editor keeps the previous diff.
    expect(ed.setModel).toHaveBeenCalledTimes(1);
    expect(first.dispose).not.toHaveBeenCalled();
    next.finish();
    await shown;
    expect(ed.setModel).toHaveBeenCalledTimes(2);
    expect(ed.setModel).toHaveBeenLastCalledWith(next);
    expect(ed.setModel.mock.calls.map(([vm]) => (vm as FakeViewModel).computed)).toEqual([true, true]);
    // Drawn in the same task as the swap: a new model gets a new view, which Monaco would
    // otherwise first paint empty and fill a frame later.
    for (const side of [ed.original, ed.modified]) {
      expect(side.render).toHaveBeenLastCalledWith(true);
      expect(side.render.mock.invocationCallOrder.at(-1)).toBeGreaterThan(ed.setModel.mock.invocationCallOrder.at(-1)!);
    }
    // The previous view model is released after the swap; its models are kept for a show of
    // them again (the model cache below).
    expect(first.dispose).toHaveBeenCalled();
    expect(first.model.original.dispose).not.toHaveBeenCalled();
    expect(first.model.modified.dispose).not.toHaveBeenCalled();
    expect(next.dispose).not.toHaveBeenCalled();
  });

  it("re-attached for another diff, the editor hides the one it still holds until the new one is on screen", async () => {
    const { host, state } = await fresh();
    const first = document.createElement('div');
    host.attachDiff(first);
    const a = diffReq('a.txt');
    await host.showDiff(a);
    host.detachDiff(first);
    // The panel closed, and another commit's file opens in a new one: the editor still holds a.txt.
    const second = document.createElement('div');
    const b = { ...diffReq('a.txt'), modified: 'another commit\n' };
    host.attachDiff(second, b);
    const el = second.firstElementChild as HTMLElement;
    expect(el.style.visibility).toBe('hidden');
    state.diffAutoUpdate = false;
    const shown = host.showDiff(b);
    await vi.waitFor(() => expect(state.diffs[0].createViewModel).toHaveBeenCalledTimes(2));
    await Promise.resolve();
    expect(el.style.visibility).toBe('hidden');
    state.diffs[0].createViewModel.mock.results[1].value.finish();
    await shown;
    expect(el.style.visibility).toBe('');
    // The same diff again (File View -> Diff View): what the editor holds is right, so it shows.
    host.detachDiff(second);
    const third = document.createElement('div');
    host.attachDiff(third, b);
    expect((third.firstElementChild as HTMLElement).style.visibility).toBe('');
  });

  // `visibility: hidden` alone didn't hide it. Monaco's diff editor sets `visibility: visible`
  // on its two inner editors (tied to its accessible diff viewer), and a descendant's own value
  // wins over the inherited one: the old diff stayed painted. Opacity can't be undone below.
  it("the held diff is hidden in a way Monaco's inner editors can't undo: opacity 0, until the next one is on screen", async () => {
    const { host } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    await host.showDiff(diffReq('a.txt'));
    const el = box.firstElementChild as HTMLElement;
    // What Monaco does to its inner editors.
    const inner = el.appendChild(document.createElement('div'));
    inner.style.visibility = 'visible';
    const b = { ...diffReq('a.txt'), modified: 'another commit\n' };
    expect(host.keepDiff(box, b)).toBe(true);
    expect(el.style.opacity).toBe('0');
    await host.showDiff(b);
    expect(el.style.opacity).toBe('');
    expect(el.style.visibility).toBe('');
    // Re-attached elsewhere for another diff, and File View's editor, the same.
    host.detachDiff(box);
    const other = document.createElement('div');
    host.attachDiff(other, { ...b, modified: 'a third\n' });
    expect((other.firstElementChild as HTMLElement).style.opacity).toBe('0');
    const fileBox = document.createElement('div');
    host.attachFile(fileBox);
    await host.showFile({ path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false });
    expect(host.keepFile(fileBox, { path: 'a.txt', text: 'two\n' })).toBe(true);
    expect((fileBox.firstElementChild as HTMLElement).style.opacity).toBe('0');
  });

  // Hidden, the held editor can't be clicked or focused (its inner editors' forced
  // `visibility: visible` would allow both); focus inside it moves to the zone around it.
  it('hidden, the held editor is inert and takes no pointer; focus inside it moves to its zone; shown, both come back', async () => {
    const { host } = await fresh();
    const zone = document.body.appendChild(document.createElement('section'));
    zone.tabIndex = -1;
    zone.dataset.focusZone = 'diff';
    const box = zone.appendChild(document.createElement('div'));
    host.attachDiff(box);
    await host.showDiff(diffReq('a.txt'));
    const el = box.firstElementChild as HTMLElement;
    const input = el.appendChild(document.createElement('textarea'));
    input.focus();
    expect(document.activeElement).toBe(input);
    const b = { ...diffReq('a.txt'), modified: 'another commit\n' };
    host.keepDiff(box, b);
    expect(el.hasAttribute('inert')).toBe(true);
    expect(el.style.pointerEvents).toBe('none');
    expect(document.activeElement).toBe(zone);
    await host.showDiff(b);
    expect(el.hasAttribute('inert')).toBe(false);
    expect(el.style.pointerEvents).toBe('');
    input.focus();
    expect(document.activeElement).toBe(input);
    zone.remove();
  });

  it('a kept panel shown again keeps its editor: keepDiff/keepFile hide what it holds unless it is the next one', async () => {
    const { host, state } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    const a = diffReq('a.txt');
    await host.showDiff(a);
    const el = box.firstElementChild as HTMLElement;
    // Still in its box (the panel was hidden, not unmounted): kept, not attached again.
    expect(host.keepDiff(box, a)).toBe(true);
    expect(el.style.visibility).toBe('');
    const b = { ...diffReq('a.txt'), modified: 'another commit\n' };
    expect(host.keepDiff(box, b)).toBe(true);
    expect(el.style.visibility).toBe('hidden');
    await host.showDiff(b);
    expect(el.style.visibility).toBe('');
    expect(state.diffs).toHaveLength(1);
    // Another box: that one attaches.
    expect(host.keepDiff(document.createElement('div'), b)).toBe(false);
    // File View the same.
    const fileBox = document.createElement('div');
    host.attachFile(fileBox);
    const one = { path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false };
    await host.showFile(one);
    expect(host.keepFile(fileBox, { path: 'a.txt', text: 'two\n' })).toBe(true);
    expect((fileBox.firstElementChild as HTMLElement).style.visibility).toBe('hidden');
    expect(host.keepFile(document.createElement('div'), one)).toBe(false);
    expect(state.files).toHaveLength(1);
  });

  it('a box that left the document with no detach (a kept panel unmounted while hidden) is let go: by the next attach, or releaseDetached', async () => {
    const { host } = await fresh();
    const unobserve = vi.spyOn(ResizeObserver.prototype, 'unobserve');
    const box = () => document.body.appendChild(document.createElement('div'));
    try {
      for (const [attach, name] of [[host.attachDiff.bind(host), 'diff'], [host.attachFile.bind(host), 'file']] as const) {
        // Hidden (its cleanup kept the editor: the box was still in the document), then unmounted:
        // no detach ever runs for it.
        const old = box();
        attach(old);
        old.remove();
        const next = box();
        attach(next);
        expect(unobserve, name).toHaveBeenCalledWith(old);
        expect(next.childElementCount, name).toBe(1);
        // Without a next attach: the view's unmount calls releaseDetached.
        const gone = box();
        attach(gone);
        gone.remove();
        unobserve.mockClear();
        host.releaseDetached();
        expect(gone.childElementCount, name).toBe(0);
        expect(unobserve, name).toHaveBeenCalledWith(gone);
        // A box still in the document (another view's, or a hidden kept one) keeps its editor.
        const shown = box();
        attach(shown);
        host.releaseDetached();
        expect(shown.childElementCount, name).toBe(1);
        shown.remove();
      }
    } finally {
      unobserve.mockRestore();
      document.body.innerHTML = '';
    }
  });

  it('a hidden box (0×0: display none) is never laid out; a shown one is', async () => {
    const { host, state } = await fresh();
    const box = document.createElement('div');
    host.attachDiff(box);
    const size = { w: 0, h: 0 };
    Object.defineProperty(box, 'clientWidth', { get: () => size.w });
    Object.defineProperty(box, 'clientHeight', { get: () => size.h });
    const layout = (state.diffs[0] as unknown as { layout: ReturnType<typeof vi.fn> }).layout;
    layout.mockClear();
    host.layout();
    expect(layout).not.toHaveBeenCalled();
    Object.assign(size, { w: 800, h: 600 });
    host.layout();
    expect(layout).toHaveBeenCalledExactlyOnceWith({ width: 800, height: 600 });
  });

  it('a show that fails un-hides the editor (its error UI shows over it, and a Retry can show into it)', async () => {
    const { host } = await fresh();
    const first = document.createElement('div');
    host.attachDiff(first);
    host.attachFile(document.createElement('div'));
    await host.showDiff(diffReq('a.txt'));
    await host.showFile({ path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false });
    host.detachDiff(first);
    const second = document.createElement('div');
    const b = diffReq('b.php', 'php');
    host.attachDiff(second, b);
    const el = second.firstElementChild as HTMLElement;
    expect(el.style.visibility).toBe('hidden');
    gate.wait = Promise.reject(new Error('grammar failed'));
    gate.wait.catch(() => {});
    await expect(host.showDiff(b)).rejects.toThrow('grammar failed');
    expect(el.style.visibility).toBe('');
    // File View too.
    const file = document.createElement('div');
    const next = { path: 'b.rs', text: 'fn main() {}\n', language: 'rust', wordWrap: false };
    host.attachFile(file, next);
    expect((file.firstElementChild as HTMLElement).style.visibility).toBe('hidden');
    await expect(host.showFile(next)).rejects.toThrow('grammar failed');
    expect((file.firstElementChild as HTMLElement).style.visibility).toBe('');
  });

  it('showFile of the same path and text keeps the model (a save keeps the undo history)', async () => {
    const { host, state } = await fresh();
    host.attachFile(document.createElement('div'));
    const req = { path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false };
    await host.showFile(req);
    await host.showFile(req);
    expect(state.files[0].setModel).toHaveBeenCalledTimes(1);
    await host.showFile({ ...req, text: 'two\n' });
    expect(state.files[0].setModel).toHaveBeenCalledTimes(2);
  });

  it("showFile of the text a save wrote keeps the model, and what was typed after the save", async () => {
    const { host, state } = await fresh();
    host.attachFile(document.createElement('div'));
    const req = { path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false };
    await host.showFile(req);
    const f = state.files[0] as unknown as { model: { text: string }; setModel: ReturnType<typeof vi.fn>; restoreViewState: ReturnType<typeof vi.fn> };
    f.model.text = 'saved\n';
    host.keepViewOnNextShow();
    f.model.text = 'saved\nmore';
    await host.showFile({ ...req, text: 'saved\n' });
    expect(f.setModel).toHaveBeenCalledTimes(1);
    expect(host.fileText()).toBe('saved\nmore');
    // Its place is where the typing left it, not the save's.
    expect(f.restoreViewState).not.toHaveBeenCalled();
  });

  it('re-attached for another file, File View hides the one it still holds until the new one is shown', async () => {
    const { host } = await fresh();
    const first = document.createElement('div');
    host.attachFile(first);
    await host.showFile({ path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false });
    host.detachFile(first);
    const second = document.createElement('div');
    const next = { path: 'a.txt', text: 'two\n', language: 'plaintext', wordWrap: false };
    host.attachFile(second, next);
    const el = second.firstElementChild as HTMLElement;
    expect(el.style.visibility).toBe('hidden');
    await host.showFile(next);
    expect(el.style.visibility).toBe('');
    host.detachFile(second);
    const third = document.createElement('div');
    host.attachFile(third, next);
    expect((third.firstElementChild as HTMLElement).style.visibility).toBe('');
  });

  it('a newer showDiff drops one still computing: never shown, and disposed', async () => {
    const { host, state } = await fresh();
    host.attachDiff(document.createElement('div'));
    state.diffAutoUpdate = false;
    const older = host.showDiff(diffReq('a.txt'));
    await vi.waitFor(() => expect(state.diffs[0].createViewModel).toHaveBeenCalledTimes(1));
    state.diffAutoUpdate = true;
    await host.showDiff(diffReq('b.txt'));
    const [stale, current] = state.diffs[0].createViewModel.mock.results.map((r) => r.value);
    stale.finish();
    await older;
    expect(state.diffs[0].setModel.mock.calls).toEqual([[current]]);
    expect(stale.dispose).toHaveBeenCalled();
    expect(stale.model.original.dispose).toHaveBeenCalled();
    expect(stale.model.modified.dispose).toHaveBeenCalled();
  });

  // ↑/↓ through crlf.txt, data.bin, ünï.txt): crlf.txt's show still computing when its view
  // went (a binary's message replaced it), ünï.txt's view attaches (hiding what the editor holds)
  // and its own show only starts a moment later, in a passive effect. crlf.txt's result landing in
  // between showed it, un-hidden, under ünï.txt's header.
  it("an attach drops a show still in flight: the previous view's diff never lands, un-hidden, under the attaching one", async () => {
    const { host, state } = await fresh();
    const first = document.createElement('div');
    host.attachDiff(first);
    await host.showDiff(diffReq('a.txt'));
    state.diffAutoUpdate = false;
    const older = host.showDiff(diffReq('crlf.txt'));
    await vi.waitFor(() => expect(state.diffs[0].createViewModel).toHaveBeenCalledTimes(2));
    host.detachDiff(first);
    const second = document.createElement('div');
    const next = diffReq('ünï.txt');
    host.attachDiff(second, next);
    const el = second.firstElementChild as HTMLElement;
    expect(el.style.opacity).toBe('0');
    const stale = state.diffs[0].createViewModel.mock.results[1].value;
    stale.finish();
    await older;
    expect(el.style.opacity).toBe('0');
    expect(state.diffs[0].setModel).not.toHaveBeenCalledWith(stale);
    expect(stale.dispose).toHaveBeenCalled();
    state.diffAutoUpdate = true;
    await host.showDiff(next);
    expect(el.style.opacity).toBe('');
    // File View too.
    const box = document.createElement('div');
    host.attachFile(box);
    await host.showFile({ path: 'a.txt', text: 'one\n', language: 'plaintext', wordWrap: false });
    let release!: () => void;
    gate.wait = new Promise<void>((r) => { release = r; });
    const olderFile = host.showFile({ path: 'b.rs', text: 'fn b() {}\n', language: 'rust', wordWrap: false });
    host.detachFile(box);
    const other = document.createElement('div');
    host.attachFile(other, { path: 'c.txt', text: 'three\n' });
    const fileEl = other.firstElementChild as HTMLElement;
    release();
    await olderFile;
    expect(fileEl.style.opacity).toBe('0');
    expect(state.files[0].setModel).not.toHaveBeenCalledWith(expect.objectContaining({ text: 'fn b() {}\n' }));
    await host.showFile({ path: 'c.txt', text: 'three\n', language: 'plaintext', wordWrap: false });
    expect(state.files[0].setModel).toHaveBeenLastCalledWith(expect.objectContaining({ text: 'three\n' }));
    expect(fileEl.style.opacity).toBe('');
  });
});
