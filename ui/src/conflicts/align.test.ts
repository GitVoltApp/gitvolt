import { describe, expect, it } from 'vitest';
import { lineMap, linesOf, ownChanges, project, takenFrom } from './align';
import type { Segment } from './model';

const H = 18;

describe('lineMap and project: corresponding lines stay level', () => {
  const a = ['top', 'x', 'y', 'mid', 'end', ''];
  const b = ['top', 'ins 1', 'ins 2', 'ins 3', 'x', 'y', 'mid', 'changed', 'end', ''];
  const map = lineMap(a, b);

  it('covers both texts in same and changed stretches', () => {
    expect(map).toEqual([
      { a: [0, 1], b: [0, 1], same: true },
      { a: [1, 1], b: [1, 4], same: false },
      { a: [1, 4], b: [4, 7], same: true },
      { a: [4, 4], b: [7, 8], same: false },
      { a: [4, 6], b: [8, 10], same: true },
    ]);
  });

  it('scrolls line for line where they\'re the same, past what one side inserted', () => {
    expect(project(map, 2 * H + 5, H)).toBe(5 * H + 5); // `y`, 5 px in, against `y`
    expect(project(map, 5 * H + 5, H, true)).toBe(2 * H + 5);
    expect(project(map, 0, H)).toBe(0);
    // Inside what only `b` has, `a` stays at the line after it.
    expect(project(map, 2 * H, H, true)).toBe(1 * H);
  });

  it('goes through a changed stretch in proportion', () => {
    const m = lineMap(['a', 'one', 'two', 'z'], ['a', 'uno', 'dos', 'tres', 'cuatro', 'z']);
    expect(project(m, 2 * H, H)).toBe(3 * H); // halfway through two lines, halfway through four
    expect(project(m, 3 * H, H)).toBe(5 * H);
  });

  it('a text\'s lines as an editor counts them, without their \\r', () => {
    expect(linesOf('a\r\nb\n')).toEqual(['a', 'b', '']);
  });
});

describe('ownChanges: each side\'s changes besides its conflicts', () => {
  // Base: top, sep, mid, six, end. Current inserts `ours` after `top` and removes `gone`; Incoming changes `six`; one
  // conflict after `sep`.
  const segments: Segment[] = [
    { kind: 'common', text: 'top\nours\nsep\n' },
    { kind: 'conflict', id: 0, base: ['b\n'], current: ['one\n'], incoming: ['uno\n', 'eins\n'] },
    { kind: 'common', text: 'mid\nsix!\nend\n' },
  ];
  const current = linesOf('top\nours\nsep\none\nmid\nsix\nend\n');
  const incoming = linesOf('top\nsep\nuno\neins\nmid\nsix!\nend\n');

  it('finds Current\'s insertion in Current, Incoming\'s change in Incoming, and not the conflicts', () => {
    expect(ownChanges(current, incoming, takenFrom(segments, 'incoming'))).toEqual([[1, 2]]);
    expect(ownChanges(incoming, current, takenFrom(segments, 'current'))).toEqual([[5, 6]]);
  });

  it('marks lines a side removed as an empty range where they were', () => {
    const withGone = linesOf('top\nsep\nuno\neins\ngone\nmid\nsix!\nend\n');
    const segs: Segment[] = [segments[0], segments[1], { kind: 'common', text: 'mid\nsix!\nend\n' }];
    // Incoming still has `gone`, which Current removed: in Current, before `mid`.
    expect(ownChanges(current, withGone, takenFrom(segs, 'incoming'))).toEqual([[1, 2], [4, 4]]);
  });
});
