import type { ChipPlan } from '../api/gen/ChipPlan';
import type { RebasePlanPayload } from '../api/gen/RebasePlanPayload';
import type { RebaseRow } from '../api/gen/RebaseRow';
import type { RebaseRowAction } from '../api/gen/RebaseRowAction';
import { branchNameError } from '../branches/branchName';

/**
 * The interactive rebase editor's state: rows newest first, as the graph shows
 * them, with their actions and edited messages; the branch chips; the selection; and the opening
 * plan, for Reset. Pure. Its rules are the core's `todo::build` rules, so what the
 * editor shows is what the rebase does.
 */
export type RowAction = RebaseRowAction;
export const ACTIONS: readonly RowAction[] = ['pick', 'reword', 'squash', 'fixup', 'drop', 'edit'];
export const ACTION_KEYS: Readonly<Record<string, RowAction>> = { p: 'pick', r: 'reword', s: 'squash', f: 'fixup', d: 'drop', e: 'edit' };
export const ACTION_LABEL: Readonly<Record<RowAction, string>> = { pick: 'Pick', reword: 'Reword', squash: 'Squash', fixup: 'Fixup', drop: 'Drop', edit: 'Edit' };
/** Each action's explanation, on the closed dropdown and on its row in the open list. */
export const ACTION_TIP: Readonly<Record<RowAction, string>> = {
  pick: 'Keep this commit as is.',
  reword: 'Keep the changes, edit the message.',
  squash: 'Fold into the commit below, combining both messages.',
  fixup: 'Fold into the commit below, keeping only its message.',
  drop: 'Remove this commit.',
  edit: 'Stop before this commit is made: its changes staged, its message in the box, to change, split or reword it.',
};

export interface EditorRow {
  oid: string;
  summary: string;
  /** The commit's own message. */
  message: string;
  authorName: string;
  authorEmail: string;
  authorTime: number;
  action: RowAction;
  /** The new message (`…\n`); `null`: unchanged. On a fold target, the merged message. */
  edited: string | null;
}

export interface EditorChip {
  branch: string;
  /** The row it was put on (an oid, or the base's). Where git leaves it is `chipRow`. */
  at: string;
  /** Its row when the editor opened; `null`: added here. */
  origin: string | null;
  /** Struck out: deleted once the rebase completes. */
  deleted: boolean;
  /** Why it can't move ("checked out in …"); `null`: free. */
  locked: string | null;
}

export interface EditorState {
  branch: string;
  base: { name: string; oid: string; summary: string; chips: string[] };
  merges: number;
  expect: Record<string, string>;
  /** Every local branch: a new chip's name must be new. */
  branches: string[];
  rows: EditorRow[];
  chips: EditorChip[];
  selected: string[];
  anchor: string | null;
  /** "Also move N stacked branches" (Rebase's checkbox): off, every existing branch a chip
   * would move stays where it is. */
  moveStacked: boolean;
  /** The opening plan (with its preset): Reset and `dirty`. */
  initial: { rows: EditorRow[]; chips: EditorChip[]; moveStacked: boolean };
}

export interface Preset {
  rows: Partial<Record<string, RowAction>>;
  /** Moves the preset's Squash and Fixup rows right above this row (keeping their order), so
   * they fold into it ("Squash interactively…"). */
  gather?: string;
}

export interface Grouping {
  /** A Squash or Fixup row's fold target; absent: nothing below to fold into. */
  into: Map<string, string>;
  /** A target's folded rows, oldest first. */
  folded: Map<string, string[]>;
}

/** The core's `norm`: CRLF to LF, trailing whitespace off. */
const norm = (m: string) => m.replace(/\r\n/g, '\n').replace(/\s+$/, '');
const short = (oid: string) => oid.slice(0, 7);
const folds = (a: RowAction) => a === 'squash' || a === 'fixup';

export function fromPlan(plan: RebasePlanPayload, preset?: Preset): EditorState {
  const rows: EditorRow[] = plan.rows.map((r) => ({ oid: r.oid, summary: r.summary, message: r.message, authorName: r.authorName, authorEmail: r.authorEmail, authorTime: r.authorTime, action: 'pick', edited: null }));
  const chips: EditorChip[] = plan.chips.map((c) => ({ branch: c.branch, at: c.at, origin: c.at, deleted: false, locked: c.locked }));
  let s: EditorState = {
    branch: plan.branch, base: { name: plan.base, oid: plan.baseOid, summary: plan.baseSummary, chips: plan.baseChips }, merges: plan.merges,
    expect: plan.expect, branches: plan.branches, rows, chips, selected: [], anchor: null, moveStacked: plan.updateRefsDefault,
    initial: { rows, chips, moveStacked: plan.updateRefsDefault },
  };
  if (preset) s = applyPreset(s, preset);
  return { ...s, initial: { rows: s.rows, chips: s.chips, moveStacked: s.moveStacked } };
}

