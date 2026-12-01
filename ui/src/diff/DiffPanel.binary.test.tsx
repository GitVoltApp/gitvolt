import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { BlobPayload } from '../api/gen/BlobPayload';
import type { FileChange } from '../api/gen/FileChange';
import { fileViewTarget, targetFor } from '../repo/store';
import { spec, blob, sized, contents, change, renderPanel, button, hexSide } from './DiffPanelTesting';
import { DEFAULT_DIFF_PREFS, useDiffPrefs } from './diffPrefs';
import { BINARY_MODE_TIP } from './DiffToolbar';
import '../app/coreActions';
import type { RawBlob } from './hexContents';

const host = vi.hoisted(() => {
  // A binary's hex view (hex.tsx's HexView): what it was asked to show.
  const hexShow = vi.fn((_req: { path: string; file: boolean; old: unknown; new: unknown }) => {});
  return {
  hexShow, hexView: vi.fn((_el: HTMLElement) => ({ show: hexShow, dispose: vi.fn() })),
  attachDiff: vi.fn(), detachDiff: vi.fn(), showDiff: vi.fn(async (_req: { path: string }) => {}), setDiffPrefs: vi.fn(), goToChange: vi.fn(),
  attachFile: vi.fn(), detachFile: vi.fn(), showFile: vi.fn(async () => {}), setFileWordWrap: vi.fn(), focus: vi.fn(), setModifiedEditable: vi.fn(), onModifiedEdit: vi.fn(), modifiedText: vi.fn(() => null), setFileEditable: vi.fn(), onFileEdit: vi.fn(), fileText: vi.fn(() => null), keepViewOnNextShow: vi.fn(), fileScrollTop: vi.fn(() => null), setFileScrollTop: vi.fn(), leaveDiff: vi.fn(), keepDiff: vi.fn((_el: HTMLElement, _next: unknown) => false), keepFile: vi.fn((_el: HTMLElement, _next: unknown) => false),
  setContextMenuHandler: vi.fn(), layout: vi.fn(),
  };
});
vi.mock('./monaco/load', () => ({ loadMonacoHost: async () => host }));
// The header's "Open in…" loads the openers: none here, and no socket to a harness
// (DiffPanel.openIn.test.tsx covers the button).
// A binary's hex dumps (hex.tsx): `hexSide` (DiffPanelTesting.tsx).
const hexDump = vi.hoisted(() => vi.fn());
vi.mock('../api/client', async (actual) => ({ ...(await actual<typeof import('../api/client')>()), api: { listOpeners: async () => [], openIn: async () => null, hexDump } }));

