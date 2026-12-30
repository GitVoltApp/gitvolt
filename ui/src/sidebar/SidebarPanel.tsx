import { PendingMark } from '../pending/PendingMark';
import { onPointerLeftWindow } from '../ui/windowLeave';
import { usePendingAny } from '../pending/store';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ArrowDown, ArrowUp, Boxes, Check, ChevronDown, ChevronRight, Clock, Eye, EyeOff, Folder, FolderOpen, GitBranch, House, ListTree, Tag, TreePine } from 'lucide-react';
import { stashLabel } from './stashLabel';
import { memo, useCallback, useEffect, useMemo, useState, type KeyboardEvent, type ReactNode } from 'react';
import { goToCommit } from '../app/graphNav';
import { useAppState } from '../app/state';
import { useRuntime } from '../app/runtime';
import { RemoteFetchWarning } from './RemoteFetchWarning';
import { RemoteIcon } from '../icons/brands';
import { StashIcon } from '../icons/stash';
import { sidebarFolderMenu, sidebarItemMenu, sidebarRemoteMenu } from '../menu/menuEnv';
import { openContextMenu, type MenuEventLike } from '../menu/menuStore';
import { useContextTarget } from '../menu/contextTarget';
import { useRepoViewStore } from '../repo/store';
import { HoverTooltip } from '../ui/HoverTooltip';
import { useToast } from '../ui/toastStore';
import { HoverCard } from './HoverCard';
import { HEADER_H, ROW_H, rowIndent } from './layout';
import { sectionKey, type FlatRow, type Panel, type SideItem } from './model';
import { PANEL_ACTION } from '../ui/FormPanel';
import { useHeaderActions, sidebarDoubleClick, type HeaderAction } from './itemActions';
import { SectionIcon } from './SectionIcon';
import { UpstreamWarning } from '../branches/UpstreamWarning';
import { SUBMODULE_STATUS_TEXT } from '../submodules/labels';
import { LocalBranchBadge } from '../forge/MrBadge';
import { MrRowMarks, MrStateIcon } from '../forge/MrIcons';
import { openMrView } from '../forge/poll';
import { MrFilterButton } from '../forge/MrFilterButton';
import { ForgeStaleIcon } from '../forge/ForgeStale';
import { RefreshButton } from '../forge/RefreshButton';
import { RemoteLookupWarning, RemoteMainChip } from './RemoteForgeMarks';
import { useForge, useTabForgeField } from '../forge/mrStore';
import { bulkRow, openBulkDelete, writeCtxOf } from '../branches/bulkDelete';
import { folderPicked, hasPicks, pickClick, pickExtend, pickToggle, pickedOf, picksIn, plainPick, shownPicked, useSidebarPicks } from './picks';
import { NameBoxField } from '../names/NameBox';
import { useNameBox } from '../names/store';
import { altClickBranch, altClickFolder, altClickTag, cannotHide, toggleBranch, toggleFolder, toggleTag } from '../presets/altClick';

const NO_PICKS: string[] = [];
const toggle = (list: string[], key: string) => (list.includes(key) ? list.filter((k) => k !== key) : [...list, key]);

export function ItemIcon({ item, tabId }: { item: SideItem; tabId: string }) {
  const pending = usePendingAny(tabId, [item.kind === 'local' || item.kind === 'remote' ? item.branch.fullName : null]);
  if (pending) return <PendingMark action={pending} />;
  if (item.kind === 'local') return item.branch.isHead ? <span className="co-check" aria-label="current branch"><Check size={11} strokeWidth={3} /></span> : <GitBranch size={13} />;
  if (item.kind === 'remote') return <GitBranch size={13} />;
  // Coloured by state: an open one green, a draft grey (its own icon), as on the forge.
  if (item.kind === 'mr') return <MrStateIcon state={item.mr.state} size={13} />;
  if (item.kind === 'worktree') {
    const Icon = item.worktree.isMain ? House : TreePine;
    return <Icon size={13} data-wt={item.worktree.isMain ? 'main' : 'linked'} aria-label={item.worktree.isCurrent ? 'current worktree' : undefined} aria-hidden={item.worktree.isCurrent ? undefined : true} />;
  }
  if (item.kind === 'stash') return <StashIcon size={13} />;
  if (item.kind === 'submodule') return <Boxes size={13} />;
  // An annotated tag's icon is filled, a lightweight one's outlined.
  return item.tag.annotation ? <Tag size={13} fill="currentColor" aria-label="annotated tag" /> : <Tag size={13} />;
}

