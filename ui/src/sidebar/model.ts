import type { ForgeKind } from '../api/gen/ForgeKind';
import type { ForgeMr } from '../api/gen/ForgeMr';
import type { BranchPicks } from '../api/gen/BranchPicks';
import type { BranchState } from '../api/gen/BranchState';
import type { HostKind } from '../api/gen/HostKind';
import type { LocalBranch } from '../api/gen/LocalBranch';
import type { RemoteBranch } from '../api/gen/RemoteBranch';
import type { SidebarPayload } from '../api/gen/SidebarPayload';
import type { SortMode } from '../api/gen/SortMode';
import type { StashItem } from '../api/gen/StashItem';
import type { SubmoduleItem } from '../api/gen/SubmoduleItem';
import type { TagItem } from '../api/gen/TagItem';
import type { ViewPayload } from '../api/gen/ViewPayload';
import type { WorktreeItem } from '../api/gen/WorktreeItem';
import { folderPickHides, tagPicksOf } from '../presets/model';
import { classify } from '../gitflow/model';

interface Base { key: string; name: string; target: string | null; time: number; /** A branch's state under the open preset (a tag's: shown or hidden); absent without a view. */ presetState?: BranchState }
export type SideItem =
  | (Base & { kind: 'local'; branch: LocalBranch })
  | (Base & { kind: 'remote'; remote: string; branch: RemoteBranch })
  | (Base & { kind: 'worktree'; worktree: WorktreeItem })
  | (Base & { kind: 'stash'; stash: StashItem })
  | (Base & { kind: 'tag'; tag: TagItem })
  | (Base & { kind: 'submodule'; submodule: SubmoduleItem })
  | (Base & { kind: 'mr'; mr: ForgeMr; forge: ForgeKind });

export type SectionKind = 'local' | 'gitflow' | 'remote' | 'mrs' | 'worktrees' | 'stashes' | 'tags' | 'submodules';
export interface Section {
  id: SectionKind; kind: SectionKind; label: string; hosts?: Record<string, HostKind>; hostNames?: Record<string, string | null>; items: SideItem[]; nests: boolean; /** The empty body's text (default "Nothing here"). */ empty?: string;
  /** A branch panel's picks under the open preset (its folder picks), the Tags panel's tag picks
   * (`tagPicksOf`); absent without a view. */
  picks?: BranchPicks;
  /** A branch panel's trunk branches, by key, and their ranks (`trunkRanker`): in `tree` sort,
   * they lead their level, by rank. */
  trunks?: Record<string, number>;
}

const PRODUCTION = ['main', 'master', 'trunk'];
const DEVELOPMENT = ['develop', 'dev'];

/**
 * The trunk branches, which lead the Local and Remote panels' levels so that folders (`backup/`,
 * `ci/`, `dependabot/`) don't push them down: 0, production (a remote's default branch, its HEAD's
 * target; git flow's master; main, master, trunk), then 1, development (git flow's develop;
 * develop, dev). A development name wins over the default branch: a git flow repository whose
 * default is develop still lists main first. Full names only, so `backup/main` isn't one. A remote
 * branch counts its own remote's default; a local one any remote's.
 */
function trunkRanker(p: Pick<SidebarPayload, 'remotes' | 'gitflow'>): (it: SideItem) => number | null {
  const develop = new Set([...DEVELOPMENT, ...(p.gitflow ? [p.gitflow.develop] : [])]);
  const production = new Set([...PRODUCTION, ...(p.gitflow ? [p.gitflow.master] : [])]);
  const defaults = new Map<string, string>();
  for (const g of p.remotes) {
    const prefix = `refs/remotes/${g.name}/`;
    if (g.defaultBranch?.startsWith(prefix)) defaults.set(g.name, g.defaultBranch.slice(prefix.length));
  }
  const anyDefault = new Set(defaults.values());
  return (it) => {
    if (it.kind !== 'local' && it.kind !== 'remote') return null;
    if (develop.has(it.name)) return 1;
    if (production.has(it.name)) return 0;
    return (it.kind === 'remote' ? defaults.get(it.remote) === it.name : anyDefault.has(it.name)) ? 0 : null;
  };
}

