import { create } from 'zustand';
import type { FlatRow, Section, SideItem } from './model';

/**
 * The branch panels' multi-selection: Ctrl/Cmd+click toggles a branch or a folder, Shift+click
 * and Shift+Up/Down take the range from the anchor in the list's order, Ctrl/Cmd+Space toggles the
 * keyboard's row; Esc or a plain click clears it. A folder stands for every branch under it. The
 * selection's menu, Delete and the palette's "Delete selected branches" open the bulk delete
 * (`branches/bulkDelete.ts`). GPUI: `sidebar/picks.rs`.
 */

/** The panels whose rows multi-select: the branch ones. */
export const picksIn = (kind: string) => kind === 'local' || kind === 'remote' || kind === 'gitflow';

/** A row a selection can hold: a branch or a folder. */
export const pickable = (row: FlatRow) => row.type === 'folder' || row.item.kind === 'local' || row.item.kind === 'remote';

/** Ctrl/Cmd+click or Ctrl/Cmd+Space: `key` in or out. The first toggle takes the anchor (the row
 * last clicked) along, as a list's click, then Ctrl+click, picks both. */
export function togglePick(picks: string[], anchor: string | null, key: string): string[] {
  const start = picks.length === 0 && anchor !== null && anchor !== key ? [anchor] : picks;
  return start.includes(key) ? start.filter((k) => k !== key) : [...start, key];
}

/** Shift: the rows from the anchor's to `to`, in the list's order (`to` alone without an anchor in the list). */
export function rangePick(rows: FlatRow[], anchor: string | null, to: number): string[] {
  if (rows.length === 0) return [];
  const end = Math.min(to, rows.length - 1);
  const at = anchor === null ? -1 : rows.findIndex((r) => r.key === anchor);
  const from = at < 0 ? end : at;
  return rows.slice(Math.min(from, end), Math.max(from, end) + 1).filter(pickable).map((r) => r.key);
}

/** The rows that show as picked: the picked ones, and every row under a picked folder. */
export function shownPicked(rows: FlatRow[], picks: readonly string[]): Set<number> {
  const out = new Set<number>();
  if (picks.length === 0) return out;
  let under: number | null = null;
  rows.forEach((r, i) => {
    if (under !== null && r.depth <= under) under = null;
    if (under !== null) out.add(i);
    else if (picks.includes(r.key)) {
      out.add(i);
      if (r.type === 'folder') under = r.depth;
    }
  });
  return out;
}

/** What a selection or a folder stands for: its local branches and its remote ones, each once. */
export interface Picked { locals: string[]; remotes: { remote: string; branch: string }[] }
export const pickedCount = (p: Picked) => p.locals.length + p.remotes.length;

const fullName = (it: SideItem) => (it.kind === 'remote' ? `${it.remote}/${it.name}` : it.name);

function add(p: Picked, it: SideItem) {
  if (it.kind === 'local' && !p.locals.includes(it.name)) p.locals.push(it.name);
  if (it.kind === 'remote' && !p.remotes.some((r) => r.remote === it.remote && r.branch === it.name)) p.remotes.push({ remote: it.remote, branch: it.name });
}

/** The branches `keys` of a panel stand for, into `into`: a branch, or every branch under a folder
 * (nested ones too) that the filter shows. */
export function resolvePicks(section: Section, keys: readonly string[], filter: string, into: Picked): Picked {
  const q = filter.trim().toLowerCase();
  const prefix = `${section.id}:`;
  for (const key of keys) {
    const hit = section.items.find((it) => it.key === key);
    if (hit) { add(into, hit); continue; }
    if (!key.startsWith(prefix)) continue;
    const path = key.slice(prefix.length);
    const slash = path.indexOf('/');
    const remote = section.kind === 'remote' ? (slash < 0 ? path : path.slice(0, slash)) : null;
    const under = section.kind === 'remote' ? (slash < 0 ? '' : `${path.slice(slash + 1)}/`) : `${path}/`;
    for (const it of section.items) {
      if (q && !fullName(it).toLowerCase().includes(q)) continue;
      if (!it.name.startsWith(under)) continue;
      if ((it.kind === 'remote' ? it.remote : null) === remote) add(into, it);
    }
  }
  return into;
}

