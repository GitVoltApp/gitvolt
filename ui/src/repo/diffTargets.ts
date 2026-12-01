import type { ContentsRequest } from '../api/client';
import type { DiffSpec } from '../api/gen/DiffSpec';
import type { FileChange } from '../api/gen/FileChange';
import { filesKey } from './services';
import type { DiffTarget } from './storeTypes';

export function targetFor(f: FileChange, spec: DiffSpec): DiffTarget {
  const t: DiffTarget = { key: `${filesKey(spec)}|${f.path}`, path: f.path, oldPath: f.oldPath, status: f.status, old: f.old, new: f.new, view: 'diff' };
  if (f.additions !== null) t.changedLines = f.additions + (f.deletions ?? 0);
  return t;
}

/** An unchanged file from "View all files": File View of `path` at `commit`. */
export function fileViewTarget(path: string, commit: string, spec: DiffSpec): DiffTarget {
  return { key: `${filesKey(spec)}|all|${path}`, path, oldPath: null, status: '', old: { kind: 'absent' }, new: { kind: 'atCommit', commit }, view: 'file' };
}

/** A tracked, unchanged file from the WIP row's "View all files": File View of the
 * working-tree file itself, so it's editable (`isEditableTarget`). */
export function worktreeViewTarget(path: string, worktree: string, spec: DiffSpec): DiffTarget {
  return { key: `${filesKey(spec)}|all|${path}`, path, oldPath: null, status: '', old: { kind: 'absent' }, new: { kind: 'worktree', worktree }, view: 'file' };
}

/** The same file: a path in common, a rename's old one included. */
export const sameFile = (a: DiffTarget, b: DiffTarget) => [a.path, a.oldPath].some((p) => p !== null && (p === b.path || p === b.oldPath));

export const contentsRequest = (t: DiffTarget, force = false): ContentsRequest => ({ path: t.path, old: t.old, new: t.new, force, ...(t.oldPath ? { oldPath: t.oldPath } : {}) });
