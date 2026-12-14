import { api } from '../api/client';
import { toGbError } from '../errors/describe';
import { useToast } from '../ui/toastStore';
import { currentOrigin, type Origin } from '../ui/arm/origin';
import { holdOrigin } from '../ui/arm/store';
import { confirmWith, type ConfirmRequest } from '../ui/ConfirmDialog';
import { MENU_HOLD_MS, runWrite, type WriteCtx } from '../write/client';
import { writeCtx } from '../write/ctx';
import { fromPlan, moveStackedLabel, problems, setMoveStacked, stackedBranches, toRequest, type EditorState, type Preset } from './model';
import { openRebaseEditor } from './open';

const short = (oid: string) => oid.slice(0, 7);

/**
 * Multi-select Squash. The selected commits (newest first) fold into the
 * oldest, their messages merged, oldest first. Direct, it's one interactive rebase with no
 * editor; `interactive` opens the editor with that preset ("Squash interactively…"). Commits
 * between them keep their places. The squashed ones move next to the oldest, so a conflict pauses
 * as any rebase does.
 */
export async function squashSelection(tabId: string, branch: string, oids: string[], base: string, interactive: boolean): Promise<void> {
  const oldest = oids[oids.length - 1];
  const preset: Preset = { rows: Object.fromEntries(oids.slice(0, -1).map((o) => [o, 'squash' as const])), gather: oldest };
  if (interactive) {
    await openRebaseEditor(tabId, { branch, base, preset });
    return;
  }
  const n = oids.length;
  // Asked only when it would move stacked branches: Rebase's checkbox under the armed row.
  const ask: Ask = { always: false, req: { title: `Squash ${n} commits?`, body: `${branch} is rebased with them squashed into ${short(oldest)}. You can undo this.`, confirmLabel: 'Squash', arm: `Click again to squash ${n} commits` } };
  await runPreset(tabId, branch, base, preset, currentOrigin(), 'squash', `Squashed ${n} commits into ${short(oldest)}`, ask);
}

/** The Drop row: the plan from the commit's parent with only that commit dropped, run with no
 * editor. It arms in place (the branch is rewritten; Undo brings the commit back), with Rebase's
 * stacked-branches checkbox under the armed row when the drop would move any. */
export async function dropCommit(tabId: string, branch: string, oid: string, base: string, origin: Origin | null = currentOrigin()): Promise<void> {
  const ask: Ask = { always: true, req: { title: `Drop ${short(oid)}?`, body: `${branch} is rebased without it. You can undo this.`, confirmLabel: 'Drop', arm: `Click again to drop ${short(oid)}`, danger: true } };
  await runPreset(tabId, branch, base, { rows: { [oid]: 'drop' } }, origin, 'drop', `Dropped ${short(oid)}`, ask);
}

/** A one-shot edit's confirm: `always`, or only when there are stacked branches to choose for. */
interface Ask { always: boolean; req: ConfirmRequest }

/** Runs `preset` on the plan from `base` without the editor, its menu held open while the plan
 * loads (integrate.ts's pattern). Stacked branches the edit would move ("Also move N stacked
 * branches", as Rebase's) or `ask.always` arm the row first; the write's questions (autostash)
 * then come as any write's. Otherwise the row's questions arm it in place, the menu held until the
 * write's first answer. */
async function runPreset(tabId: string, branch: string, base: string, preset: Preset, origin: Origin | null, verb: string, done: string, ask: Ask): Promise<void> {
  const release = holdOrigin();
  const ctx = writeCtx(tabId);
  if (!ctx) return release();
  let state;
  try {
    state = fromPlan(await api.rebasePlan(ctx.repoId, ctx.worktree, branch, base), preset);
  } catch (e) {
    release();
    useToast.getState().show(`Couldn't ${verb}: ${toGbError(e).message}`, { error: true });
    return;
  }
  const why = problems(state);
  if (why.length > 0) {
    release();
    useToast.getState().show(why[0], { error: true });
    return;
  }
  const stacked = stackedBranches(state);
  if (ask.always || stacked.length > 0) {
    // Armed first, then the hold goes: the row stays armed in its open menu, the checkbox under it.
    const option = stacked.length > 0 ? { label: moveStackedLabel(stacked.length), checked: state.moveStacked, detail: stacked.join(', ') } : undefined;
    const asked = confirmWith({ ...ask.req, option }, origin);
    release();
    const answer = await asked;
    if (!answer.ok) return;
    if (stacked.length > 0) state = setMoveStacked(state, answer.checked);
    await send(ctx, state, base, origin, done);
    return;
  }
  // An armed row keeps its menu open whatever the hold: let go once it asked, or after
  // MENU_HOLD_MS (a slow write's questions use the popover), or when it's done.
  const cap = setTimeout(release, MENU_HOLD_MS);
  try {
    await send(ctx, state, base, origin, done);
  } finally {
    clearTimeout(cap);
    release();
  }
}

/** The plan's InteractiveRebase write, its rows, chips and stacked-branches choice. */
async function send(ctx: WriteCtx, state: EditorState, base: string, origin: Origin | null, done: string): Promise<void> {
  const { rows, chips, updateRefs } = toRequest(state);
  await runWrite(ctx, (_confirmed, asked) => api.interactiveRebase(ctx.repoId, ctx.worktree, { branch: state.branch, base, expect: state.expect, rows, chips, updateRefs, confirmAutostash: asked.autostash }), {
    origin,
    onSuccess: (o) => { if (o.status === 'done') useToast.getState().show(done); },
  });
}
