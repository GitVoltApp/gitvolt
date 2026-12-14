import { useEffect, useRef, useState } from 'react';
import { api } from '../api/client';
import { selectCommit } from '../app/graphNav';
import { useRuntime } from '../app/runtime';
import { CommitFields } from '../commit/CommitFields';
import { draftMessage, splitMessage, type WipDraft } from '../commit/draft';
import { moveStackedLabel } from '../irebase/model';
import { toastRebaseOutcome } from '../irebase/outcome';
import { HoverTooltip } from '../ui/HoverTooltip';
import { runWrite, type WriteCtx } from '../write/client';

/**
 * HEAD's message as the commit box's two fields, in place, with Save
 * (Ctrl+Enter) and Cancel (Esc). It runs `git commit --amend --only -F -`: the message only, so
 * staged changes stay out of it. It's journaled as an amend, and Undo brings the old commit back.
 * `older`, the commit edited isn't HEAD: Save rewords it in place, an
 * interactive rebase; `older.head` is HEAD's oid for the CAS, `older.pushed` the upstream that
 * already has it (the force-push note, when HEAD's own check doesn't say so). `older.branch`:
 * HEAD's; its plan from the commit's parent lists the stacked branches the reword would move,
 * and Rebase's checkbox ("Also move N stacked branches") says whether they do. It takes the
 * actions row's free left side, so nothing shifts when the plan comes.
 */
export function HeadMessageEditor({ ctx, head, older, message, onDone }: { ctx: WriteCtx; head: string; older?: { head: string; pushed?: string | null; branch?: string }; message: { summary: string; body: string }; onDone: () => void }) {
  const [value, setValue] = useState<WipDraft>(() => splitMessage(`${message.summary}\n${message.body}`));
  const [upstream, setUpstream] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [stacked, setStacked] = useState<{ names: string[]; move: boolean } | null>(null);
  useEffect(() => {
    let live = true;
    api.headOnUpstream(ctx.repoId, ctx.worktree).then((u) => { if (live) setUpstream(u); }, () => {});
    return () => { live = false; };
  }, [ctx.repoId, ctx.worktree]);
  const branch = older?.branch;
  useEffect(() => {
    if (!branch) return;
    let live = true;
    api.rebasePlan(ctx.repoId, ctx.worktree, branch, `${head}^`).then((p) => {
      const names = p.chips.filter((c) => c.locked === null).map((c) => c.branch);
      if (live) setStacked(names.length ? { names, move: p.updateRefsDefault } : null);
    }, () => {});
    return () => { live = false; };
  }, [ctx.repoId, ctx.worktree, branch, head]);
  // The follow-ups run in runWrite's onSuccess, so an error toast's Retry that
  // succeeds runs them too; that Retry reads HEAD as it is then, not as this render saw it.
  const latest = useRef({ head, older });
  latest.current = { head, older };
  const save = async () => {
    if (busy || !value.summary.trim()) return;
    const message = draftMessage(value);
    setBusy(true);
    try {
      // --- an older commit, through runWrite's clean-restore question (as Start's) ---
      if (older) {
        const updateRefs = stacked ? stacked.move : undefined;
        await runWrite(ctx, (_confirmed, asked) => api.rewordCommit(ctx.repoId, ctx.worktree, head, message, { head: latest.current.older?.head ?? older.head, refs: {} }, asked.autostash, updateRefs), {
          onSuccess: async (out) => {
            onDone();
            toastRebaseOutcome(out);
            await useRuntime.getState().refresh(ctx.tabId, { graphOnly: true });
            // The reworded commit, not its old (now unreachable) oid.
            if (out.status === 'done' && out.rewritten) selectCommit(ctx.tabId, out.rewritten);
          },
        });
        return;
      }
      await runWrite(ctx, () => api.editHeadMessage(ctx.repoId, ctx.worktree, message, { head: latest.current.head, refs: {} }), {
        onSuccess: async (out) => {
          onDone();
          await useRuntime.getState().refresh(ctx.tabId, { graphOnly: true });
          selectCommit(ctx.tabId, out.oid);
        },
      });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="head-message-editor" data-testid="head-message-editor">
      <CommitFields value={value} onChange={setValue} onSubmit={() => void save()} onEscape={onDone} disabled={busy} autoFocus />
      {(upstream ?? older?.pushed) && <p role="note" className="head-message-note">This commit is on {upstream ?? older?.pushed}; you'll need to force push.</p>}
      {older && <p role="note" aria-label="Reword note" className="head-message-note">Saving rebases the commits above it.</p>}
      <div className="head-message-actions">
        {older && stacked && (
          <HoverTooltip content={stacked.names.join(', ')}>
            <label className="modal-check head-message-stacked">
              <input type="checkbox" checked={stacked.move} onChange={(e) => setStacked({ ...stacked, move: e.target.checked })} />
              <span className="head-message-stacked-text">{moveStackedLabel(stacked.names.length)}<span className="modal-check-detail"> ({stacked.names.join(', ')})</span></span>
            </label>
          </HoverTooltip>
        )}
        <button type="button" className="commit-neutral" onClick={onDone}>Cancel</button>
        <button type="button" className="commit-positive" aria-disabled={busy || !value.summary.trim()} onClick={() => void save()}>Save</button>
      </div>
    </div>
  );
}
