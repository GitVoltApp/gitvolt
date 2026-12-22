import { describe, expect, it } from 'vitest';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RowPayload } from '../api/gen/RowPayload';
import { commitPipelineText } from './mrText';
import { pipelinesOffered, statusRows } from './pipelines';
import { projectOf } from './testMrs';

const row = (id: string, parents: string[], kind = 'commit') => ({ id, parents, kind }) as unknown as RowPayload;
const label = (over: object) => ({ name: 'x', local: null, remotes: [], tag: false, ...over }) as unknown as RefLabel;

describe('statusRows', () => {
  const rows = [row('wip', ['a'], 'wip'), row('a', ['b']), row('b', ['c']), row('c', ['d']), row('d', ['e']), row('e', [])];
  const labels = new Map([[1, [label({ local: 'refs/heads/topic' })]], [3, [label({ remotes: [{ remote: 'origin' }] })]], [4, [label({ local: 'refs/heads/old' })]]]);

  it('takes the commits a remote of the forge has: the branch tips, or every one', () => {
    expect(statusRows(rows, labels, ['origin'], new Set(), true)).toEqual([false, false, false, true, true, true]);
    expect(statusRows(rows, labels, ['origin'], new Set(), false)).toEqual([false, false, false, true, true, false]);
    expect(statusRows(rows, labels, ['origin'], new Set(['b']), false)).toEqual([false, false, true, true, true, false]);
    expect(statusRows(rows, labels, ['fork'], new Set(), true)).toEqual(rows.map(() => false));
  });
});

describe('pipelinesOffered', () => {
  const remotes = [{ name: 'origin', host: 'gitlab.example.com' }] as never;
  it("before the first poll a remote on an account's host is enough; then the project says", () => {
    const none = { kind: null, project: null };
    expect(pipelinesOffered(none, false, remotes, ['gitlab.example.com:8443'])).toBe(true);
    expect(pipelinesOffered(none, false, remotes, ['github.com'])).toBe(false);
    expect(pipelinesOffered(none, true, remotes, ['gitlab.example.com'])).toBe(false);
    expect(pipelinesOffered({ kind: 'gitlab', project: projectOf() }, true, undefined, [])).toBe(true);
  });
});

describe('commitPipelineText', () => {
  it('says the status and what is known of it', () => {
    expect(commitPipelineText('gitlab', { status: 'success', webUrl: null, name: 'Nightly', source: 'schedule', at: 1000, checks: null }, 1300)).toBe('Pipeline passed · Nightly · schedule · 5 minutes ago');
    expect(commitPipelineText('github', { status: 'failed', webUrl: null, name: null, source: null, at: null, checks: { passed: 3, total: 5 } }, 0)).toBe('Checks failed · 3 of 5 passed');
  });
});