/** The branches the chips would move (existing, not locked): the stacked-branches checkbox's
 * list. None: no checkbox. */
export const stackedBranches = (s: EditorState): string[] => s.chips.filter((c) => c.origin !== null && !c.locked).map((c) => c.branch);

/** A chip held where it is by the checkbox: its `locked` in `chipView`, and its tooltip. */
export const STAYS = 'Stays where it is: "Also move stacked branches" is off';

/** Held where it is: locked, or an existing branch with the checkbox off. */
const held = (s: EditorState, c: EditorChip): boolean => !!c.locked || (!s.moveStacked && c.origin !== null);

/** The stacked-branches checkbox (Rebase's "Also move N stacked branches"). */
export const setMoveStacked = (s: EditorState, on: boolean): EditorState => ({ ...s, moveStacked: on });

/** The chips as the editor shows them: with the checkbox off, each existing branch on its own
 * row, locked (`STAYS`), its moves and delete kept for when it's ticked again. */
export function chipView(s: EditorState): EditorState {
  if (s.moveStacked || !s.chips.some((c) => c.origin !== null && !c.locked)) return s;
  return { ...s, chips: s.chips.map((c) => (c.origin !== null && !c.locked ? { ...c, at: c.origin, deleted: false, locked: STAYS } : c)) };
}

/** The checkbox's label, as Rebase's. */
export const moveStackedLabel = (n: number): string => `Also move ${n} stacked ${n === 1 ? 'branch' : 'branches'}`;

export function applyPreset(s: EditorState, p: Preset): EditorState {
  let rows = s.rows.map((r) => (p.rows[r.oid] ? { ...r, action: p.rows[r.oid]! } : r));
  if (p.gather && rows.some((r) => r.oid === p.gather)) {
    const gathered = (r: EditorRow) => r.oid !== p.gather && !!p.rows[r.oid] && folds(r.action);
    const moved = rows.filter(gathered);
    const rest = rows.filter((r) => !gathered(r));
    const at = rest.findIndex((r) => r.oid === p.gather);
    rows = [...rest.slice(0, at), ...moved, ...rest.slice(at)];
  }
  return { ...s, rows };
}

/** Squash and Fixup fold into the nearest older row that isn't dropped (replay order: oldest first). */
export function grouping(rows: readonly EditorRow[]): Grouping {
  const into = new Map<string, string>();
  const folded = new Map<string, string[]>();
  let target: string | null = null;
  for (let i = rows.length - 1; i >= 0; i--) {
    const r = rows[i];
    if (r.action === 'drop') continue;
    if (folds(r.action)) {
      if (target) {
        into.set(r.oid, target);
        folded.get(target)!.push(r.oid);
      }
      continue;
    }
    target = r.oid;
    folded.set(target, []);
  }
  return { into, folded };
}

/** The core's `merged`: non-empty messages, trimmed, blank-line separated, `\n` at the end. */
export function mergedMessage(messages: readonly string[]): string {
  return `${messages.map(norm).filter(Boolean).join('\n\n')}\n`;
}

const byOid = (s: EditorState) => new Map(s.rows.map((r) => [r.oid, r] as const));

/** A row's message as the rebase writes it: its edit; else, on a target with Squash rows
 * folding in, the merged default; else its own. */
export function targetMessage(s: EditorState, oid: string, g: Grouping = grouping(s.rows)): string {
  const rows = byOid(s);
  const t = rows.get(oid)!;
  if (t.edited !== null) return t.edited;
  const squashed = (g.folded.get(oid) ?? []).map((o) => rows.get(o)!).filter((r) => r.action === 'squash');
  return squashed.length ? mergedMessage([t.message, ...squashed.map((r) => r.edited ?? r.message)]) : t.message;
}

/** Where git leaves a chip put on `at`: the first row from there down that isn't dropped (a
 * folded row: its target); the base when nothing below survives. */