/** The sidebar's panels, in fixed display order: Git Flow once it's set up (its
 * feature, release and hotfix branches, a folder per prefix), Local, Remote (one top-level folder
 * per remote), Worktrees, Stashes, Tags, and Submodules in a worktree that has any (by path, flat,
 * as GitKraken lists them). `picks`: the open preset's, for its hidden folders; `worktree`: the
 * tab's active worktree, whose submodules show. */
export function sectionsOf(p: SidebarPayload, view?: ViewPayload | null, picks?: BranchPicks | null, worktree?: string | null): Section[] {
  // Branch units are keyed by short name, so a local and its remotes share a state.
  const states = view ? new Map(view.branches.map((b) => [b.name, b.state])) : null;
  const st = (name: string): { presetState?: BranchState } => { const s = states?.get(name); return s ? { presetState: s } : {}; };
  const hosts: Record<string, HostKind> = {};
  const hostNames: Record<string, string | null> = {};
  for (const g of p.remotes) { hosts[g.name] = g.hostKind; hostNames[g.name] = g.host; }
  const branchPicks = view ? { picks: picks ?? { shown: [], hidden: [] } } : {};
  // Tags: hidden by hand only, so every tag is shown or hidden; their picks as branch-shaped lists.
  const hiddenTags = new Set(view?.hiddenTags ?? []);
  const tagState = (name: string): { presetState?: BranchState } => (view ? { presetState: hiddenTags.has(name) ? 'hidden' : 'shown' } : {});
  const tagPicks = view ? { picks: tagPicksOf(picks) } : {};
  const subs = (worktree ? p.submodules[worktree] : undefined) ?? [];
  const submodules: Section[] = subs.length === 0 ? [] : [{
    id: 'submodules', kind: 'submodules', label: 'Submodules', nests: false,
    items: subs.map((m): SideItem => ({ key: `submodule:${m.path}`, kind: 'submodule', name: m.path, target: null, time: 0, submodule: m })),
  }];
  const flow = p.gitflow;
  const rank = trunkRanker(p);
  const withTrunks = (items: SideItem[]) => {
    const trunks: Record<string, number> = {};
    for (const it of items) {
      const r = rank(it);
      if (r !== null) trunks[it.key] = r;
    }
    return { trunks, items };
  };
  const gitflow: Section[] = flow ? [{
    id: 'gitflow', kind: 'gitflow', label: 'Git Flow', nests: true, ...branchPicks, empty: 'No feature, release or hotfix branches',
    // Keyed apart from the Local panel's rows of the same branches.
    items: p.locals.filter((b) => classify(flow, b.name)).map((b): SideItem => ({ key: `gitflow:${b.fullName}`, kind: 'local', name: b.name, target: b.target, time: b.tipTime, branch: b, ...st(b.name) })),
  }] : [];
  return [
    ...gitflow,
    { id: 'local', kind: 'local', label: 'Local', nests: true, ...branchPicks, ...withTrunks(p.locals.map((b): SideItem => ({ key: b.fullName, kind: 'local', name: b.name, target: b.target, time: b.tipTime, branch: b, ...st(b.name) }))) },
    {
      id: 'remote', kind: 'remote', label: 'Remote', nests: true, hosts, hostNames, ...branchPicks,
      ...withTrunks(p.remotes.flatMap((g) => g.branches.map((b): SideItem => ({ key: b.fullName, kind: 'remote', name: b.name, target: b.target, time: b.tipTime, remote: g.name, branch: b, ...st(b.name) })))),
    },
    { id: 'worktrees', kind: 'worktrees', label: 'Worktrees', nests: false, items: p.worktrees.map((w): SideItem => ({ key: `wt:${w.path}`, kind: 'worktree', name: w.name, target: w.head, time: 0, worktree: w })) },
    { id: 'stashes', kind: 'stashes', label: 'Stashes', nests: false, items: p.stashes.map((s): SideItem => ({ key: `stash:${s.index}`, kind: 'stash', name: s.message, target: s.id, time: s.time, stash: s })) },
    { id: 'tags', kind: 'tags', label: 'Tags', nests: true, ...tagPicks, items: p.tags.map((t): SideItem => ({ key: t.fullName, kind: 'tag', name: t.name, target: t.target, time: t.time, tag: t, ...tagState(t.name) })) },
    ...submodules,
  ];
}