/**
 * A branch, tag or folder row's leading icon (design D): an eye-off while the open preset hides
 * it; on hover, a button in the same box that hides or shows it as Alt+click does (an eye-off on a
 * shown row, an eye on a hidden one). `toggle` null: it can't be hidden, the icon stays itself.
 */
function HideSlot({ icon, hidden, name, toggle }: { icon: ReactNode; hidden: boolean; name: string; toggle: (() => void) | null }) {
  const rest = hidden ? <EyeOff size={13} className="sb-hidden-icon" aria-hidden /> : icon;
  if (!toggle) return rest;
  return (
    <HoverTooltip content={hidden ? 'Show in the graph' : 'Hide from the graph'}>
      <button
        type="button" tabIndex={-1} className="sb-eye" aria-label={hidden ? `Show ${name} in the graph` : `Hide ${name} from the graph`}
        // The list keeps the keyboard; the row neither selects nor jumps, nor checks out on a double click.
        onMouseDown={(e) => e.preventDefault()}
        onClick={(e) => { e.stopPropagation(); toggle(); }}
        onDoubleClick={(e) => e.stopPropagation()}
      >
        <span className="sb-eye-rest">{rest}</span>
        <span className="sb-eye-hover">{hidden ? <Eye size={13} aria-hidden /> : <EyeOff size={13} aria-hidden />}</span>
      </button>
    </HoverTooltip>
  );
}

/**
 * One stacked sidebar panel: a header (chevron, icon, NAME, count, sort) and, when
 * expanded, its own virtualized tree body with its own keyboard cursor. `height` comes from the
 * stack's layout; the divider (`children`) sits on its bottom edge. Collapse state and sort are
 * per repo (`RepoSettings.collapsed` / `sidebarSort`), as they were before panels.
 */
// --- header actions ---
const NO_ACTIONS: HeaderAction[] = [];

