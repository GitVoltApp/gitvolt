import { describe, expect, it } from 'vitest';
import type { BulkDeletePlan } from '../api/gen/BulkDeletePlan';
import { bulkCounts, bulkLabel, bulkSummary, buttonLabel, planOf } from './bulkDelete';

export const PLAN: BulkDeletePlan = {
  locals: [
    { branch: 'feature/a', oid: 'a1', check: { status: 'ok' } },
    { branch: 'feature/b', oid: 'b1', check: { status: 'ok' } },
    { branch: 'old/x', oid: 'c1', check: { status: 'unmerged', into: 'main', commits: 2 } },
    { branch: 'main', oid: 'd1', check: { status: 'skipped', why: 'checked out' } },
  ],
  remotes: [
    { remote: 'origin', branch: 'feature/a', lease: 'e1', check: { status: 'ok' } },
    { remote: 'origin', branch: 'main', lease: 'f1', check: { status: 'skipped', why: 'default branch' } },
  ],
};

// GPUI: refs/bulk_delete/tests.rs.
describe('the bulk delete', () => {
  it('the button names the exact action as the boxes change', () => {
    const plan = planOf(PLAN);
    expect(plan.onlyRemote).toBe(false);
    const none = new Set<string>();
    const origin = new Set(['origin']);
    expect(buttonLabel(plan, false, none)).toBe('Delete 2 branches');
    expect(buttonLabel(plan, true, none)).toBe('Delete 3 branches');
    expect(buttonLabel(plan, true, origin)).toBe('Delete 3 branches and 1 on origin');
    expect(bulkCounts(plan)).toBe('3 local branches, 1 on origin · 1 unmerged · 2 skipped');
    expect(bulkLabel(0, [['origin', 2]])).toBe('Delete 2 branches on origin');
    expect(bulkLabel(0, [['origin', 1], ['fork', 3]])).toBe('Delete 1 branch on origin and 3 on fork');
    expect(bulkLabel(7, [['origin', 2], ['fork', 1]])).toBe('Delete 7 branches, 2 on origin and 1 on fork');
    expect(bulkLabel(1, [])).toBe('Delete 1 branch');
    expect(bulkLabel(0, [])).toBe('Nothing to delete');
    expect(planOf({ locals: [], remotes: PLAN.remotes }).onlyRemote).toBe(true);
  });

  it('a partial failure says what failed and why', () => {
    expect(bulkSummary([{ branch: 'a', remote: null, status: 'deleted', message: null }])).toBeNull();
    expect(bulkSummary([
      { branch: 'a', remote: null, status: 'deleted', message: null },
      { branch: 'feature/x', remote: 'origin', status: 'failed', message: 'hook declined' },
      { branch: 'old/b', remote: null, status: 'skipped', message: 'not merged: 2 commits not in main' },
    ])).toBe('Deleted 1 of 3 branches. Failed: origin/feature/x (hook declined). Left: old/b (not merged: 2 commits not in main).');
  });
});