export type FlatRow =
  | {
    type: 'folder'; key: string; name: string; depth: number; collapsed: boolean; section: Section; hostKind?: HostKind; host?: string | null; remote?: string;
    /** A branch or tag folder's prefix (`deployed-commit/`, a remote's name left out), what hiding it picks. */
    branchFolder?: string;
    /** It looks hidden under the open preset: its folder pick hides it, or everything under it is hidden. */
    hidden?: boolean;
  }
  | { type: 'item'; key: string; item: SideItem; depth: number; label: string; section: Section };

/** One stacked panel: its header numbers and its (virtualized) body rows. `matched` is what the
 * filter leaves (== `total` when not filtering) and is the count the header shows. */
export interface Panel { section: Section; collapsed: boolean; matched: number; total: number; sort: SortMode; filtering: boolean; rows: FlatRow[] }

export interface RowOptions { filter: string; sort: Record<string, SortMode | undefined>; collapsed: ReadonlySet<string> }

export const sectionKey = (id: string) => `section:${id}`;
export const folderKey = (sectionId: string, path: string) => `${sectionId}:${path}`;

interface Node { folders: Map<string, Node>; items: SideItem[] }
const byName = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: 'base' });
/** What the filter matches against, and what flat (recent) lists show: remote branches carry
 * their remote's name. */
const fullName = (it: SideItem) => (it.kind === 'remote' ? `${it.remote}/${it.name}` : it.name);

/** A branch or tag panel's folders (by tree path, a remote's name first): how many items are under
 * each, at any depth, and how many of them the preset hides. Unfiltered. */
function hiddenCounts(s: Section): Map<string, { all: number; hidden: number }> {
  const out = new Map<string, { all: number; hidden: number }>();
  for (const it of s.items) {
    if (it.kind !== 'local' && it.kind !== 'remote' && it.kind !== 'tag') continue;
    const dirs = it.name.split('/').slice(0, -1);
    let path = '';
    for (const part of it.kind === 'remote' ? [it.remote, ...dirs] : dirs) {
      path = path ? `${path}/${part}` : part;
      const c = out.get(path) ?? { all: 0, hidden: 0 };
      c.all += 1;
      if (it.presetState === 'hidden') c.hidden += 1;
      out.set(path, c);
    }
  }
  return out;
}

/** A panel's sort until the user picks one: Tags newest first (the latest release on top), the rest as a tree. */
export const defaultSort = (kind: SectionKind): SortMode => (kind === 'tags' ? 'recent' : 'tree');

/**
 * Builds the sidebar's panels. A case-insensitive substring filter applies to every
 * panel, keeping and forcing open the parent folders of any match (a panel's count is then the
 * match count; a panel with none shows 0 and an empty body). `tree` sort (the default, except
 * for Tags) nests items by `/` in their name, each level the trunk branches first (`trunkRanker`),
 * then folders and branches in one case-insensitive order (remote branches nest under a folder per
 * remote); `recent` sort (the Tags default: the newest release first) is flat, newest `time` first.
 * Only nesting panels (Local, Remote, Tags) sort. A collapsed panel (or folder, unless filtering forces it
 * open) contributes no rows below it.
 */
