import { CircleSlash, GitBranch } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useModalKeys } from '../app/modalKeys';
import { branchesWord, bulkCounts, buttonLabel, chosen, closeBulkDelete, planRemotes, runBulkDelete, shownName, unmergedCount, unmergedNote, useBulkDelete, type BulkPlan, type Planned } from './bulkDelete';
import type { WriteCtx } from '../write/client';
import './bulkDelete.css';

/** The bulk delete's dialog (`bulkDelete.ts`). Mount it once (AppShell). */
export function BulkDeleteDialog() {
  const open = useBulkDelete((s) => s.open);
  if (!open) return null;
  return <BulkForm key={open.id} ctx={open.ctx} plan={open.plan} />;
}

function BulkForm({ ctx, plan }: { ctx: WriteCtx; plan: BulkPlan }) {
  const remotes = planRemotes(plan);
  const [unmerged, setUnmerged] = useState(false);
  // Only remote branches picked: deleting them is what was asked, so their boxes start ticked.
  const [on, setOn] = useState<ReadonlySet<string>>(() => new Set(plan.onlyRemote ? remotes : []));
  const ref = useModalKeys<HTMLDivElement>(true, closeBulkDelete);
  const cancelRef = useRef<HTMLButtonElement>(null);
  // The keyboard starts on Cancel: Enter alone deletes nothing. After the focus trap's own focus.
  useEffect(() => { cancelRef.current?.focus({ preventScroll: true }); }, []);
  const pick = chosen(plan, unmerged, on);
  const can = pick.locals.length + pick.remotes.length > 0;
  const go = () => {
    if (!can) return;
    closeBulkDelete();
    void runBulkDelete(ctx, pick.locals, pick.remotes, unmerged);
  };
  const flip = (r: string, v: boolean) => setOn((s) => { const n = new Set(s); if (v) n.add(r); else n.delete(r); return n; });
  const locals = plan.branches.filter((b) => !b.remote && b.check.status !== 'skipped');
  const skipped = plan.branches.filter((b) => b.check.status === 'skipped');
  const n = unmergedCount(plan);
  return (
    <div className="modal-backdrop" onPointerDown={closeBulkDelete}>
      <div ref={ref} className="modal bulk-delete" role="dialog" aria-modal="true" aria-labelledby="bulk-delete-title" onPointerDown={(e) => e.stopPropagation()}>
        <h2 id="bulk-delete-title">Delete branches</h2>
        <p className="bulk-counts">{bulkCounts(plan)}</p>
        <div className="bulk-list" aria-label="Branches">
          {locals.length > 0 && <div className="bulk-head">Local</div>}
          {locals.map((b) => <Line key={shownName(b)} b={b} note={unmergedNote(b.check)} kept={b.check.status === 'unmerged' && !unmerged} />)}
          {remotes.map((r) => (
            <div key={r}>
              <div className="bulk-head">On {r}</div>
              {plan.branches.filter((b) => b.check.status === 'ok' && b.remote === r).map((b) => <Line key={shownName(b)} b={b} note={null} kept={!on.has(r)} />)}
            </div>
          ))}
          {skipped.length > 0 && <div className="bulk-head">Skipped</div>}
          {skipped.map((b) => (
            <div key={shownName(b)} className="bulk-line is-skipped">
              <CircleSlash size={12} aria-hidden />
              <span className="bulk-name">{shownName(b)}</span>
              <span className="bulk-why">{b.check.status === 'skipped' ? b.check.why : ''}</span>
            </div>
          ))}
        </div>
        <div className="bulk-options">
          {n > 0 && (
            <label className="modal-check">
              <input type="checkbox" checked={unmerged} onChange={(e) => setUnmerged(e.target.checked)} /> Also delete {n} unmerged {n === 1 ? 'branch' : 'branches'}
            </label>
          )}
          {remotes.map((r) => (
            <label key={r} className="modal-check">
              <input type="checkbox" checked={on.has(r)} onChange={(e) => flip(r, e.target.checked)} /> Also delete {branchesWord(plan.branches.filter((b) => b.check.status === 'ok' && b.remote === r).length)} on {r}
            </label>
          ))}
          {remotes.length > 0 && <p className="bulk-note">Deleting branches on a remote can't be undone from GitVolt.</p>}
        </div>
        <div className="modal-actions">
          <button ref={cancelRef} type="button" onClick={closeBulkDelete}>Cancel</button>
          <button type="button" className="bulk-go" disabled={!can} onClick={go}>{buttonLabel(plan, unmerged, on)}</button>
        </div>
      </div>
    </div>
  );
}

/** A branch the dialog would delete; `kept`, one its box leaves out (dimmed, "kept"). */
function Line({ b, note, kept }: { b: Planned; note: string | null; kept: boolean }) {
  return (
    <div className={`bulk-line${kept ? ' is-kept' : ''}`}>
      <GitBranch size={12} aria-hidden />
      <span className="bulk-name">{shownName(b)}</span>
      {note && <span className="bulk-unmerged">{note}</span>}
      {kept && <span className="bulk-kept">kept</span>}
    </div>
  );
}
