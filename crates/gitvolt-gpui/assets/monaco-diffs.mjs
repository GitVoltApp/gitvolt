// Writes src/diff/testdata/monaco-diffs.json.gz: fictional pairs of texts and what Monaco's diff (the web UI's,
// `DefaultLinesDiffComputer` with GitVolt's options; `ui/src/diff/options.ts`) makes of them, for the native diff's test (`diff/lines.rs`) and,
// through ui/src/diff/monacoDiffs.test.ts, for Monaco's own after an upgrade. Run from ui/ after an npm install:
// `node ../crates/gitvolt-gpui/assets/monaco-diffs.mjs`.
import { writeFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';

const ui = new URL('file://' + process.cwd() + '/');
const { linesDiffComputers } = await import(new URL('node_modules/monaco-editor/esm/vs/editor/common/diff/linesDiffComputers.js', ui).href);

// A small PRNG, so the texts are the same at every run.
let seed = 0x2545f491;
const next = (n) => {
  seed ^= seed << 13; seed >>>= 0;
  seed ^= seed >>> 17;
  seed ^= seed << 5; seed >>>= 0;
  return seed % n;
};
const pick = (list) => list[next(list.length)];
const words = ['harbour', 'lantern', 'ferry', 'gallery', 'tide', 'quay', 'signal', 'beacon', 'pier', 'dock', 'crane', 'buoy', 'compass', 'rope', 'sail'];

/** Each line kept, changed, dropped or followed by a new one, by chance. */
function edit(lines, make, rate = 10) {
  const out = [];
  for (const l of lines) {
    const r = next(rate);
    if (r === 0) out.push(make());
    else if (r === 1) continue;
    else if (r === 2) out.push(l, make());
    else out.push(l);
  }
  return out;
}

function lockFile(bumped) {
  const out = [];
  for (let i = 0; i < 320; i++) {
    const v = bumped && i % 5 < 2 ? (i % 9) + 1 : i % 9;
    if (bumped && i % 97 === 13) continue;
    out.push('[[package]]', `name = "crate-${words[i % words.length]}-${i}"`, `version = "1.${v}.0"`, 'source = "registry+https://example.invalid/index"', `checksum = "${(i * 7919 + v).toString(16).padStart(64, '0')}"`);
    if (i % 3 === 0) out.push('dependencies = [', ` "crate-${words[(i + 1) % words.length]}-${i + 1}",`, ']');
    out.push('');
  }
  if (bumped) out.splice(400, 0, '[[package]]', 'name = "crate-new-arrival"', 'version = "0.1.0"', '');
  return out.join('\n');
}

const fns = [];
for (let i = 0; i < 150; i++) {
  const body = [`fn ${pick(words)}_${i}(x: u32) -> u32 {`, `    let y = x + ${i};`];
  if (i % 4 === 0) body.push('    if y > 10 {', `        return y - ${i % 7};`, '    }');
  body.push('    y', '}', '');
  fns.push(body);
}
function source(changed) {
  if (!changed) return fns.flat().join('\n');
  const list = fns.map((f) => [...f]);
  const moved = list.splice(30, 1)[0];
  list.splice(120, 0, moved);
  return edit(list.flat(), () => `    // ${pick(words)} ${pick(words)}`, 14)
    .map((l, i) => (i % 37 === 5 && l.startsWith('    let') ? '  ' + l : l))
    .join('\n');
}

const rows = ['id,name,port,berths,opened'];
for (let i = 0; i < 1900; i++) rows.push(`${i},${pick(words)} ${pick(words)},${pick(words)},${next(40)},${1900 + next(120)}`);
function csv(changed) {
  if (!changed) return rows.join('\n');
  return edit(rows, () => `${9000 + next(999)},${pick(words)},${pick(words)},${next(40)},${2000 + next(26)}`, 25).join('\n');
}

function jsonLock(changed) {
  const out = ['{', '  "name": "harbour-site",', '  "lockfileVersion": 3,', '  "packages": {'];
  for (let i = 0; i < 260; i++) {
    const v = changed && i % 6 === 0 ? `2.${i % 5}.1` : `1.${i % 5}.0`;
    const sum = ((i * 2654435761) % 4294967296).toString(16).padStart(8, '0').repeat(5) + v;
    out.push(`    "node_modules/${words[i % words.length]}-${i}": {`, `      "version": "${v}",`, `      "resolved": "https://registry.example.invalid/${i}/-/${i}-${v}.tgz",`, `      "integrity": "sha512-${sum}",`, '      "dev": true', '    },');
  }
  out.push('  }', '}');
  return out.join('\n');
}

const notesOld = '---\ntitle: Gallery release notes\nversion: 1.0\ndate: 2026-03-02\ntags: [gallery, spring]\ndraft: true\n---\n\n# Gallery 1.0\n\nThe first hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- A printed ferry timetable\n\n> Opening night is Saturday.';
const notesNew = '---\ntitle: Gallery release notes\nversion: 1.1\ndate: 2026-06-14\ntags: [gallery, summer, night]\ndraft: false\n---\n\n# Gallery 1.1\n\nThe summer hang of the **Harbour Lights** collection.\n\n- Twelve photographs of the harbour\n- Six new night photographs\n- The summer ferry timetable, with fares\n\n| Room | Theme |\n| --- | --- |\n| Main hall | The harbour at dawn |\n| East room | After dark |\n\n> Night walks start on Friday.';
const small = 'fn main() {\n    let a = 1;\n    let b = 2;\n\n    if a > b {\n        go(a);\n    }\n}\n\nfn go(x: u32) {\n    println!("{x}");\n}\n';
const minified = (n) => Array.from({ length: 900 }, (_, i) => `function f${i}(a){return a*${(i * n) % 97}+${i}}`).join(';');
const pairs = [
  ['release notes', notesOld, notesNew],
  ['a function added', small, small.replace('fn go(', 'fn stop() {\n    halt();\n}\n\nfn go(')],
  ['a block indented', small, small.replace('    if a > b {\n        go(a);\n    }', '    {\n        if a > b {\n            go(a);\n        }\n    }')],
  ['two lines swapped', small, small.replace('    let a = 1;\n    let b = 2;', '    let b = 2;\n    let a = 1;')],
  ['whitespace at a line end', small, small.replace('let a = 1;', 'let a = 1;  ').replace('go(a);', '\tgo(a);')],
  ['a blank line moved', small, small.replace('\n\n    if', '\n    if').replace('}\n\nfn go', '}\n\n\nfn go')],
  ['wide characters', 'harbour 🚢 at dawn\nquay 港口 north\nend', 'harbour 🚢🚢 at dusk\nquay 港湾 north\nend'],
  ['CRLF', small.replaceAll('\n', '\r\n'), small.replace('let b = 2;', 'let b = 3;').replaceAll('\n', '\r\n')],
  ['a long minified line', minified(3), minified(5)],
  ['a lock file', lockFile(false), lockFile(true)],
  ['a long source file', source(false), source(true)],
  ['a CSV', csv(false), csv(true)],
  ['a JSON lock file', jsonLock(false), jsonLock(true)],
];

const lines = (t) => t.split(/\r\n|\r|\n/);
const diff = (old, nu, ignoreTrimWhitespace) =>
  linesDiffComputers.getDefault().computeDiff(lines(old), lines(nu), { ignoreTrimWhitespace, maxComputationTimeMs: 0, computeMoves: false }).changes
    .map((m) => [m.original.startLineNumber - 1, m.original.endLineNumberExclusive - 1, m.modified.startLineNumber - 1, m.modified.endLineNumberExclusive - 1,
      (m.innerChanges ?? []).map((i) => [i.originalRange.startLineNumber, i.originalRange.startColumn, i.originalRange.endLineNumber, i.originalRange.endColumn,
        i.modifiedRange.startLineNumber, i.modifiedRange.startColumn, i.modifiedRange.endLineNumber, i.modifiedRange.endColumn])]);
// Each change: its old lines and new lines (0-based, end exclusive), and its runs of changed characters as Monaco's ranges
// (1-based lines and UTF-16 columns), whitespace counted and then ignored.
const out = pairs.map(([name, old, nu]) => ({ name, old, new: nu, changes: diff(old, nu, false), ignoringWhitespace: diff(old, nu, true) }));
writeFileSync(new URL('../src/diff/testdata/monaco-diffs.json.gz', import.meta.url), gzipSync(JSON.stringify(out), { level: 9 }));
console.log(out.map((p) => `${p.name}: ${lines(p.old).length + lines(p.new).length} lines, ${p.changes.length} changes`).join('\n'));
