/** Monaco's `computeIndentLevel`: a tab goes on to the next multiple of `tab` columns; null for a
 * line of whitespace alone. */
function indentOf(text: string, tab: number): number | null {
  const t = Math.max(1, tab);
  let indent = 0;
  for (const c of text) {
    if (c === ' ') indent++;
    else if (c === '\t') indent = indent - (indent % t) + t;
    else return indent;
  }
  return null;
}

/** A line that only opens a bracket, a line comment after it at most. */
function opensAlone(text: string): boolean {
  const t = text.trim();
  const rest = t.slice(1).trimStart();
  return /^[{([]/.test(t) && (rest === '' || rest.startsWith('//') || rest.startsWith('#'));
}

/** The line that starts the statement line `b`'s lone bracket opens the block of: the nearest one
 * above as indented as it, over lines indented deeper (a declaration's continuation lines), when
 * it reads as one: not a comment, not closing brackets alone (`}`, `},`), not a finished statement. */
function declarationAbove(b: number, indents: (number | null)[], lines: string[]): number | null {
  const at = indents[b];
  if (at === null) return null;
  let p = b - 1;
  while (p >= 0 && (indents[p] === null || indents[p]! > at)) p--;
  if (p < 0 || indents[p] !== at) return null;
  const t = lines[p].trim();
  const declares = !/^[{}()[\],;]*$/.test(t) && !/[;,]$/.test(t) && !['//', '/*', '*', '#'].some((c) => t.startsWith(c));
  return declares ? p : null;
}

/**
 * Where each line's fold ends (0-based), by indentation, as Monaco's without a language service: a
 * line opens one when the next text is indented deeper, and it runs to the last line deeper than
 * it. A block whose `{` stands on a line of its own (PSR-12's classes and functions, Allman's C and
 * C#) is folded from the line above that declares it instead: that's the line sticky scroll pins,
 * and where the fold's arrow sits. The native app's `fold_ends` (diff/model.rs), line for line.
 */
export function foldEnds(lines: string[], tab: number): (number | null)[] {
  const indents = lines.map((l) => indentOf(l, tab));
  const ends: (number | null)[] = lines.map(() => null);
  const below: [number, number][] = [];
  for (let i = lines.length - 1; i >= 0; i--) {
    const indent = indents[i];
    if (indent === null) continue;
    let end: number | null = null;
    while (below.length && below[below.length - 1][0] > indent) {
      const last = below.pop()![1];
      end = end === null ? last : Math.max(end, last);
    }
    ends[i] = end;
    below.push([indent, end ?? i]);
  }
  for (let b = 0; b < lines.length; b++) {
    if (ends[b] === null || !opensAlone(lines[b])) continue;
    const p = declarationAbove(b, indents, lines);
    if (p !== null) [ends[p], ends[b]] = [ends[b], null];
  }
  return ends;
}

/** `foldEnds` as Monaco's folding ranges: 1-based lines, start to end. */
export function foldingRanges(lines: string[], tab: number): { start: number; end: number }[] {
  return foldEnds(lines, tab).flatMap((end, i) => (end === null ? [] : [{ start: i + 1, end: end + 1 }]));
}