interface TabPicks { picks: Record<string, string[]>; anchor: Record<string, string>; sections: Section[]; filter: string }
const EMPTY: TabPicks = { picks: {}, anchor: {}, sections: [], filter: '' };

export const useSidebarPicks = create<{ byTab: Record<string, TabPicks> }>(() => ({ byTab: {} }));

const tabOf = (tabId: string) => useSidebarPicks.getState().byTab[tabId] ?? EMPTY;
const patch = (tabId: string, p: Partial<TabPicks>) =>
  useSidebarPicks.setState((s) => ({ byTab: { ...s.byTab, [tabId]: { ...(s.byTab[tabId] ?? EMPTY), ...p } } }));

/** The sidebar's sections and filter, which a folder's branches are read from. */
export function setPickSource(tabId: string, sections: Section[], filter: string) {
  const t = tabOf(tabId);
  if (t.sections !== sections || t.filter !== filter) patch(tabId, { sections, filter });
}

/** A Ctrl/Cmd or Shift click on a branch panel's row (`i` of `rows`): the selection changes, and
 * nothing else. Whether it took it. */
export function pickClick(tabId: string, sectionId: string, rows: FlatRow[], i: number, mods: { ctrl: boolean; shift: boolean }): boolean {
  const row = rows[i];
  if (!(mods.ctrl || mods.shift) || !picksIn(sectionId) || !row || !pickable(row)) return false;
  const t = tabOf(tabId);
  const anchor = t.anchor[sectionId] ?? null;
  if (mods.shift) patch(tabId, { picks: { ...t.picks, [sectionId]: rangePick(rows, anchor, i) }, anchor: anchor === null ? { ...t.anchor, [sectionId]: row.key } : t.anchor });
  else patch(tabId, { picks: { ...t.picks, [sectionId]: togglePick(t.picks[sectionId] ?? [], anchor, row.key) }, anchor: { ...t.anchor, [sectionId]: row.key } });
  return true;
}

/** Ctrl/Cmd+Space on the keyboard's row. */
export function pickToggle(tabId: string, sectionId: string, rows: FlatRow[], i: number): void {
  const row = rows[i];
  if (!picksIn(sectionId) || !row || !pickable(row)) return;
  const t = tabOf(tabId);
  patch(tabId, { picks: { ...t.picks, [sectionId]: togglePick(t.picks[sectionId] ?? [], t.anchor[sectionId] ?? null, row.key) }, anchor: { ...t.anchor, [sectionId]: row.key } });
}

/** Shift+Up/Down from `from` to `to`: the range from the anchor (the row it started on). */
export function pickExtend(tabId: string, sectionId: string, rows: FlatRow[], from: number, to: number): void {
  const t = tabOf(tabId);
  const anchor = t.anchor[sectionId] ?? rows[from]?.key ?? null;
  patch(tabId, { picks: { ...t.picks, [sectionId]: rangePick(rows, anchor, to) }, anchor: anchor === null ? t.anchor : { ...t.anchor, [sectionId]: anchor } });
}

/** A plain click on a row: the selection goes, and a branch panel's row is the next range's start. */
export function plainPick(tabId: string, sectionId: string, key: string): void {
  const t = tabOf(tabId);
  patch(tabId, { picks: {}, anchor: picksIn(sectionId) ? { ...t.anchor, [sectionId]: key } : t.anchor });
}

/** Esc: the selection goes. Whether there was one. */
export function clearPicks(tabId: string): boolean {
  if (!hasPicks(tabId)) return false;
  patch(tabId, { picks: {} });
  return true;
}

export const hasPicks = (tabId: string) => Object.values(tabOf(tabId).picks).some((p) => p.length > 0);

/** Every branch the tab's selection stands for, in the panels' order. */
export function pickedOf(tabId: string): Picked {
  const t = tabOf(tabId);
  const out: Picked = { locals: [], remotes: [] };
  for (const s of t.sections) {
    const keys = t.picks[s.id];
    if (keys?.length) resolvePicks(s, keys, t.filter, out);
  }
  return out;
}

/** The branches a folder row stands for. */
export function folderPicked(tabId: string, section: Section, key: string): Picked {
  return resolvePicks(section, [key], tabOf(tabId).filter, { locals: [], remotes: [] });
}
