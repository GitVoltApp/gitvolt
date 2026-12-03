// The fictional texts the native diff is tested on (crates/gitvolt-gpui/src/diff/testdata/monaco-diffs.json.gz, written
// by crates/gitvolt-gpui/assets/monaco-diffs.mjs), against Monaco's diff as the web computes it (`advanced`, options.ts's
// options). If this fails after a Monaco upgrade, Monaco's diff changed: write the file again (the script, from ui/) and
// see what the native diff's test (`the_changes_are_monacos`) says.
import { readFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { describe, expect, it } from 'vitest';
import { linesDiffComputers } from 'monaco-editor/editor/common/diff/linesDiffComputers';

interface Pair { name: string; old: string; new: string; changes: unknown[]; ignoringWhitespace: unknown[] }
const file = new URL('../../../crates/gitvolt-gpui/src/diff/testdata/monaco-diffs.json.gz', import.meta.url);
const pairs = JSON.parse(gunzipSync(readFileSync(file)).toString()) as Pair[];
const lines = (t: string) => t.split(/\r\n|\r|\n/);

function changes(old: string, nu: string, ignoreTrimWhitespace: boolean) {
  return linesDiffComputers.getDefault().computeDiff(lines(old), lines(nu), { ignoreTrimWhitespace, maxComputationTimeMs: 0, computeMoves: false }).changes
    .map((m) => [m.original.startLineNumber - 1, m.original.endLineNumberExclusive - 1, m.modified.startLineNumber - 1, m.modified.endLineNumberExclusive - 1,
      (m.innerChanges ?? []).map((i) => [i.originalRange.startLineNumber, i.originalRange.startColumn, i.originalRange.endLineNumber, i.originalRange.endColumn,
        i.modifiedRange.startLineNumber, i.modifiedRange.startColumn, i.modifiedRange.endLineNumber, i.modifiedRange.endColumn])]);
}

describe("the native diff's test texts", () => {
  it.each(pairs.map((p) => [p.name, p] as const))('%s: Monaco makes of them what the file says', (_, p) => {
    expect(changes(p.old, p.new, false)).toEqual(p.changes);
    expect(changes(p.old, p.new, true)).toEqual(p.ignoringWhitespace);
  });
});