export function buildPanels(sections: Section[], o: RowOptions): Panel[] {
  const q = o.filter.trim().toLowerCase();
  return sections.map((s): Panel => {
    const matched = q ? s.items.filter((i) => fullName(i).toLowerCase().includes(q)) : s.items;
    const sort: SortMode = s.nests ? o.sort[s.id] ?? defaultSort(s.kind) : 'tree';
    const collapsed = o.collapsed.has(sectionKey(s.id));
    const panel: Panel = { section: s, collapsed, matched: matched.length, total: s.items.length, sort, filtering: !!q, rows: [] };
    if (collapsed) return panel;
    const out = panel.rows;
    const item = (it: SideItem, depth: number, label = it.name): FlatRow => ({ type: 'item', key: it.key, item: it, depth, label, section: s });
    if (!s.nests) {
      for (const it of matched) out.push(item(it, 1));
      return panel;
    }
    if (sort === 'recent' && s.kind === 'remote') {
      // Still one group per remote (no `origin/` on its rows), flat inside, newest tip
      // first; the groups themselves ordered by their newest tip.
      const groups = new Map<string, { items: SideItem[]; newest: number }>();
      for (const it of matched) {
        if (it.kind !== 'remote') continue;
        const g = groups.get(it.remote);
        if (!g) groups.set(it.remote, { items: [it], newest: it.time });
        else { g.items.push(it); g.newest = Math.max(g.newest, it.time); }
      }
      const ordered = [...groups].sort(([an, a], [bn, b]) => b.newest - a.newest || byName(an, bn));
      for (const [remote, { items }] of ordered) {
        const key = folderKey(s.id, remote);
        const fc = !q && o.collapsed.has(key);
        out.push({ type: 'folder', key, name: remote, depth: 1, collapsed: fc, section: s, remote, hostKind: s.hosts?.[remote], host: s.hostNames?.[remote] });
        if (fc) continue;
        for (const it of items.sort((a, b) => b.time - a.time || byName(a.name, b.name))) out.push(item(it, 2));
      }
      return panel;
    }
    if (sort === 'recent') {
      for (const it of [...matched].sort((a, b) => b.time - a.time || byName(a.name, b.name))) out.push(item(it, 1, fullName(it)));
      return panel;
    }
    const counts = s.picks ? hiddenCounts(s) : null;
    const root: Node = { folders: new Map(), items: [] };
    for (const it of matched) {
      let n = root;
      const dirs = it.name.split('/').slice(0, -1);
      for (const part of it.kind === 'remote' ? [it.remote, ...dirs] : dirs) {
        if (!n.folders.has(part)) n.folders.set(part, { folders: new Map(), items: [] });
        n = n.folders.get(part)!;
      }
      n.items.push(it);
    }
    // One alphabetical list per level, folders and branches mixed (`backup/`,
    // `dev`, `f/`), not folders first; the trunk branches lead it.
    const walk = (n: Node, depth: number, prefix: string) => {
      const entries: ({ folder: string; child: Node } | { leaf: SideItem; name: string })[] = [
        ...[...n.folders].map(([folder, child]) => ({ folder, child })),
        ...n.items.map((leaf) => ({ leaf, name: leaf.name.split('/').pop()! })),
      ];
      const rank = (e: (typeof entries)[number]) => ('leaf' in e ? s.trunks?.[e.leaf.key] ?? Infinity : Infinity);
      entries.sort((a, b) => (rank(a) - rank(b) || 0) || byName('folder' in a ? a.folder : a.name, 'folder' in b ? b.folder : b.name));
      for (const e of entries) {
        if ('leaf' in e) {
          out.push(item(e.leaf, depth, e.name));
          continue;
        }
        const path = prefix ? `${prefix}/${e.folder}` : e.folder;
        const key = folderKey(s.id, path);
        const fc = !q && o.collapsed.has(key);
        const isRemote = s.kind === 'remote' && depth === 1;
        const branchFolder = s.kind === 'local' || s.kind === 'gitflow' || s.kind === 'tags' ? `${path}/` : s.kind === 'remote' && !isRemote ? `${path.slice(path.indexOf('/') + 1)}/` : undefined;
        const c = counts?.get(path);
        const hidden = branchFolder && s.picks ? folderPickHides(s.picks, branchFolder) || (!!c && c.hidden === c.all) : false;
        out.push({
          type: 'folder', key, name: e.folder, depth, collapsed: fc, section: s,
          ...(isRemote ? { remote: e.folder, hostKind: s.hosts?.[e.folder], host: s.hostNames?.[e.folder] } : {}),
          ...(branchFolder ? { branchFolder, hidden } : {}),
        });
        if (!fc) walk(e.child, depth + 1, path);
      }
    };
    walk(root, 1, '');
    return panel;
  });
}