export function chipRow(s: EditorState, at: string, g: Grouping = grouping(s.rows)): string {
  let i = s.rows.findIndex((r) => r.oid === at);
  if (i < 0) return s.base.oid;
  for (; i < s.rows.length; i++) {
    const r = s.rows[i];
    if (r.action !== 'drop') return g.into.get(r.oid) ?? r.oid;
  }
  return s.base.oid;
}

/** The rebased branch's row: the effective top; the base's when every row is dropped (the branch
 * ends there). */
export function rebasedRow(s: EditorState, g: Grouping = grouping(s.rows)): string {
  const top = s.rows.find((r) => r.action !== 'drop');
  return top ? g.into.get(top.oid) ?? top.oid : s.base.oid;
}

const withRows = (s: EditorState, rows: EditorRow[]): EditorState => ({ ...s, rows });

export function setActions(s: EditorState, oids: readonly string[], action: RowAction): EditorState {
  const set = new Set(oids);
  return withRows(s, s.rows.map((r) => (set.has(r.oid) && r.action !== action ? { ...r, action } : r)));
}

/** Why Squash and Fixup are refused on the row replayed first. */
export const NOTHING_BELOW = 'Nothing below to fold into';

/** The row replayed first: the lowest one that isn't dropped. */
export const bottomRow = (s: EditorState): string | null => s.rows.findLast((r) => r.action !== 'drop')?.oid ?? null;

/** A user's pick of `action` for `oids` (the dropdown, the keys). Squash or Fixup with the
 * bottom row among them folds the others into it: with Squash it becomes Reword (`reword`: it takes
 * the merged message); with Fixup it keeps its action (Pick) and its own message; on its own it is refused with `refused`. Moves and drops never come
 * through here: they leave a folding bottom row to `problems`. */
export function chooseAction(s: EditorState, oids: readonly string[], action: RowAction): { state: EditorState; refused?: string; reword?: string } {
  const bottom = bottomRow(s);
  if (!folds(action) || !bottom || !oids.includes(bottom)) return { state: setActions(s, oids, action) };
  const rest = oids.filter((o) => o !== bottom);
  if (!rest.length) return { refused: NOTHING_BELOW, state: s };
  const folded = setActions(s, rest, action);
  if (action === 'fixup') return { state: folded.rows.find((r) => r.oid === bottom)!.action === 'fixup' ? setActions(folded, [bottom], 'pick') : folded };
  return { state: setActions(folded, [bottom], 'reword'), reword: bottom };
}

/** Sets a row's message; one equal to what it would be anyway is no edit. */
export function editMessage(s: EditorState, oid: string, text: string): EditorState {
  const cleared = withRows(s, s.rows.map((r) => (r.oid === oid ? { ...r, edited: null } : r)));
  if (norm(text) === norm(targetMessage(cleared, oid))) return cleared;
  return withRows(s, s.rows.map((r) => (r.oid === oid ? { ...r, edited: `${norm(text)}\n` } : r)));
}

/** Ctrl+↑ (-1) / Ctrl+↓ (+1): each selected row moves a place, unless the place is the edge or
 * another selected row that couldn't move. */
export function moveSelected(s: EditorState, delta: -1 | 1): EditorState {
  const sel = new Set(s.selected);
  const rows = [...s.rows];
  if (delta < 0) {
    for (let i = 1; i < rows.length; i++) if (sel.has(rows[i].oid) && !sel.has(rows[i - 1].oid)) [rows[i - 1], rows[i]] = [rows[i], rows[i - 1]];
  } else {
    for (let i = rows.length - 2; i >= 0; i--) if (sel.has(rows[i].oid) && !sel.has(rows[i + 1].oid)) [rows[i], rows[i + 1]] = [rows[i + 1], rows[i]];
  }
  return withRows(s, rows);
}

/** A drag: the row at `from` lands at `to`. */
export function moveRow(s: EditorState, from: number, to: number): EditorState {
  const n = s.rows.length;
  if (from === to || from < 0 || to < 0 || from >= n || to >= n) return s;
  const rows = [...s.rows];
  const [r] = rows.splice(from, 1);
  rows.splice(to, 0, r);
  return withRows(s, rows);
}

/** A group drag: the rows `oids`, in their order, land together at slot `to` of the
 * rows left without them (0: the top); a scattered selection closes up. */
