import { ChevronDown, ChevronRight, ChevronsDownUp, ChevronsUpDown, FolderGit2, FolderOpen, FolderPlus, Plus, X } from 'lucide-react';
import { useCallback, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import type { RepoGroup } from '../api/gen/RepoGroup';
import { useTilde } from '../app/appInfo';
import { useAppState } from '../app/state';
import { useContextTarget } from '../menu/contextTarget';
import { openContextMenu, type MenuEventLike } from '../menu/menuStore';
import { ClearableInput } from '../ui/ClearableInput';
import { HoverTooltip } from '../ui/HoverTooltip';
import { groupColour, groupRowMenu, openAllText, repoRowMenu } from './groupMenu';
import { AddRepos, type Adding } from './AddRepos';
import { ChangesView, useChanges } from './GroupChanges';
import { groupRows, groupsToOpen, newGroupColor, repoCount, repoGroups, setAllOpen, setGroupOpen, setRepoInGroup, type GroupRow, type GroupToOpen } from './groupModel';
import { useNaming } from './useNaming';

/** A tree row's indent for each level. */
const INDENT = 16;

/**
 * The Open page's Groups: the profile's groups of repositories as a tree, folded and opened as VS Code's explorer (a click, or
 * ←/→, which also go to the group a row is in and to a group's first row), all at once with the buttons over them. A
 * repository's row opens it; both kinds of row have a menu (right-click, the menu key). A group's folder opens all the
 * repositories in it, its + chooses them, from those known (Recent, and `folders`' as Your repos lists them) or a
 * directory. A new group, or one renamed, is named in its row (`useNaming`). Each says what isn't committed yet in it, read only
 * while it's `shown`.
 */
export function RepoGroups({ shown, folders, onOpen, onOpenAll }: { shown: boolean; folders: string[]; onOpen(path: string): void; onOpenAll(opens: GroupToOpen[]): void }) {
  const stored = useAppState((s) => s.profile.repoGroups);
  const openIds = useAppState((s) => s.profile.openRepoGroups);
  const profileId = useAppState((s) => s.profile.id);
  const update = useAppState((s) => s.updateProfile);
  const tilde = useTilde();
  const [filter, setFilter] = useState('');
  const groups = useMemo(() => repoGroups({ repoGroups: stored }), [stored]);
  const changes = useChanges(groups, shown);
  // By its key, so the keyboard's row stays itself as others fold; gone, the first.
  const [active, setActive] = useState<string | null>(null);
  // Once the box is gone: the keyboard to the tree, or with no group, to New group.
  const refocus = useRef(false);
  const { naming, start, onPress, box } = useNaming(`${profileId} ${shown}`, (id, by) => {
    const p = useAppState.getState().profile;
    // A filter the group doesn't match would hide it.
    if (id && !groupRows(repoGroups(p), p.openRepoGroups, filter).some((r) => r.key === id)) setFilter('');
    if (by === 'blur') return;
    if (id) setActive(id);
    refocus.current = true;
  });
  const inside = naming && 'parent' in naming ? naming.parent : null;
  // The group a new one is being named in is open meanwhile.
  const rows = useMemo(() => groupRows(groups, inside ? [...(openIds ?? []), inside] : openIds, filter), [groups, openIds, filter, inside]);
  const at = Math.max(0, rows.findIndex((r) => r.key === active));
  const [contextKey, openContextFor] = useContextTarget<string>();
  const tree = useRef<HTMLDivElement>(null);
  const newButton = useRef<HTMLButtonElement>(null);
  const uid = useId();
  const [adding, setAdding] = useState<Adding | null>(null);
  const stopAdding = useCallback(() => setAdding(null), []);

  useEffect(() => {
    if (active !== null) tree.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [active]);

  useEffect(() => {
    if (naming || !refocus.current) return;
    refocus.current = false;
    (tree.current ?? newButton.current)?.focus({ preventScroll: true });
  }, [naming]);

  // What a filter found stays open: folding would hide it.
  const fold = (r: GroupRow, open: boolean) => {
    if (r.kind === 'group' && !filter.trim()) update((p) => setGroupOpen(p, r.key, open));
  };
  const activate = (r: GroupRow) => {
    if (r.kind === 'repo') onOpen(r.repo.path);
    else fold(r, !r.open);
  };
  const openAll = (g: RepoGroup) => onOpenAll(groupsToOpen(groups, g.id));
  const menuOf = (r: GroupRow) => (r.kind === 'repo' ? repoRowMenu(r.repo, () => onOpen(r.repo.path), r.group)
    : groupRowMenu(r.group, () => openAll(r.group), (anchor) => setAdding({ id: r.group.id, anchor, opener: null }), start));
  const showMenu = (e: MenuEventLike, r: GroupRow) => openContextFor(r.key, () => openContextMenu(e, () => menuOf(r)));

  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const r = rows[at];
    if (!r || e.ctrlKey || e.altKey || e.metaKey) return;
    if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
      const box = tree.current?.querySelector('[data-active="true"]')?.getBoundingClientRect();
      showMenu({ preventDefault: () => e.preventDefault(), stopPropagation: () => e.stopPropagation(), clientX: box?.left ?? 0, clientY: box?.bottom ?? 0, timeStamp: performance.now() }, r);
      return;
    }
    if (e.shiftKey) return;
    const go = (i: number) => setActive(rows[Math.max(0, Math.min(rows.length - 1, i))].key);
    switch (e.key) {
      case 'ArrowDown': go(at + 1); break;
      case 'ArrowUp': go(at - 1); break;
      case 'Home': go(0); break;
      case 'End': go(rows.length - 1); break;
      case 'Enter': case ' ': activate(r); break;
      case 'ArrowLeft': {
        if (r.kind === 'group' && r.open && !filter.trim()) fold(r, false);
        else {
          const up = rows.findLastIndex((x, i) => i < at && x.depth < r.depth);
          if (up >= 0) go(up);
        }
        break;
      }
      case 'ArrowRight': {
        if (r.kind !== 'group') break;
        if (!r.open) fold(r, true);
        else if (rows[at + 1]?.depth > r.depth) go(at + 1);
        break;
      }
      default: return;
    }
    e.preventDefault();
    e.stopPropagation();
  };

  // Beside its box, a press on the row being named leaves the box the keyboard.
  const keep = (e: MouseEvent) => e.preventDefault();
  const above = inside ? rows.findIndex((r) => r.key === inside) : -1;
  const newRow = naming && 'parent' in naming && (above >= 0 || !inside) && (
    <div key="new" role="treeitem" aria-level={above >= 0 ? rows[above].depth + 1 : 1} aria-label="New group" className="open-tree-row naming" style={{ paddingLeft: 6 + (above >= 0 ? rows[above].depth : 0) * INDENT }} onMouseDown={keep}>
      <ChevronDown size={14} className="open-tree-icon" aria-hidden />
      <span className="open-group-dot" style={{ background: groupColour(newGroupColor(groups)) }} aria-hidden />
      {box(naming)}
    </div>
  );

  return (
    <section className={`open-section open-box${groups.length ? '' : ' open-box-fit'}`} aria-label="Groups">
      <div className="open-groups-head">
        {groups.length === 0 ? <p className="open-groups-none">Group repositories your way: one can be in several groups, and groups can hold groups.</p>
          : <ClearableInput className="open-filter" placeholder="Filter groups" aria-label="Filter groups" value={filter} onChange={(e) => setFilter(e.target.value)} onClear={() => setFilter('')} spellCheck={false} />}
        {groups.length > 0 && ([['Collapse all', 'Collapse every group', false, ChevronsDownUp], ['Expand all', 'Expand every group', true, ChevronsUpDown]] as const).map(([label, tip, to, Icon]) => (
          <HoverTooltip key={label} content={tip}>
            <button type="button" className="open-btn open-btn-icon" aria-label={label} onClick={() => update((p) => setAllOpen(p, to))}><Icon size={14} /></button>
          </HoverTooltip>
        ))}
        <HoverTooltip content="Make a group of repositories"><button ref={newButton} type="button" className="open-btn" onClick={() => start({ parent: null })}><FolderPlus size={14} /> New group</button></HoverTooltip>
      </div>
      {(groups.length > 0 || newRow) && (
          <div className="open-scroll">
            {rows.length === 0 && !newRow ? <p className="dim">No group or repository matches.</p> : (
              <div ref={tree} className="open-tree" role="tree" aria-label="Groups" tabIndex={0} aria-activedescendant={rows.length ? `${uid}-${at}` : undefined} onKeyDown={onKey} onPointerDownCapture={onPress}>
                {!inside && newRow}
                {rows.flatMap((r, i) => {
                  const n = r.kind === 'group' ? repoCount(r.opens) : 0;
                  const renaming = naming && 'id' in naming && naming.id === r.key;
                  const drawn = (
                    <div
                      key={r.key} id={`${uid}-${i}`} role="treeitem" aria-level={r.depth} aria-expanded={r.kind === 'group' ? r.open : undefined}
                      aria-label={r.kind === 'repo' ? r.repo.name : r.group.name} data-active={i === at} data-context={r.key === contextKey || undefined}
                      className={`open-tree-row${renaming ? ' naming' : ''}`} style={{ paddingLeft: 6 + (r.depth - 1) * INDENT }}
                      onMouseDown={renaming ? keep : undefined}
                      onClick={renaming ? undefined : () => { setActive(r.key); activate(r); }}
                      onContextMenu={renaming ? undefined : (e) => { setActive(r.key); showMenu(e, r); }}
                    >
                      {r.kind === 'group' ? (
                        <>
                          {r.open ? <ChevronDown size={14} className="open-tree-icon" aria-hidden /> : <ChevronRight size={14} className="open-tree-icon" aria-hidden />}
                          <span className="open-group-dot" style={{ background: groupColour(r.group.color) }} aria-hidden />
                          {renaming ? box(naming, r.group.name) : <span className="open-name open-tree-name">{r.group.name}</span>}
                          <ChangesView repos={r.opens.flatMap((o) => o.repos)} changes={changes} />
                          {n > 0 && <span className="dim open-when" aria-label={`${n} ${n === 1 ? 'repository' : 'repositories'}`}>{n}</span>}
                          {n > 0 && (
                            <HoverTooltip content={openAllText(r.group.name, r.opens)}>
                              <button type="button" tabIndex={-1} className="open-icon-btn" aria-label={`Open all in ${r.group.name}`} onClick={(e) => { e.stopPropagation(); openAll(r.group); }}><FolderOpen size={13} /></button>
                            </HoverTooltip>
                          )}
                          <HoverTooltip content={`Choose the repositories in ${r.group.name}`}>
                            <button
                              type="button" tabIndex={-1} className={`open-icon-btn${n ? '' : ' open-add-repos'}`} aria-label={`Add repositories to ${r.group.name}`} aria-haspopup="listbox"
                              onClick={(e) => { e.stopPropagation(); const el = e.currentTarget; setAdding(adding?.id === r.group.id ? null : { id: r.group.id, anchor: el.getBoundingClientRect(), opener: el }); }}
                            >
                              <Plus size={13} />{n === 0 && 'Add repositories'}
                            </button>
                          </HoverTooltip>
                        </>
                      ) : (
                        <>
                          <FolderGit2 size={13} className="open-tree-icon" aria-hidden />
                          <HoverTooltip content={r.repo.path}><span className="open-tree-repo"><span className="open-name">{r.repo.name}</span><span className="dim open-path">{tilde(r.repo.path)}</span></span></HoverTooltip>
                          <ChangesView repos={[r.repo]} changes={changes} />
                          <HoverTooltip content={`Remove from ${r.group.name} (the repository is untouched)`}>
                            <button type="button" tabIndex={-1} className="open-icon-btn" aria-label={`Remove ${r.repo.name} from ${r.group.name}`} onClick={(e) => { e.stopPropagation(); update((p) => setRepoInGroup(p, r.group.id, r.repo, false)); }}><X size={13} /></button>
                          </HoverTooltip>
                        </>
                      )}
                    </div>
                  );
                  return i === above ? [drawn, newRow] : drawn;
                })}
              </div>
            )}
          </div>
      )}
      {adding && <AddRepos key={adding.id} adding={adding} folders={folders} onClose={stopAdding} />}
    </section>
  );
}
