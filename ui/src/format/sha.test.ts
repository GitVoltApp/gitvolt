import { expect, it } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';
import { SHORT_SHA_LEN, shaLengthOf, shortSha } from './sha';

const ID = '0123456789abcdef0123456789abcdef01234567';

it('one short-SHA length app-wide: 6 hex characters', () => {
  expect(SHORT_SHA_LEN).toBe(6);
  expect(shortSha(ID)).toBe('012345');
});

it('leaves an already-short id as it is', () => {
  expect(shortSha('abc')).toBe('abc');
});

it("the repository's id length: HEAD's, else a commit row's, else SHA-1's", () => {
  const graph = (target: string | null, ...ids: string[]) => ({ head: { target }, rows: ids.map((id) => ({ id })) }) as unknown as GraphPayload;
  expect(shaLengthOf(graph(ID))).toBe(40);
  expect(shaLengthOf(graph('a'.repeat(64)))).toBe(64);
  expect(shaLengthOf(graph(null, 'wip:/r', 'a'.repeat(64)))).toBe(64);
  expect(shaLengthOf(graph(null, 'wip:/r'))).toBe(40);
  expect(shaLengthOf(undefined)).toBe(40);
});