export function moveRows(s: EditorState, oids: readonly string[], to: number): EditorState {
  const set = new Set(oids);
  const group = s.rows.filter((r) => set.has(r.oid));
  if (!group.length) return s;
  const rest = s.rows.filter((r) => !set.has(r.oid));
  const at = Math.max(0, Math.min(rest.length, to));
  const rows = [...rest.slice(0, at), ...group, ...rest.slice(at)];
  return rows.every((r, i) => r === s.rows[i]) ? s : withRows(s, rows);
}

export function select(s: EditorState, oid: string, mods: { shift?: boolean; ctrl?: boolean } = {}): EditorState {
  const a = mods.shift && s.anchor ? s.rows.findIndex((r) => r.oid === s.anchor) : -1;
  const b = s.rows.findIndex((r) => r.oid === oid);
  if (a >= 0 && b >= 0) {
    const range = s.rows.slice(Math.min(a, b), Math.max(a, b) + 1).map((r) => r.oid);
    return { ...s, selected: mods.ctrl ? [...new Set([...s.selected, ...range])] : range };
  }
  if (mods.ctrl) {
    const on = s.selected.includes(oid);
    return { ...s, selected: on ? s.selected.filter((o) => o !== oid) : [...s.selected, oid], anchor: oid };
  }
  return { ...s, selected: [oid], anchor: oid };
}

export function moveChip(s: EditorState, branch: string, oid: string): EditorState {
  return { ...s, chips: s.chips.map((c) => (c.branch === branch && !held(s, c) ? { ...c, at: oid, deleted: false } : c)) };
}

/** "+" on a row: a new branch there. A string is the reason it can't be added. */
export function addChip(s: EditorState, branch: string, oid: string): EditorState | string {
  const name = branch.trim();
  const bad = branchNameError(name);
  if (bad) return bad;
  if (name === s.branch || s.branches.includes(name) || s.chips.some((c) => c.branch === name)) return `${name} already exists`;
  return { ...s, chips: [...s.chips, { branch: name, at: oid, origin: null, deleted: false, locked: null }] };
}

/** ×: an existing chip is struck out ("will be deleted"), or brought back; an added one goes.
 * A locked chip can't be removed. */
export function removeChip(s: EditorState, branch: string): EditorState {
  const c = s.chips.find((x) => x.branch === branch);
  if (!c || held(s, c)) return s;
  if (c.origin === null) return { ...s, chips: s.chips.filter((x) => x !== c) };
  return { ...s, chips: s.chips.map((x) => (x === c ? { ...x, deleted: !x.deleted } : x)) };
}

/** The chip menu's "Delete branch": an existing chip is struck out, an added one goes. */
export function deleteChip(s: EditorState, branch: string): EditorState {
  const c = s.chips.find((x) => x.branch === branch);
  if (!c || held(s, c) || c.deleted) return s;
  return removeChip(s, branch);
}

/** What the plan does to a chip's branch: nothing, a move, an add or a delete. */
export function chipChange(c: EditorChip): 'none' | 'moved' | 'added' | 'deleted' {
  if (c.origin === null) return 'added';
  if (c.deleted) return 'deleted';
  return c.at === c.origin ? 'none' : 'moved';
}

/** The chip menu's "Remove from this plan's changes" / "Restore": the chip as it opened (back
 * on its row, not deleted); an added one goes. */
export function revertChip(s: EditorState, branch: string): EditorState {
  const c = s.chips.find((x) => x.branch === branch);
  if (!c || held(s, c) || chipChange(c) === 'none') return s;
  if (c.origin === null) return { ...s, chips: s.chips.filter((x) => x !== c) };
  return { ...s, chips: s.chips.map((x) => (x === c ? { ...x, at: c.origin!, deleted: false } : x)) };
}

export const reset = (s: EditorState): EditorState => ({ ...s, rows: s.initial.rows, chips: s.initial.chips, moveStacked: s.initial.moveStacked, selected: [], anchor: null });

type Plan = { rows: readonly EditorRow[]; chips: readonly EditorChip[]; moveStacked: boolean };
const shape = (p: Plan) =>
  JSON.stringify([p.rows.map((r) => [r.oid, r.action, r.edited]), p.chips.map((c) => [c.branch, c.at, c.deleted]), p.moveStacked]);
export const dirty = (s: EditorState): boolean => shape(s) !== shape(s.initial);
/** Whether `a` and `b` are the same plan (rows, actions, messages, chips, the checkbox): the selection aside. */
export const samePlan = (a: Plan, b: Plan): boolean =>
  (a.rows === b.rows && a.chips === b.chips && a.moveStacked === b.moveStacked) || shape(a) === shape(b);

