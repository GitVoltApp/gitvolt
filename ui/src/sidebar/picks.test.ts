import { describe, expect, it } from 'vitest';
import type { LocalBranch } from '../api/gen/LocalBranch';
import { buildPanels, sectionsOf } from './model';
import { rangePick, resolvePicks, shownPicked, togglePick } from './picks';

const branch = (name: string, isHead = false): LocalBranch => ({ name, fullName: `refs/heads/${name}`, target: name.padEnd(40, '0'), upstream: null, ahead: 0, behind: 0, gone: false, tipTime: 0, summary: '', author: '', isHead, worktree: null, checkedOut: null, pushTarget: null, pushBehind: null, rewritten: null });
const remote = (name: string) => ({ name, fullName: `refs/remotes/origin/${name}`, target: 'r'.repeat(40), tipTime: 0, summary: '', author: '' });
const sections = () => sectionsOf({
  locals: [branch('main', true), branch('dev'), branch('feature/a'), branch('feature/b'), branch('feature/deep/c')],
  remotes: [{ name: 'origin', host: null, hostKind: 'generic', branches: [remote('main'), remote('feature/a')] }],
  worktrees: [], stashes: [], tags: [], submodules: {},
});
// GPUI: sidebar/picks/tests.rs.
describe('the branch panels\' multi-selection', () => {
  it('a toggle takes the anchor along the first time', () => {
    expect(togglePick([], 'a', 'b')).toEqual(['a', 'b']);
    expect(togglePick(['a', 'b'], 'b', 'a')).toEqual(['b']);
    expect(togglePick([], 'c', 'c')).toEqual(['c']);
  });

  it('a range runs in the list\'s order from the anchor, and a picked folder shows what\'s under it', () => {
    const local = buildPanels(sections(), { filter: '', sort: {}, collapsed: new Set() }).find((p) => p.section.id === 'local')!.rows;
    expect(local.map((r) => r.key)).toEqual(['refs/heads/main', 'refs/heads/dev', 'local:feature', 'refs/heads/feature/a', 'refs/heads/feature/b', 'local:feature/deep', 'refs/heads/feature/deep/c']);
    expect(rangePick(local, 'refs/heads/feature/b', 1)).toEqual(['refs/heads/dev', 'local:feature', 'refs/heads/feature/a', 'refs/heads/feature/b']);
    expect(rangePick(local, null, 1)).toEqual(['refs/heads/dev']);
    expect([...shownPicked(local, ['local:feature/deep', 'refs/heads/dev'])].sort()).toEqual([1, 5, 6]);
    expect([...shownPicked(local, ['local:feature'])].sort()).toEqual([2, 3, 4, 5, 6]);
  });

  it('a folder stands for every branch under it that the filter shows', () => {
    const [local, origin] = sections().filter((s) => s.id === 'local' || s.id === 'remote');
    const empty = () => ({ locals: [], remotes: [] });
    expect(resolvePicks(local, ['local:feature', 'refs/heads/dev', 'refs/heads/feature/a'], '', empty()).locals).toEqual(['feature/a', 'feature/b', 'feature/deep/c', 'dev']);
    expect(resolvePicks(origin, ['remote:origin/feature'], '', empty()).remotes).toEqual([{ remote: 'origin', branch: 'feature/a' }]);
    expect(resolvePicks(origin, ['remote:origin'], '', empty()).remotes).toHaveLength(2);
    expect(resolvePicks(local, ['local:feature'], 'deep', empty()).locals).toEqual(['feature/deep/c']);
  });
});
