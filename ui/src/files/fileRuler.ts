import type { RulerMark } from '../diff/mdRuler';
import type { ThemeDef } from '../theme/themes';
import type { FileRow, StatusCounts } from './fileTree';
import { statusKind, type StatusKind } from './StatusIcon';

/** View all files' ruler takes the list's scrollbar lane (`::-webkit-scrollbar`'s width). */
export const FILE_RULER_WIDTH = 10;

/** Rows `index`… (`count` of them, one after another) that changed alike: one mark. */
export interface FileMarkRun { index: number; count: number; kind: StatusKind }

/** A collapsed folder's mark: its changes' kind when they're all one; mixed, conflicted if any
 * is (it needs resolving), else modified. Null when nothing in it changed. */
export function folderKind(c: StatusCounts): StatusKind | null {
  const kinds = (['modified', 'added', 'deleted', 'renamed', 'conflicted'] as const).filter((k) => c[k] > 0);
  if (kinds.length === 0) return null;
  if (kinds.length === 1) return kinds[0]!;
  return c.conflicted > 0 ? 'conflicted' : 'modified';
}

/** The listed rows' marks (View all files' ruler): each changed file's row and each collapsed
 * folder with changes in it; an expanded folder's are its rows'. Rows next to each other of one
 * kind make one run. */
export function fileMarks(rows: readonly FileRow[]): FileMarkRun[] {
  const out: FileMarkRun[] = [];
  rows.forEach((r, index) => {
    const kind = r.kind === 'file' ? (r.change ? statusKind(r.change.status) : null) : r.expanded || !r.counts ? null : folderKind(r.counts);
    if (!kind) return;
    const last = out[out.length - 1];
    if (last && last.kind === kind && last.index + last.count === index) last.count++;
    else out.push({ index, count: 1, kind });
  });
  return out;
}

/** The runs in the list's px (`RulerFrame`'s marks): rows `rowH` high from `rowsTop`. */
export const fileRulerMarks = (runs: readonly FileMarkRun[], rowsTop: number, rowH: number): RulerMark<StatusKind>[] =>
  runs.map((r) => ({ top: rowsTop + r.index * rowH, height: r.count * rowH, kind: r.kind }));

/** The status icons' colours (`--status-*`), conflicted drawn last, on top. */
export function fileRulerColors(def: ThemeDef): Record<StatusKind, string> {
  const c = def.colors;
  return { modified: c['status-modified'], renamed: c['status-renamed'], added: c['status-added'], deleted: c['status-deleted'], conflicted: c['status-conflicted'] };
}