describe('DiffPanel', () => {
  beforeEach(() => {
    localStorage.clear();
    useDiffPrefs.setState({ prefs: DEFAULT_DIFF_PREFS });
    hexDump.mockImplementation(async (_repo: number, r: { path: string; old: { kind: string }; new: { kind: string } }) => ({ old: hexSide(r.old, 'old'), new: hexSide(r.new, 'new'), cap: 262144 }));
  });
  afterEach(() => vi.clearAllMocks());

  it('a binary shows its hex view side by side, with its sizes in the file bar; F7 steps its changes; no view mode', async () => {
    renderPanel(targetFor(change('data.bin'), spec), async () => contents(sized({ binary: true, text: null, size: 9 }), sized({ binary: true, text: null, size: 10 })));
    expect(await screen.findByTestId('binary-summary')).toHaveTextContent('Binary · 9 bytes → 10 bytes');
    await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith({ path: 'data.bin', file: false, old: { size: 9, shown: 9, dump: 'object old\n' }, new: { size: 9, shown: 9, dump: 'object new\n' } }));
    expect(screen.getByTestId('hex-view')).toBeInTheDocument();
    // Not the diff editor: the hex view has editors of its own.
    expect(screen.queryByTestId('text-diff')).toBeNull();
    expect(host.showDiff).not.toHaveBeenCalled();
    expect(screen.queryByTestId('hex-capped')).toBeNull();
    // Always side by side: the view mode is off (the Inline button says why), and so are whitespace and wrapping.
    for (const name of ['Hunk', 'Inline', 'Split']) expect(button(name)).toHaveAttribute('aria-disabled', 'true');
    expect(button('Ignore whitespace')).toBeDisabled();
    expect(button('Word wrap')).toBeDisabled();
    fireEvent.mouseEnter(button('Inline'));
    expect(await screen.findByText(BINARY_MODE_TIP)).toBeInTheDocument();
    fireEvent.mouseLeave(button('Inline'));
    await waitFor(() => expect(button('Next change')).toBeEnabled());
    expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(false);
    await waitFor(() => expect(host.goToChange).toHaveBeenCalledWith('next'));
  });

  it('hex dumps loaded with the contents show at once, header and body together (no second load)', async () => {
    const a = targetFor(change('a.txt'), spec);
    const b = targetFor(change('pre.bin'), spec);
    const hex = { old: { size: 9, shown: 9, dump: 'pre old\n' }, new: { size: 10, shown: 10, dump: 'pre new\n' }, cap: 262144 };
    const { store } = renderPanel(a, async (k) => (k.includes('pre.bin') ? { ...contents(sized({ binary: true, text: null }), sized({ binary: true, text: null })), hex } : contents(blob('a1\n'), blob('a2\n'))));
    await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt' })));
    act(() => store.getState().openFile(b));
    await waitFor(() => expect(host.hexShow).toHaveBeenLastCalledWith({ path: 'pre.bin', file: false, old: hex.old, new: hex.new }));
    // Shown in the render that presents it: the header names it already, nothing waits.
    expect(screen.getByTestId('diff-path')).toHaveTextContent('pre.bin');
    expect(screen.queryByTestId('text-diff')).toBeNull();
    expect(hexDump).not.toHaveBeenCalled();
  });

  it('a failed load shows an alert, and so does a failed hex dump', async () => {
    const { view } = renderPanel(targetFor(change('gone.txt'), spec), async () => { throw new Error('object not found'); });
    expect(await screen.findByRole('alert')).toHaveTextContent('object not found');
    view.unmount();
    hexDump.mockRejectedValueOnce(new Error('cat-file failed'));
    renderPanel(targetFor(change('broken.bin'), spec), async () => contents(sized({ binary: true, text: null }), sized({ binary: true, text: null })));
    expect(await screen.findByRole('alert')).toHaveTextContent('cat-file failed');
  });

  it('an added binary shows its one side and reads "(added)"; File View shows that side', async () => {
    renderPanel(targetFor({ ...change('new.bin', 'A'), old: { kind: 'absent' } }, spec), async () => contents(null, sized({ binary: true, text: null, size: 2048 })));
    expect(await screen.findByTestId('binary-summary')).toHaveTextContent('Binary · 2 KB (added)');
    expect(screen.getByTestId('binary-summary')).not.toHaveTextContent('—');
    const added = { size: 9, shown: 9, dump: 'object new\n' };
    await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith({ path: 'new.bin', file: false, old: null, new: added }));
    fireEvent.click(button('File View'));
    await waitFor(() => expect(host.hexShow).toHaveBeenLastCalledWith({ path: 'new.bin', file: true, old: null, new: added }));
    expect(host.showFile).not.toHaveBeenCalled();
    expect(screen.getByTestId('binary-summary')).toHaveTextContent(/^Binary · 2 KB$/);
  });

  it('a binary past the hex cap says only its start is shown, with the cap the dumps came with', async () => {
    hexDump.mockResolvedValueOnce({ old: { size: 1000, shown: 1000, dump: 'a\n' }, new: { size: 4.2 * 1024 * 1024, shown: 128 * 1024, dump: 'b\n' }, cap: 128 * 1024 });
    renderPanel(targetFor(change('big.bin'), spec), async () => contents(sized({ binary: true, text: null, size: 1000 }), sized({ binary: true, text: null, size: 4.2 * 1024 * 1024 })));
    expect(await screen.findByTestId('hex-capped')).toHaveTextContent('Showing the first 128 KB of 4.2 MB');
  });

  it('a binary of any size goes straight to its hex dump: no large-file prompt, no "too large"', async () => {
    // What the core sends for a 70 MB binary: not `tooLarge` (its first bytes said binary), and its dumps capped.
    const size = 70 * 1024 * 1024;
    const hex = { old: null, new: { size, shown: 262144, dump: '00000000  00 00\n' }, cap: 262144 };
    renderPanel(targetFor({ ...change('huge.bin', 'A'), old: { kind: 'absent' } }, spec), async () => ({ ...contents(null, sized({ binary: true, encoding: '', text: null, hash: null, size })), hex }));
    expect(await screen.findByTestId('hex-capped')).toHaveTextContent('Showing the first 256 KB of 70 MB');
    expect(screen.getByTestId('binary-summary')).toHaveTextContent('Binary · 70 MB (added)');
    await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith({ path: 'huge.bin', file: false, old: null, new: hex.new }));
    expect(screen.queryByText(/Large file|Too large/)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Load anyway' })).toBeNull();
  });

  describe('images', () => {
    const saved = { create: URL.createObjectURL, revoke: URL.revokeObjectURL };
    let urls = 0;
    const create = vi.fn(() => `blob:img-${++urls}`);
    const revoke = vi.fn();
    beforeEach(() => {
      urls = 0;
      URL.createObjectURL = create;
      URL.revokeObjectURL = revoke;
    });
    afterEach(() => {
      URL.createObjectURL = saved.create;
      URL.revokeObjectURL = saved.revoke;
    });
    const png = (size: number): RawBlob => ({ ...sized({ binary: true, encoding: '', text: null, raw: true, size }), bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]) });
    const svg = (body: string): BlobPayload => sized({ text: `<svg>${body}</svg>\n` });
    const layers = () => [...document.querySelectorAll<HTMLImageElement>('img.image-layer')].map((i) => i.alt);

    it('a raster image shows the image diff, not a binary summary; no text-diff controls, and F7 stays off', async () => {
      renderPanel(targetFor(change('logo.png'), spec), async () => contents(png(90), png(100), { image: true }));
      expect(await screen.findByRole('toolbar', { name: 'Image diff options' })).toBeInTheDocument();
      await waitFor(() => expect(layers()).toEqual(['before', 'after']));
      expect(screen.getByTestId('image-size')).toHaveTextContent('90 B → 100 B');
      expect(screen.queryByTestId('binary-summary')).toBeNull();
      expect(screen.queryByTestId('text-diff')).toBeNull();
      // Prev/next, the modes and the toggles don't apply to an image; File/Diff View does.
      for (const name of ['Previous change', 'Next change', 'Hunk', 'Inline', 'Split', 'Ignore whitespace', 'Word wrap']) expect(screen.queryByRole('button', { name })).toBeNull();
      expect(button('File View')).toBeInTheDocument();
      expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(true);
      // Nor Shift+↑/↓, from anywhere.
      expect(fireEvent.keyDown(document.body, { key: 'ArrowDown', shiftKey: true })).toBe(true);
      expect(fireEvent.keyDown(document.body, { key: 'F7' })).toBe(true);
      await Promise.resolve();
      expect(host.goToChange).not.toHaveBeenCalled();
    });

    it('object URLs are built once per file, not on every render, and revoked when the file changes', async () => {
      const { store } = renderPanel(targetFor(change('logo.png'), spec), async () => contents(png(90), png(100), { image: true }));
      await waitFor(() => expect(layers()).toHaveLength(2));
      expect(create).toHaveBeenCalledTimes(2);
      // Re-renders of the panel (focus changes) and of the image diff (a mode switch) reuse the
      // loader's cached contents object, so the URLs stay.
      act(() => store.getState().setFocus('diff'));
      act(() => store.getState().setFocus('files'));
      fireEvent.click(button('Swipe'));
      expect(create).toHaveBeenCalledTimes(2);
      expect(revoke).not.toHaveBeenCalled();
      act(() => store.getState().openFile(targetFor(change('other.png', 'A'), spec)));
      await waitFor(() => expect(create).toHaveBeenCalledTimes(4));
      expect(revoke.mock.calls.map(([u]) => u).sort()).toEqual(['blob:img-1', 'blob:img-2']);
    });

    it("an SVG shows as images, and its Source toggle shows the text diff, with the text diff's controls", async () => {
      renderPanel(targetFor(change('icon.svg'), spec), async () => contents(svg('<rect/>'), svg('<circle/>')));
      await waitFor(() => expect(layers()).toEqual(['before', 'after']));
      expect(screen.queryByTestId('text-diff')).toBeNull();
      expect(host.showDiff).not.toHaveBeenCalled();
      expect(screen.queryByRole('button', { name: 'Hunk' })).toBeNull();
      fireEvent.click(button('Source'));
      expect(await screen.findByTestId('text-diff')).toBeInTheDocument();
      await waitFor(() => expect(host.showDiff).toHaveBeenCalledWith(expect.objectContaining({ path: 'icon.svg', original: '<svg><rect/></svg>\n', modified: '<svg><circle/></svg>\n', language: 'xml' })));
      for (const name of ['Hunk', 'Inline', 'Split', 'Ignore whitespace', 'Word wrap']) expect(button(name)).toBeEnabled();
      await waitFor(() => expect(button('Next change')).toBeEnabled());
      expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(false);
      await waitFor(() => expect(host.goToChange).toHaveBeenCalledWith('next'));
      // Source off again: an image, no text controls.
      fireEvent.click(button('Source'));
      expect(screen.queryByRole('button', { name: 'Hunk' })).toBeNull();
    });

    it("SVG A with Source on, then file B, then back to A: A opens as an image, with no text tools", async () => {
      const a = targetFor(change('a.svg'), spec);
      const b = targetFor(change('b.svg'), spec);
      const { store } = renderPanel(a, async () => contents(svg('<rect/>'), svg('<circle/>')));
      await waitFor(() => expect(layers()).toHaveLength(2));
      fireEvent.click(button('Source'));
      await waitFor(() => expect(button('Next change')).toBeEnabled());
      act(() => store.getState().openFile(b));
      await waitFor(() => expect(screen.getByTestId('diff-path')).toHaveTextContent('b.svg'));
      act(() => store.getState().openFile(a));
      await waitFor(() => expect(screen.getByTestId('diff-path')).toHaveTextContent('a.svg'));
      await waitFor(() => expect(layers()).toHaveLength(2));
      expect(button('Source')).toHaveAttribute('aria-pressed', 'false');
      for (const name of ['Previous change', 'Next change', 'Hunk', 'Inline', 'Split', 'Ignore whitespace', 'Word wrap']) expect(screen.queryByRole('button', { name })).toBeNull();
      host.goToChange.mockClear();
      expect(fireEvent.keyDown(screen.getByRole('region', { name: 'Diff' }), { key: 'F7' })).toBe(true);
      await Promise.resolve();
      expect(host.goToChange).not.toHaveBeenCalled();
    });

    it('File View shows the image at that revision only; its SVG source is the file, not a diff', async () => {
      renderPanel(targetFor(change('icon.svg'), spec), async () => contents(svg('<rect/>'), svg('<circle/>')));
      await waitFor(() => expect(layers()).toHaveLength(2));
      fireEvent.click(button('File View'));
      await waitFor(() => expect(layers()).toEqual(['after']));
      // One revision: just its own size, unlabelled.
      expect(screen.getByTestId('image-meta')).not.toHaveTextContent(/—|→|added|deleted/);
      fireEvent.click(button('Source'));
      expect(await screen.findByTestId('file-view')).toBeInTheDocument();
      await waitFor(() => expect(host.showFile).toHaveBeenCalledWith(expect.objectContaining({ path: 'icon.svg', text: '<svg><circle/></svg>\n' })));
      expect(host.showDiff).not.toHaveBeenCalled();
    });

    it('a format change (shot.png → shot.svg) asks with its old path and shows each side as its own type', async () => {
      const rename: FileChange = { ...change('img/shot.svg', 'R'), oldPath: 'img/shot.png' };
      const { fetch } = renderPanel(targetFor(rename, spec), async () => contents(png(90), svg('<rect/>'), { image: true }));
      await waitFor(() => expect(layers()).toEqual(['before', 'after']));
      expect(JSON.parse(fetch.mock.calls[0][0])).toMatchObject({ path: 'img/shot.svg', oldPath: 'img/shot.png' });
      expect((create.mock.calls as unknown as [Blob][]).map(([b]) => b.type)).toEqual(['image/png', 'image/svg+xml']);
    });

    it('a binary SVG side has no image bytes, so it shows as hex', async () => {
      renderPanel(targetFor(change('odd.svg'), spec), async () => contents(svg('<rect/>'), sized({ binary: true, encoding: '', text: null, size: 12 })));
      expect(await screen.findByTestId('binary-summary')).toHaveTextContent('Binary · 10 bytes → 12 bytes');
      await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith(expect.objectContaining({ path: 'odd.svg', file: false })));
      expect(create).not.toHaveBeenCalled();
    });

    it('a raster image has a Hex toggle: its hex diff, with the diff controls', async () => {
      hexDump.mockResolvedValueOnce({ old: { size: 90, shown: 90, dump: 'object old\n' }, new: { size: 300_000, shown: 262144, dump: 'object new\n' }, cap: 262144 });
      renderPanel(targetFor(change('logo.png'), spec), async () => contents(png(90), png(300_000), { image: true }));
      await waitFor(() => expect(layers()).toEqual(['before', 'after']));
      expect(screen.queryByRole('button', { name: 'Source' })).toBeNull();
      fireEvent.click(button('Hex'));
      await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith({ path: 'logo.png', file: false, old: expect.objectContaining({ dump: 'object old\n' }), new: expect.objectContaining({ dump: 'object new\n' }) }));
      expect(button('Next change')).toBeInTheDocument();
      // The image keeps its own sizes; the file bar only says the dump is cut.
      expect(screen.queryByTestId('binary-summary')).toBeNull();
      expect(screen.getByTestId('hex-capped')).toHaveTextContent('Showing the first 256 KB of 293 KB');
    });

    it('an added image in Diff View is labelled "(added)", with no compare modes', async () => {
      renderPanel(targetFor(change('new.png', 'A'), spec), async () => contents(null, png(100), { image: true }));
      await waitFor(() => expect(layers()).toEqual(['after']));
      expect(screen.getByTestId('image-meta')).toHaveTextContent(/100 B \(added\)$/);
      expect(screen.queryByRole('group', { name: 'Image mode' })).toBeNull();
    });

    it('a deleted image in File View shows its last revision', async () => {
      renderPanel(fileViewTarget('gone.png', spec.id, spec), async () => contents(png(90), null, { image: true }));
      await waitFor(() => expect(layers()).toEqual(['before']));
      expect(screen.getByTestId('image-meta')).not.toHaveTextContent(/—|→|added|deleted/);
    });
  });

  describe('media', () => {
    const saved = { create: URL.createObjectURL, revoke: URL.revokeObjectURL };
    let urls = 0;
    beforeEach(() => {
      urls = 0;
      URL.createObjectURL = vi.fn(() => `blob:media-${++urls}`);
      URL.revokeObjectURL = vi.fn();
      vi.spyOn(HTMLMediaElement.prototype, 'canPlayType').mockReturnValue('maybe');
    });
    afterEach(() => {
      URL.createObjectURL = saved.create;
      URL.revokeObjectURL = saved.revoke;
      vi.restoreAllMocks();
    });
    const bytes = (size: number): RawBlob => ({ ...sized({ binary: true, encoding: '', text: null, raw: true, size }), bytes: new Uint8Array([0, 1, 2]) });

    it('audio plays on each side instead of a hex dump, with no text tools; its Hex toggle shows the hex diff with the diff controls', async () => {
      hexDump.mockResolvedValueOnce({ old: { size: 90, shown: 90, dump: 'old\n' }, new: { size: 100, shown: 100, dump: 'new\n' }, cap: 262144 });
      renderPanel(targetFor(change('sounds/bell.ogg'), spec), async () => contents(bytes(90), bytes(100), { media: true }));
      expect(await screen.findByRole('toolbar', { name: 'Media options' })).toBeInTheDocument();
      expect([...document.querySelectorAll('audio')].map((a) => a.getAttribute('aria-label'))).toEqual(['Old audio', 'New audio']);
      expect(screen.getByTestId('media-meta')).toHaveTextContent('90 B → 100 B');
      expect(screen.queryByTestId('binary-summary')).toBeNull();
      expect(host.hexShow).not.toHaveBeenCalled();
      for (const name of ['Previous change', 'Next change', 'Hunk', 'Ignore whitespace']) expect(screen.queryByRole('button', { name })).toBeNull();
      fireEvent.click(button('Hex'));
      await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith(expect.objectContaining({ path: 'sounds/bell.ogg', file: false })));
      expect(button('Next change')).toBeInTheDocument();
    });

    it('File View plays the revision shown: one player, unlabelled', async () => {
      renderPanel(fileViewTarget('clips/intro.webm', spec.id, spec), async () => contents(bytes(90), bytes(100), { media: true }));
      await waitFor(() => expect(document.querySelectorAll('video')).toHaveLength(1));
      expect(document.querySelector('video')!.getAttribute('aria-label')).toBe('Video');
      expect(screen.getByTestId('media-meta')).toHaveTextContent(/^100 B$/);
    });

    it('a video past the 64 MB ceiling shows its capped hex dump, saying it is too large to play', async () => {
      // What the core sends: not `tooLarge` (binary past the ceiling), no bytes, its dumps capped.
      const size = 70 * 1024 * 1024;
      const hex = { old: null, new: { size, shown: 262144, dump: '00000000  00 00\n' }, cap: 262144 };
      renderPanel(targetFor({ ...change('clips/long.mp4', 'A'), old: { kind: 'absent' } }, spec), async () => ({ ...contents(null, sized({ binary: true, encoding: '', text: null, size }), { media: true }), hex }));
      expect(await screen.findByTestId('hex-capped')).toHaveTextContent('Too large to play; showing the first 256 KB as hex');
      await waitFor(() => expect(host.hexShow).toHaveBeenCalledWith(expect.objectContaining({ path: 'clips/long.mp4', new: hex.new })));
      expect(document.querySelector('video')).toBeNull();
    });

    it('a Git LFS pointer side (text) leaves the file to the hex view', async () => {
      const pointer = sized({ text: 'version https://git-lfs.example/spec/v1\n' });
      renderPanel(targetFor(change('song.mp3'), spec), async () => contents(bytes(90), pointer, { media: true }));
      expect(await screen.findByTestId('binary-summary')).toBeInTheDocument();
      expect(document.querySelector('audio')).toBeNull();
    });
  });
});
