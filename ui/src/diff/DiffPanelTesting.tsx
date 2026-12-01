import { act, render, screen } from '@testing-library/react';
import { vi } from 'vitest';
import type { BlobPayload } from '../api/gen/BlobPayload';
import type { DiffContentsPayload } from '../api/gen/DiffContentsPayload';
import type { FileChange } from '../api/gen/FileChange';
import type { GraphPayload } from '../api/gen/GraphPayload';
import { Loader } from '../data/loader';
import { Lru } from '../data/lru';
import { useAppEscape } from '../repo/escape';
import { createRepoViewStore, RepoViewContext, useRepoView, type DiffTarget } from '../repo/store';
import { fakeServices } from '../repo/testServices';
import { DiffPanel } from './DiffPanel';

// Tests only: what the DiffPanel test files share. Each mocks the Monaco host and the API itself.

// A binary's hex dumps (hex.tsx): each side's kind and path, so a test can tell which side shows.
export const hexSide = (src: { kind: string }, path: string) => (src.kind === 'absent' ? null : { size: 9, shown: 9, dump: `${src.kind} ${path}\n` });

export const graph: GraphPayload = { rows: [], labels: [], maxLanes: 0, pinnedRefs: [], head: { branch: null, target: null, detached: false, unborn: true }, truncated: false, worktrees: [] };
export const spec = { kind: 'commit' as const, id: 'c'.repeat(40), parent: 0 };
export const blob = (text: string | null, encoding = 'UTF-8', binary = false): BlobPayload => ({ size: text?.length ?? 8, binary, encoding, eol: 'lf', text, hash: null });
export const sized = (p: Partial<BlobPayload>): BlobPayload => ({ size: 10, binary: false, encoding: 'UTF-8', eol: 'lf', text: 'x\n', hash: null, ...p });
export const contents = (old: BlobPayload | null, next: BlobPayload | null, extra: Partial<DiffContentsPayload> = {}): DiffContentsPayload => ({ old, new: next, tooLarge: false, eolOnly: false, image: false, ...extra });
export const change = (path: string, status = 'M'): FileChange => ({ path, oldPath: null, status, additions: 1, deletions: 1, old: { kind: 'object', oid: 'a'.repeat(40) }, new: { kind: 'object', oid: 'b'.repeat(40) }, submodule: false });
export const text = async () => contents(blob('a\n'), blob('b\n'));

export function renderPanel(target: DiffTarget, load: (key: string) => Promise<DiffContentsPayload>) {
  const fetch = vi.fn(load);
  const loader = new Loader(fetch, new Lru<string, DiffContentsPayload>(10));
  const store = createRepoViewStore(1, '/r', graph, fakeServices({ contents: loader }));
  act(() => store.getState().openFile(target));
  // Re-render with the store's target, so File/Diff View switches reach the panel as in RepoView.
  const Connected = () => {
    const diff = useRepoView((s) => s.diff);
    useAppEscape(store); // RepoView's app-wide Esc, which closes the file
    return diff && <DiffPanel target={diff} />;
  };
  const view = render(<RepoViewContext value={store}><Connected /></RepoViewContext>);
  return { store, loader, fetch, view };
}
export const button = (name: string | RegExp) => screen.getByRole('button', { name });