export const SidebarPanel = memo(function SidebarPanel({ panel, height, tabId, repoId, path, onPanelEl, onBodyEl, children }: {
  panel: Panel;
  height: number;
  tabId: string;
  repoId: number;
  path: string;
  /** Stable registrars: the stack keeps each panel's and body's element (direct-DOM drag, focus, scroll-to). */
  onPanelEl: (id: string, el: HTMLElement | null) => void;
  onBodyEl: (id: string, el: HTMLDivElement | null) => void;
  children?: ReactNode;
}) {
  const { section, rows, collapsed } = panel;
  const updateRepo = useAppState((s) => s.updateRepo);
  const headerActions = useHeaderActions((s) => s.bySection[section.id] ?? NO_ACTIONS);
  const store = useRepoViewStore();
  const fetchErrors = useRuntime((s) => s.tabs[tabId]?.remoteFetchErrors);
  const mainRemote = useTabForgeField(tabId, 'target');
  const mainChosen = useTabForgeField(tabId, 'targetChosen');
  const mainKind = useTabForgeField(tabId, 'kind');
  const lookupErrors = useTabForgeField(tabId, 'remoteErrors');
  const view = useRuntime((s) => s.tabs[tabId]?.graph?.view);
  const pinnedRefs = useRuntime((s) => s.tabs[tabId]?.graph?.pinnedRefs);
  const headBranch = useRuntime((s) => s.tabs[tabId]?.graph?.head.branch?.replace(/^refs\/heads\//, '') ?? null);
  const [cursor, setCursor] = useState(0);
  // The branch panels' multi-selection (picks.ts): its rows, and those under a picked folder, show selected.
  const picks = useSidebarPicks((s) => s.byTab[tabId]?.picks[section.id]) ?? NO_PICKS;
  const picked = useMemo(() => shownPicked(rows, picks), [rows, picks]);
  // An MR/PR section's selection is the open view's MR/PR (null in the other sections).
  const openMr = useForge((s) => (section.kind === 'mrs' ? s.byTab[tabId]?.openMr ?? null : null));
  const [hover, setHover] = useState<{ item: SideItem; top: number; left: number } | null>(null);
  // A pointer that leaves the window from a row may never send that row its leave.
  const hovering = hover !== null;
  useEffect(() => (hovering ? onPointerLeftWindow(() => setHover(null)) : undefined), [hovering]);
  const [body, setBody] = useState<HTMLDivElement | null>(null);
  const id = panel.section.id;
  // The Tags panel's folders pick tags.
  const tags = section.kind === 'tags';
  const setPanelRef = useCallback((el: HTMLElement | null) => onPanelEl(id, el), [onPanelEl, id]);
  const setBodyRef = useCallback((el: HTMLDivElement | null) => { setBody(el); onBodyEl(id, el); }, [onBodyEl, id]);
  const bodyH = Math.max(0, height - HEADER_H);
  const v = useVirtualizer({ count: rows.length, getScrollElement: () => body, estimateSize: () => ROW_H, overscan: 10, initialRect: { width: 240, height: bodyH } });

  // A branch being renamed on its row, which comes into view.
  const naming = useNameBox((s) => (s.box?.tabId === tabId && s.box.place.kind === 'side' ? s.box.place.key : null));
  const namingId = useNameBox((s) => (naming === null ? null : s.box?.id));
  useEffect(() => {
    const i = naming === null ? -1 : rows.findIndex((r) => r.key === naming);
    if (i >= 0) v.scrollToIndex(i, { align: 'auto' });
    // Once, as it opens: a refresh doesn't scroll back to it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [namingId]);

  useEffect(() => { setCursor((c) => Math.min(c, Math.max(0, rows.length - 1))); }, [rows.length]);

  useEffect(() => {
    if (openMr === null) return;
    const i = rows.findIndex((r) => r.type === 'item' && r.item.kind === 'mr' && r.item.mr.number === openMr);
    if (i >= 0) setCursor(i);
  }, [openMr, rows]);

  const jump = (item: SideItem, focus = false) => {
    // --- an MR/PR row opens its view ---
    if (item.kind === 'mr') {
      openMrView(tabId, item.mr.number);
      return;
    }
    // A submodule has no commit of this repository to go to: a click only selects it, Enter opens
    // it as its double-click does.
    if (item.kind === 'submodule') {
      if (focus) sidebarDoubleClick({ tabId, store }, item);
      return;
    }
    const missing = () => useToast.getState().show('Not in the loaded history');
    if (!item.target) missing();
    else goToCommit(tabId, item.target, { focus }, missing);
  };
  const flip = (key: string) => updateRepo(path, (r) => ({ ...r, collapsed: toggle(r.collapsed, key) }));
  const activate = (row: FlatRow, focus = false) => (row.type === 'item' ? jump(row.item, focus) : flip(row.key));
  const setOpen = (row: FlatRow, open: boolean) => {
    if (row.type === 'item' || row.collapsed === !open) return false;
    flip(row.key);
    return true;
  };
  const moveTo = (i: number) => {
    const c = Math.max(0, Math.min(rows.length - 1, i));
    setCursor(c);
    v.scrollToIndex(c, { align: 'auto' });
    // In the MR/PR list the selection is the open view: moving it opens that row's.
    const r = rows[c];
    if (section.kind === 'mrs' && r?.type === 'item' && r.item.kind === 'mr' && c !== cursor) openMrView(tabId, r.item.mr.number, 'replace');
  };
  /** The row's context menu: a branch, tag, stash, worktree or MR/PR item, a remote's
   * folder, or a branch folder. */
  const menuOf = (row: FlatRow | undefined, i: number) => {
    if (!row) return null;
    // On a picked row: the selection's menu. A branch folder's has its bulk delete after its own rows.
    if (picked.has(i)) return () => [bulkRow(tabId, pickedOf(tabId), 'Delete the selected branches: a dialog lists each first')];
    if (row.type === 'item') return sidebarItemMenu(store, row.item, tabId);
    const own = row.branchFolder ? sidebarFolderMenu(store, row.branchFolder, !!row.hidden, tags) : row.remote && section.kind === 'remote' ? sidebarRemoteMenu(store, row.remote) : null;
    if (!picksIn(section.kind)) return own;
    const bulk = bulkRow(tabId, folderPicked(tabId, section, row.key), 'Delete every branch in this folder: a dialog lists each first');
    return () => [...(own?.() ?? []), { kind: 'separator' as const }, bulk];
  };
  /** What the row's eye (and H) does: hide or show its branch, tag or folder; null when it can't
   * be hidden (the trunk, the tab's checked-out branch) or is none of those. */
  const hideToggleOf = (row: FlatRow | undefined): (() => void) | null => {
    if (!row) return null;
    if (row.type === 'folder') {
      const folder = row.branchFolder;
      return folder ? () => toggleFolder(tabId, folder, !!row.hidden, tags) : null;
    }
    const it = row.item;
    if (it.kind === 'tag') return () => toggleTag(tabId, it.name);
    if (it.kind !== 'local' && it.kind !== 'remote') return null;
    if (it.presetState !== 'hidden' && cannotHide(view, it.name, headBranch, pinnedRefs)) return null;
    return () => toggleBranch(tabId, it.name);
  };
  // A right-click never moves the active row: the row it was on gets the temporary
  // `data-context` outline while its menu is open instead.
  const [contextKey, openContextFor] = useContextTarget<string>();
  const onRowMenu = (e: MenuEventLike, row: FlatRow, i: number) => {
    const build = menuOf(row, i);
    if (build) openContextFor(row.key, () => openContextMenu(e, build));
    else e.preventDefault();
  };
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const row = rows[cursor];
    // The menu key and Shift+F10: the active row's menu, below that row.
    if ((e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) && !e.ctrlKey && !e.altKey && !e.metaKey) {
      const build = menuOf(row, cursor);
      if (!build) return;
      const at = (body?.querySelector('[data-active="true"]') ?? body)?.getBoundingClientRect();
      openContextMenu({ preventDefault: () => e.preventDefault(), stopPropagation: () => e.stopPropagation(), clientX: at?.left ?? 0, clientY: at?.bottom ?? 0, timeStamp: performance.now() }, build);
      return;
    }
    const page = Math.max(1, Math.floor((body?.clientHeight ?? 240) / ROW_H) - 1);
    const mod = e.ctrlKey || e.metaKey;
    const plain = !mod && !e.altKey && !e.shiftKey;
    const handled = (() => {
      // The selection's keys: Delete or Backspace opens its bulk delete, Ctrl/Cmd+Space toggles the row,
      // Shift+Up/Down take the range.
      if ((e.key === 'Delete' || e.key === 'Backspace') && plain && hasPicks(tabId)) {
        const ctx = writeCtxOf(tabId);
        if (ctx) void openBulkDelete(ctx, pickedOf(tabId));
        return true;
      }
      if (picksIn(section.kind) && e.key === ' ' && mod && !e.shiftKey && !e.altKey) {
        pickToggle(tabId, section.id, rows, cursor);
        return true;
      }
      if (picksIn(section.kind) && (e.key === 'ArrowDown' || e.key === 'ArrowUp') && e.shiftKey && !mod && !e.altKey) {
        const to = Math.max(0, Math.min(rows.length - 1, cursor + (e.key === 'ArrowDown' ? 1 : -1)));
        pickExtend(tabId, section.id, rows, cursor, to);
        moveTo(to);
        return true;
      }
      switch (e.key) {
        case 'ArrowDown': moveTo(cursor + 1); return true;
        case 'ArrowUp': moveTo(cursor - 1); return true;
        case 'Home': moveTo(0); return true;
        case 'End': moveTo(rows.length - 1); return true;
        case 'PageDown': moveTo(cursor + page); return true;
        case 'PageUp': moveTo(cursor - page); return true;
        // Enter moves the keyboard to the graph with the selection; the graph's own
        // Up/Down don't wrap, so the sidebar doesn't either (no spec call for it here).
        case 'Enter': case ' ': if (row) activate(row, true); return true;
        case 'ArrowLeft': return row ? setOpen(row, false) : false;
        case 'ArrowRight': return row ? setOpen(row, true) : false;
        case 'h': case 'H': {
          if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return false;
          hideToggleOf(row)?.();
          return true;
        }
        default: return false;
      }
    })();
    if (handled) { e.preventDefault(); e.stopPropagation(); }
  };
  const onItemEnter = (item: SideItem, el: HTMLElement) => {
    const aside = el.closest('.sidebar')?.getBoundingClientRect().right ?? 240;
    setHover({ item, top: el.getBoundingClientRect().top, left: aside + 6 });
  };

  const sortLabel = `Sort ${section.label}: ${panel.sort}`;
  return (
    <section ref={setPanelRef} className={`sb-panel${collapsed ? ' is-collapsed' : ''}`} aria-label={section.label} data-panel={section.id} style={{ height }}>
      <div className="sb-panel-head" style={{ height: HEADER_H - 1 }}>
        <button type="button" className="sb-panel-toggle" aria-label={section.label} aria-expanded={!collapsed} onClick={() => flip(sectionKey(section.id))}>
          {collapsed ? <ChevronRight size={12} /> : <ChevronDown size={12} />}
          <SectionIcon section={section} />
          <span className="sb-label">{section.label}</span>
          <span className="sb-count" aria-label={`${section.label} count`}>{panel.matched}</span>
        </button>
        {/* --- section header actions (the Worktrees header's +) --- */}
        {headerActions.map((a) => (
          <HoverTooltip key={a.id} content={a.label}>
            <button type="button" className="icon-button sb-head-action" aria-label={a.label} {...{ [PANEL_ACTION]: a.id }} onClick={(e) => { e.stopPropagation(); a.run({ tabId }); }}>
              <a.icon size={13} aria-hidden />
            </button>
          </HoverTooltip>
        ))}
        {/* --- the MR/PR section's warning and filter --- */}
        {section.kind === 'mrs' && <ForgeStaleIcon tabId={tabId} />}
        {section.kind === 'mrs' && <RefreshButton tabId={tabId} label={`Refresh ${section.label.toLowerCase()}`} className="icon-button sb-head-action" />}
        {section.kind === 'mrs' && <MrFilterButton tabId={tabId} path={path} />}
        {section.nests && !collapsed && (
          <HoverTooltip content={panel.sort === 'tree' ? 'Sorted as a directory tree. Click: newest first' : 'Newest first. Click: directory tree'}>
            <button type="button" className="icon-button sb-sort" aria-label={sortLabel} onClick={() => updateRepo(path, (r) => ({ ...r, sidebarSort: { ...r.sidebarSort, [section.id]: panel.sort === 'tree' ? 'recent' : 'tree' } }))}>
              {panel.sort === 'tree' ? <ListTree size={12} /> : <Clock size={12} />}
            </button>
          </HoverTooltip>
        )}
      </div>
      {!collapsed && (
        <div
          ref={setBodyRef}
          className="sb-list"
          role="tree"
          aria-label={`${section.label} items`}
          tabIndex={0}
          data-keep-flyout-focus={section.kind === 'mrs' ? '' : undefined}
          onKeyDown={onKey}
        >
          {rows.length === 0 && <div className="sb-empty">{panel.filtering ? 'No matches' : section.empty ?? 'Nothing here'}</div>}
          <div style={{ height: v.getTotalSize(), position: 'relative' }}>
            {v.getVirtualItems().map((vi) => {
              const row = rows[vi.index];
              if (!row) return null;
              const active = vi.index === cursor;
              const indent = { paddingLeft: rowIndent(row.depth) };
              const style = { transform: `translateY(${vi.start}px)`, height: ROW_H, ...indent };
              if (row.type === 'folder') {
                return (
                  <div
                    key={row.key} role="treeitem" aria-level={row.depth} aria-expanded={!row.collapsed} data-active={active} data-context={row.key === contextKey || undefined}
                    aria-selected={picked.has(vi.index) || undefined}
                    className={`sb-row sb-folder${row.hidden ? ' is-hidden' : ''}`} aria-description={row.hidden ? 'hidden' : undefined} style={style}
                    // Alt+click hides or shows every branch or tag under a folder (presets/altClick.ts);
                    // Ctrl/Cmd or Shift picks it (picks.ts).
                    onClick={(e) => {
                      if (pickClick(tabId, section.id, rows, vi.index, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey })) { setCursor(vi.index); return; }
                      if (row.branchFolder && altClickFolder(tabId, row.branchFolder, !!row.hidden, e, tags)) return;
                      plainPick(tabId, section.id, row.key);
                      setCursor(vi.index); activate(row);
                    }}
                    onContextMenu={(e) => onRowMenu(e, row, vi.index)}
                  >
                    {row.remote
                      ? <RemoteIcon kind={row.hostKind ?? 'generic'} host={row.host} remote={row.remote} size={13} tabId={tabId} />
                      : <HideSlot icon={row.collapsed ? <Folder size={13} /> : <FolderOpen size={13} />} hidden={!!row.hidden} name={`${row.branchFolder ?? row.name}`} toggle={hideToggleOf(row)} />}
                    <span className="sb-label">{row.name}</span>
                    {row.remote && fetchErrors?.[row.remote] && <RemoteFetchWarning remote={row.remote} {...fetchErrors[row.remote]!} />}
                    {row.remote && section.kind === 'remote' && row.remote === mainRemote && <RemoteMainChip remote={row.remote} kind={mainKind} chosen={mainChosen} />}
                    {row.remote && lookupErrors[row.remote] && <RemoteLookupWarning remote={row.remote} reason={lookupErrors[row.remote]!} />}
                  </div>
                );
              }
              const it = row.item;
              if (row.key === naming) {
                // Its box in the name's place; the row's own presses and card gone meanwhile.
                return (
                  <div
                    key={row.key} role="treeitem" aria-level={row.depth} aria-label={it.name} className={`sb-row sb-item${it.kind === 'local' && it.branch.isHead ? ' is-head' : ''}`} style={style}
                    onMouseDown={(e) => { if (!(e.target as HTMLElement).closest('input')) e.preventDefault(); }}
                    onContextMenu={(e) => e.stopPropagation()}
                  >
                    <ItemIcon item={it} tabId={tabId} />
                    <NameBoxField />
                  </div>
                );
              }
              const head = (it.kind === 'local' && it.branch.isHead) || (it.kind === 'worktree' && it.worktree.isCurrent);
              return (
                <div
                  key={row.key}
                  role="treeitem"
                  aria-level={row.depth}
                  aria-label={it.kind === 'stash' ? `stash@{${it.stash.index}}: ${it.name}` : it.name}
                  aria-description={it.presetState === 'hidden' ? 'hidden' : undefined}
                  data-active={active}
                  aria-selected={section.kind === 'mrs' ? it.kind === 'mr' && it.mr.number === openMr : picked.has(vi.index) || undefined}
                  data-context={row.key === contextKey || undefined}
                  data-kind={it.kind}
                  data-sub={it.kind === 'submodule' ? it.submodule.status : undefined}
                  className={`sb-row sb-item${head ? ' is-head' : ''}${it.presetState === 'hidden' ? ' is-hidden' : ''}`}
                  style={style}
                  onClick={(e) => {
                    // Alt+click hides or shows a branch or tag (presets/altClick.ts); it doesn't select.
                    if ((it.kind === 'local' || it.kind === 'remote') && altClickBranch(tabId, it.kind === 'local' ? { local: it.branch.fullName, remotes: [] } : { local: null, remotes: [{ fullName: it.branch.fullName, remote: it.remote }] }, e)) return;
                    if (it.kind === 'tag' && altClickTag(tabId, it.name, e)) return;
                    if (pickClick(tabId, section.id, rows, vi.index, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey })) { setCursor(vi.index); return; }
                    plainPick(tabId, section.id, row.key);
                    setCursor(vi.index); if (it.kind === 'mr') (e.currentTarget.closest('.sb-list') as HTMLElement | null)?.focus({ preventScroll: true }); jump(it); }}
                  onDoubleClick={() => { sidebarDoubleClick({ tabId, store }, it); }}
                  onPointerEnter={(e) => onItemEnter(it, e.currentTarget)}
                  onPointerLeave={() => setHover(null)}
                  onContextMenu={(e) => { setHover(null); onRowMenu(e, row, vi.index); }}
                >
                  {it.kind === 'local' || it.kind === 'remote' || it.kind === 'tag'
                    ? <HideSlot icon={<ItemIcon item={it} tabId={tabId} />} hidden={it.presetState === 'hidden'} name={row.item.kind === 'remote' ? `${row.item.remote}/${it.name}` : it.name} toggle={hideToggleOf(row)} />
                    : <ItemIcon item={it} tabId={tabId} />}
                  {/* An upstream with another branch name, before the name. */}
                  {it.kind === 'local' && it.branch.upstreamMismatch && <UpstreamWarning branch={it.name} upstream={it.branch.upstreamMismatch} size={13} />}
                  <span className="sb-label" title={it.kind === 'stash' ? `stash@{${it.stash.index}}` : undefined}>{it.kind === 'stash' ? <StashText label={row.label} /> : row.label}</span>
                  {it.presetState === 'folded' && <span className="sb-state">folded</span>}
                  {it.kind === 'submodule' && it.submodule.status !== 'current' && <span className="sb-state">{SUBMODULE_STATUS_TEXT[it.submodule.status]}</span>}
                  {it.kind === 'local' && (it.branch.ahead > 0 || it.branch.behind > 0) && <span className="sb-ab" aria-label={`${it.branch.ahead} ahead, ${it.branch.behind} behind`}><span>{it.branch.ahead}<ArrowUp size={12} strokeWidth={2.5} aria-hidden /></span><span>{it.branch.behind}<ArrowDown size={12} strokeWidth={2.5} aria-hidden /></span></span>}
                  {/* --- the branch's MR/PR badge --- */}
                  {it.kind === 'local' && <LocalBranchBadge tabId={tabId} upstream={it.branch.upstream} />}
                  {/* --- an MR/PR row's pipeline and auto-merge marks --- */}
                  {it.kind === 'mr' && <MrRowMarks kind={it.forge} mr={it.mr} />}
                </div>
              );
            })}
          </div>
        </div>
      )}
      {children}
      {hover && <HoverCard item={hover.item} repoId={repoId} top={hover.top} left={hover.left} />}
    </section>
  );
});

function StashText({ label }: { label: string }) {
  const { text, branch } = stashLabel(label);
  return <>{text}{branch && <span className="sb-dim"> {branch}</span>}</>;
}
