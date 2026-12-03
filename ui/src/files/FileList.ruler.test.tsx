import { act, cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { FileChange } from '../api/gen/FileChange';
import type { GraphPayload } from '../api/gen/GraphPayload';
import { Loader } from '../data/loader';
import { Lru } from '../data/lru';
import { scrollTopAt } from '../diff/mdRuler';
import { createRepoViewStore, RepoViewContext } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { DEFAULT_DENSITY, DENSITY_METRICS, useDensity } from '../theme/density';
import { useTheme } from '../theme/store';
import { FileList } from './FileList';
import { fileRulerColors } from './fileRuler';
import { useFileListPrefs } from './fileListPrefs';

const change = (path: string, status: string): FileChange => ({
  path, oldPath: status === 'R' ? `old/${path}` : null, status, additions: 1, deletions: 0, old: { kind: 'object', oid: 'a'.repeat(40) }, new: { kind: 'object', oid: 'b'.repeat(40) }, submodule: false,
});
// 200 files, f000…f199; four changed among them.
const paths = Array.from({ length: 200 }, (_, i) => `f${String(i).padStart(3, '0')}.txt`);
const list = { files: [change('f010.txt', 'A'), change('f011.txt', 'A'), change('f100.txt', 'D'), change('f150.txt', 'R')], added: 3, deleted: 1 };
const spec = { kind: 'commit' as const, id: 'c'.repeat(40), parent: 0 };
const graph: GraphPayload = { rows: [], labels: [], maxLanes: 0, pinnedRefs: [], head: { branch: null, target: null, detached: false, unborn: true }, truncated: false, worktrees: [] };
const rowH = DENSITY_METRICS[DEFAULT_DENSITY].fileRowH;
const content = paths.length * rowH;

let fills: { style: string; rect: number[] }[] = [];
beforeEach(() => {
  fills = [];
  useDensity.setState({ density: DEFAULT_DENSITY });
  // jsdom does no layout: the list is 600 px (test-setup.ts) over its rows' height.
  vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockImplementation(function (this: HTMLElement) { return this.classList.contains('file-list-scroll') ? content : 0; });
  const ctx = { fillStyle: '', clearRect: vi.fn(), setTransform: vi.fn(), fillRect(x: number, y: number, w: number, h: number) { fills.push({ style: String(this.fillStyle), rect: [x, y, w, h] }); } };
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function setup() {
  const store = createRepoViewStore(1, '/r', graph, fakeServices({ treeFiles: new Loader(async () => paths, new Lru(2)) }));
  render(<RepoViewContext value={store}><FileList list={list} spec={spec} label="Changed files" allFilesCommit={spec.id} /></RepoViewContext>);
}
const strip = () => document.querySelector<HTMLElement>('.ruler-strip');
const listEl = () => document.querySelector<HTMLElement>('.file-list-scroll')!;

describe("View all files' ruler", () => {
  it('marks where the changes are among the rest, in their status colours, beside the rows; decorative', async () => {
    useFileListPrefs.getState().set({ mode: 'path', sort: 'path', allFiles: true });
    setup();
    // Three runs: the two added side by side, the deleted, the renamed.
    await waitFor(() => expect(strip()).toHaveAttribute('data-marks', '3'));
    expect(strip()).toHaveAttribute('aria-hidden', 'true');
    expect(document.querySelector('.ruler-frame')).toHaveClass('file-ruler', 'ruler-ruled');
    const c = fileRulerColors(useTheme.getState().def);
    const y = (row: number) => Math.floor(row * rowH * (600 / content));
    const deleted = fills.find((f) => f.style === c.deleted)!;
    expect(Math.abs(deleted.rect[1]! - y(100))).toBeLessThanOrEqual(1);
    expect(fills.map((f) => f.style).sort()).toEqual([c.added, c.deleted, c.renamed].sort());
    expect(fills.every((f) => f.rect[2] === 10)).toBe(true);
  });

  it('a click on the strip scrolls the list there', async () => {
    useFileListPrefs.getState().set({ mode: 'path', sort: 'path', allFiles: true });
    setup();
    await waitFor(() => expect(strip()).toHaveAttribute('data-marks', '3'));
    act(() => { strip()!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0, clientY: 400 })); });
    expect(listEl().scrollTop).toBeCloseTo(scrollTopAt(400, 600, content, 600), 0);
    expect(listEl().scrollTop).toBeGreaterThan(0);
  });

  it('only in View all files: the changed files alone have no strip', () => {
    useFileListPrefs.getState().set({ mode: 'path', sort: 'path', allFiles: false });
    setup();
    expect(strip()).toBeNull();
    expect(document.querySelector('.ruler-frame')).not.toHaveClass('file-ruler');
    expect(listEl()).toBeVisible();
  });
});