/** What keeps Start disabled, first one shown (the core refuses the same). */
export function problems(s: EditorState, g: Grouping = grouping(s.rows)): string[] {
  const out: string[] = [];
  const rows = byOid(s);
  for (const r of [...s.rows].reverse()) {
    if (folds(r.action) && !g.into.has(r.oid)) out.push(`Nothing below ${short(r.oid)} ${r.summary} to squash it into`);
    const t = g.into.get(r.oid);
    if (t && rows.get(t)?.action === 'edit') out.push(`${short(r.oid)} can't fold into ${short(t)}: an Edit row stops before the commits above it fold in`);
    if (r.edited !== null && !r.edited.trim()) out.push(`Write a message for ${short(r.oid)}`);
  }
  return out;
}

/** What Start does, for its tooltip when nothing keeps it disabled. */
export function startHint(s: EditorState): string {
  const base = s.base.name === s.base.oid ? short(s.base.oid) : s.base.name;
  if (s.rows.every((r) => r.action === 'drop')) return `Every commit is dropped: ${s.branch} will end at ${base}`;
  return `Rebase ${s.branch} onto ${base}`;
}

/** The InteractiveRebase request's rows and chips, and the checkbox (`updateRefs`, only when
 * there are stacked branches); off, the existing branches stay. */
export function toRequest(s: EditorState): { rows: RebaseRow[]; chips: ChipPlan[]; updateRefs?: boolean } {
  const g = grouping(s.rows);
  const rows = byOid(s);
  const out = s.rows.map((r): RebaseRow => {
    const squashedIn = (g.folded.get(r.oid) ?? []).some((o) => rows.get(o)!.action === 'squash');
    const message = r.action === 'drop' ? null : squashedIn ? targetMessage(s, r.oid, g) : r.edited;
    return message === null ? { oid: r.oid, action: r.action } : { oid: r.oid, action: r.action, message };
  });
  const chips = s.chips.flatMap((c): ChipPlan[] => {
    if (c.locked) return c.origin ? [{ branch: c.branch, at: { kind: 'row', oid: c.origin } }] : [];
    if (held(s, c)) return [{ branch: c.branch, at: { kind: 'stay' } }];
    if (c.origin === null) return c.deleted ? [] : [{ branch: c.branch, at: { kind: 'new', oid: chipRow(s, c.at, g) } }];
    return [{ branch: c.branch, at: c.deleted ? { kind: 'delete' } : { kind: 'row', oid: chipRow(s, c.at, g) } }];
  });
  return stackedBranches(s).length ? { rows: out, chips, updateRefs: s.moveStacked } : { rows: out, chips };
}

/**
 * "Reload" after RefMoved: the new plan, keeping what it can of `old`.
 * - Each commit still there keeps its action and message.
 * - The commits of both keep `old`'s order among themselves; new ones stay where the plan has them.
 * - Chips keep their moves and deletes, and added ones stay, where their rows still exist.
 */
export function reload(old: EditorState, plan: RebasePlanPayload): EditorState {
  const fresh = fromPlan(plan);
  const was = new Map(old.rows.map((r) => [r.oid, r] as const));
  const kept = old.rows.filter((r) => fresh.rows.some((f) => f.oid === r.oid));
  let k = 0;
  const freshBy = byOid(fresh);
  const rows = fresh.rows.map((f) => {
    if (!was.has(f.oid)) return f;
    const o = kept[k++];
    return { ...freshBy.get(o.oid)!, action: o.action, edited: o.edited };
  });
  const exists = (oid: string) => oid === fresh.base.oid || rows.some((r) => r.oid === oid);
  const chips = fresh.chips.map((c) => {
    const o = old.chips.find((x) => x.branch === c.branch);
    return o && !c.locked && exists(o.at) ? { ...c, at: o.at, deleted: o.deleted } : c;
  });
  const added = old.chips.filter((c) => c.origin === null && exists(c.at) && !fresh.branches.includes(c.branch));
  return { ...fresh, rows, chips: [...chips, ...added], moveStacked: old.moveStacked };
}

/** What conflict prediction depends on: order, and which rows apply (messages don't matter). */
export const predictionKey = (s: EditorState): string => s.rows.map((r) => `${r.oid}:${r.action === 'drop' ? 'd' : 'p'}`).join(',');
