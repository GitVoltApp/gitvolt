import { describe, expect, it } from 'vitest';
import type { FileChange } from '../api/gen/FileChange';
import { THEMES } from '../theme/themes';
import { fileMarks, fileRulerColors, fileRulerMarks, folderKind } from './fileRuler';
import { buildRows, matchesFilter, type FileListMode } from './fileTree';

const change = (path: string, status = 'M'): FileChange => ({
  path, oldPath: status === 'R' ? `old/${path}` : null, status, additions: 1, deletions: 0, old: { kind: 'object', oid: 'a'.repeat(40) }, new: { kind: 'object', oid: 'b'.repeat(40) }, submodule: false,
});
const spec = { kind: 'commit' as const, id: 'c'.repeat(40), parent: 0 };
const files = [change('src/b.php'), change('src/c.php', 'T'), change('a.txt', 'A'), change('docs/new.txt', 'R'), change('docs/gone.txt', 'D'), change('lib/x.c', 'U')];
const paths = ['a.txt', 'b.txt', 'docs/gone.txt', 'docs/new.txt', 'docs/same.txt', 'lib/x.c', 'lib/y.c', 'src/a.php', 'src/b.php', 'src/c.php', 'z.txt'];
const rows = (mode: FileListMode, collapsed: string[] = [], query = '') =>
  buildRows({ files: files.filter((f) => matchesFilter(f.path, query)), spec, unchanged: { commit: spec.id, paths: paths.filter((p) => matchesFilter(p, query)) }, mode, sort: 'path', collapsed: new Set(collapsed) });

describe("View all files' ruler marks", () => {
  it("marks each changed file's row in its status icon's kind, none for the unchanged; rows of one kind side by side are one run", () => {
    // a.txt b.txt docs/gone docs/new docs/same lib/x lib/y src/a src/b src/c z.txt
    expect(fileMarks(rows('path'))).toEqual([
      { index: 0, count: 1, kind: 'added' },
      { index: 2, count: 1, kind: 'deleted' },
      { index: 3, count: 1, kind: 'renamed' },
      { index: 5, count: 1, kind: 'conflicted' },
      // M and T are both modified.
      { index: 8, count: 2, kind: 'modified' },
    ]);
  });

  it("a collapsed folder is one mark, its changes' kind; an expanded one leaves it to its rows", () => {
    const tree = rows('tree', ['src', 'lib']);
    const at = (name: string) => tree.findIndex((r) => r.name === name);
    const marks = fileMarks(tree);
    expect(marks).toContainEqual({ index: at('src'), count: 1, kind: 'modified' });
    expect(marks).toContainEqual({ index: at('lib'), count: 1, kind: 'conflicted' });
    expect(marks.some((m) => m.index === at('docs'))).toBe(false);
    expect(marks).toContainEqual({ index: at('gone.txt'), count: 1, kind: 'deleted' });
    // Mixed: modified, unless something in it is conflicted.
    const docs = rows('tree', ['docs']);
    expect(fileMarks(docs)).toContainEqual({ index: docs.findIndex((r) => r.name === 'docs'), count: 1, kind: 'modified' });
    expect(folderKind({ modified: 2, added: 1, deleted: 0, renamed: 0, conflicted: 1 })).toBe('conflicted');
    expect(folderKind({ modified: 0, added: 0, deleted: 0, renamed: 3, conflicted: 0 })).toBe('renamed');
    expect(folderKind({ modified: 0, added: 0, deleted: 0, renamed: 0, conflicted: 0 })).toBeNull();
  });

  it('with a filter, only the rows it leaves', () => {
    // docs/gone.txt docs/new.txt docs/same.txt
    expect(fileMarks(rows('path', [], 'docs/'))).toEqual([{ index: 0, count: 1, kind: 'deleted' }, { index: 1, count: 1, kind: 'renamed' }]);
    expect(fileMarks(rows('path', [], 'same'))).toEqual([]);
  });

  it("puts the runs in the list's px and paints them in the status colours, conflicted on top", () => {
    expect(fileRulerMarks([{ index: 3, count: 2, kind: 'added' }], 30, 24)).toEqual([{ top: 102, height: 48, kind: 'added' }]);
    const def = THEMES['default-dark'];
    const c = fileRulerColors(def);
    expect(c.added).toBe(def.colors['status-added']);
    expect(c.renamed).toBe(def.colors['status-renamed']);
    expect(Object.keys(c).at(-1)).toBe('conflicted');
  });
});
