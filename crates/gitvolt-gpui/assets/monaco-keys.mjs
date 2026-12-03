// Writes src/diff/testdata/monaco-keys.json: where Monaco's own word operations and Home go from each place in some
// fictional lines, with GitVolt's options (`ui/src/diff/options.ts`: the default `wordSeparators`, no segmenter), for
// the native editors' moves (`diff/motion.rs`). Columns are written as UTF-8 bytes. Run from ui/ after an npm install:
// `node ../crates/gitvolt-gpui/assets/monaco-keys.mjs`.
import { writeFileSync } from 'node:fs';

const ui = new URL('file://' + process.cwd() + '/');
const at = (p) => import(new URL(`node_modules/monaco-editor/esm/vs/editor/common/${p}`, ui).href);
const { WordOperations } = await at('cursor/cursorWordOperations.js');
const { MoveOperations } = await at('cursor/cursorMoveOperations.js');
const { getMapForWordSeparators } = await at('core/wordCharacterClassifier.js');
const { USUAL_WORD_SEPARATORS } = await at('core/wordHelper.js');
const { Position } = await at('core/position.js');
const { Selection } = await at('core/selection.js');

const separators = getMapForWordSeparators(USUAL_WORD_SEPARATORS, []);
const groups = [
  ['let total_count = items.len();'],
  ['    foo.bar(baz, qux)  // end', '', '\t\tnext = 1;'],
  ['a  b\t\tc', '  ', 'x->y::z'],
  ['héllo wörld_ça', 'go 👍🏽go!!', 'foo..bar'],
  ['@decorator("str")', 'path/to/file.rs:12', '   '],
  ['end.', '.start', 'a.b.c'],
];

const model = (lines) => ({
  getLineContent: (n) => lines[n - 1],
  getLineMaxColumn: (n) => lines[n - 1].length + 1,
  getLineMinColumn: () => 1,
  getLineCount: () => lines.length,
  getLineFirstNonWhitespaceColumn: (n) => {
    const i = lines[n - 1].search(/[^ \t]/);
    return i < 0 ? 0 : i + 1;
  },
});
const bytes = (line, col) => Buffer.byteLength(line.slice(0, col - 1));
const out = (lines, p) => [p.lineNumber - 1, bytes(lines[p.lineNumber - 1], p.column)];

const words = [];
for (const lines of groups) {
  const m = model(lines);
  lines.forEach((line, i) => {
    for (let col = 1; col <= line.length + 1; col++) {
      // Code points only: Rust's places are on character boundaries.
      const c = line.charCodeAt(col - 2);
      if (col > 1 && c >= 0xd800 && c <= 0xdbff) continue;
      const pos = new Position(i + 1, col);
      const ctx = (wordNavigationType) => ({
        wordSeparators: separators,
        model: m,
        selection: new Selection(i + 1, col, i + 1, col),
        whitespaceHeuristics: true,
        autoClosingDelete: 'never',
        autoClosingBrackets: 'never',
        autoClosingQuotes: 'never',
        autoClosingPairs: { autoClosingPairsOpenByEnd: new Map() },
        autoClosedCharacters: [],
        wordNavigationType,
      });
      const delLeft = WordOperations.deleteWordLeft(ctx(), 0) ?? { startLineNumber: i + 1, startColumn: col };
      const delRight = WordOperations.deleteWordRight(ctx(), 2) ?? { endLineNumber: i + 1, endColumn: col };
      const word = WordOperations.word({ wordSeparators: USUAL_WORD_SEPARATORS, wordSegmenterLocales: [] }, m, null, false, pos);
      const home = MoveOperations.moveToBeginningOfLine({}, m, { position: pos, move: (_s, l, c2) => new Position(l, c2) }, false);
      words.push({
        lines,
        at: [i, bytes(line, col)],
        wordLeft: out(lines, WordOperations.moveWordLeft(separators, m, pos, 1, false)),
        wordRight: out(lines, WordOperations.moveWordRight(separators, m, pos, 2)),
        deleteLeft: out(lines, new Position(delLeft.startLineNumber, delLeft.startColumn)),
        deleteRight: out(lines, new Position(delRight.endLineNumber, delRight.endColumn)),
        word: [bytes(line, word.selection.startColumn), bytes(line, word.selection.endColumn)],
        home: bytes(line, home.column),
      });
    }
  });
}
writeFileSync(new URL('../src/diff/testdata/monaco-keys.json', import.meta.url), JSON.stringify({ words }) + '\n');
console.log(`${words.length} places`);
