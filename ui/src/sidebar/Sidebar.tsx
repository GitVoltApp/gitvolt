
import { ChevronLeft } from 'lucide-react';
import { useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useRepoContext } from '../app/repoContext';
import { useRuntime } from '../app/runtime';
import { useDiffOpen, useFocusZone } from '../app/seams1b';
import { EMPTY_REPO_SETTINGS, useAppState } from '../app/state';
import { leaveFileView, useCenterViewSidebar } from '../repo/centerView';
import { mrSection, refreshMrList, withMrSection } from '../forge/mrSection';
import { forgeOf, patchForge, useTabForgeField } from '../forge/mrStore';
import { PresetButton } from '../presets/PresetButton';
import { useCurrentPreset } from '../presets/store';
import { ClearableInput } from '../ui/ClearableInput';
import { HoverTooltip } from '../ui/HoverTooltip';
import { PanelResizer } from '../repo/PanelResizer';
import { dividerTargets, layoutPanels } from './layout';
import { buildPanels, sectionKey, sectionsOf } from './model';
import { NarrowStrip } from './NarrowStrip';
import { PanelDivider } from './PanelDivider';
import { registerSidebarFilter, registerSidebarRows } from './sidebarNav';
import { setPickSource } from './picks';
import { SidebarPanel } from './SidebarPanel';
import './sidebar.css';
import { displayChord } from '../ui/platformKeys';

const NO_WEIGHTS: Record<string, number> = {};
export const DEFAULT_SIDEBAR_W = 240;
const MIN_W = 160;
const MAX_W = 480;

/**
 * The left sidebar: stacked panels (Local, Remote, Worktrees, Stashes, Tags, and
 * Submodules when the active worktree has any), each
 * with its own header and virtualized body, sharing the column's height; dividers between
 * expanded panels resize them. One filter box filters every panel; a (<) button beside it
 * switches to the narrow icon strip. Panel collapse is per repo (`RepoSettings.collapsed`), sort
 * per panel per repo (`sidebarSort`); panel heights, the width and the narrow flag are per
 * profile. Narrow mode shows when the profile's own toggle (Ctrl+B) is set, or while the tab's
 * diff takeover is open — the user is looking at a file, not the branch list,
 * so the sidebar steps out of the way without losing its state. A file view on top (File History,
 * Blame) narrows it too, and a click on the strip leaves the view for the graph; the
 * rebase editor takes its place altogether while it's open (nothing here may navigate
 * away from a plan).
 *
 * The hover card shows immediately on hover (no delay): only its "Last push"
 * line waits on the backend, with its own loading placeholder.
 */
export function Sidebar() {
  const { tabId, repoId, path } = useRepoContext();
  const payload = useRuntime((s) => s.tabs[tabId]?.sidebar);
  const view = useRuntime((s) => s.tabs[tabId]?.graph?.view);
  const worktree = useRuntime((s) => s.tabs[tabId]?.worktree ?? s.tabs[tabId]?.repo?.worktree ?? null);
  const rs = useAppState((s) => s.profile.repos[path]) ?? EMPTY_REPO_SETTINGS;
  const width = useAppState((s) => s.profile.sidebarWidth);
  const manualNarrow = useAppState((s) => s.profile.sidebarNarrow);
  const weights = useAppState((s) => s.profile.sidebarPanels) ?? NO_WEIGHTS;
  const updateProfile = useAppState((s) => s.updateProfile);
  const updateRepo = useAppState((s) => s.updateRepo);
  const diffOpen = useDiffOpen(tabId);
  const viewSidebar = useCenterViewSidebar(tabId);
  const [filter, setFilter] = useState('');
  const [avail, setAvail] = useState(600);
  const filterRef = useRef<HTMLInputElement>(null);
  const asideRef = useRef<HTMLElement>(null);
  const stackRef = useRef<HTMLDivElement>(null);
  const panelEls = useRef(new Map<string, HTMLElement>());
  const bodyEls = useRef(new Map<string, HTMLDivElement>());
  const scrollTo = useRef<string | null>(null);
  const narrow = manualNarrow || diffOpen || viewSidebar === 'narrow';

  // --- the MR/PR section, after Remote, with the repository's filter ---
  const forgeKind = useTabForgeField(tabId, 'kind');
  const forgeList = useTabForgeField(tabId, 'list');
  const forgeFilter = useTabForgeField(tabId, 'filter');
  const forgeError = useTabForgeField(tabId, 'error');
  const mrs = useMemo(() => mrSection({ kind: forgeKind, list: forgeList, filter: forgeFilter, error: forgeError }), [forgeKind, forgeList, forgeFilter, forgeError]);
  const savedFilter = rs.mrFilter ?? 'all';
  useEffect(() => {
    if (forgeOf(tabId).filter === savedFilter) return;
    patchForge(tabId, { filter: savedFilter });
    void refreshMrList(tabId);
  }, [tabId, savedFilter]);

  const presetId = useCurrentPreset(tabId).current.preset.id;
  const picks = rs.branchPicks?.[presetId];
  const base = useMemo(() => (payload ? sectionsOf(payload, view, picks, worktree) : null), [payload, view, picks, worktree]);
  const sections = useMemo(() => (base ? withMrSection(base, mrs) : []), [base, mrs]); // A poll rebuilds only the MR/PR section
  const collapsed = useMemo(() => new Set(rs.collapsed), [rs.collapsed]);
  // The box shows each key at once; the panels follow when the main thread is free (thousands of branches).
  const shownFilter = useDeferredValue(filter);
  const panels = useMemo(() => buildPanels(sections, { filter: shownFilter, sort: rs.sidebarSort, collapsed }), [sections, shownFilter, rs.sidebarSort, collapsed]);
  // What a picked folder's branches are read from (picks.ts).
  useEffect(() => setPickSource(tabId, sections, shownFilter), [tabId, sections, shownFilter]);
  const specs = useMemo(() => panels.map((p) => ({ id: p.section.id, collapsed: p.collapsed, weight: weights[p.section.id] })), [panels, weights]);
  const heights = useMemo(() => layoutPanels(avail, specs), [avail, specs]);
  const targets = useMemo(() => dividerTargets(specs), [specs]);
  const zone = useFocusZone('sidebar', asideRef);

  useEffect(() => registerSidebarFilter(tabId, () => { filterRef.current?.focus(); filterRef.current?.select(); }), [tabId]);

  // Where Rename finds a branch's row (names/store.ts).
  const hidden = narrow || viewSidebar === 'hide';
  useEffect(() => (hidden ? undefined : registerSidebarRows(tabId, (fullName, key) => {
    const rows = panels.flatMap((p) => (p.collapsed ? [] : p.rows)).filter((r) => r.type === 'item' && r.item.kind === 'local' && r.item.branch.fullName === fullName);
    return (rows.find((r) => r.key === key) ?? rows.find((r) => r.key === fullName) ?? rows[0])?.key ?? null;
  })), [tabId, panels, hidden]);

  // The stack's height, which the expanded panels share.
  useLayoutEffect(() => {
    const el = stackRef.current;
    if (!el) return;
    const measure = () => { const h = Math.floor(parseFloat(getComputedStyle(el).height) || el.clientHeight); if (h > 0) setAvail(h); };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [narrow]);

  // After the narrow strip's icon expanded the sidebar: bring that panel into view.
  useLayoutEffect(() => {
    const id = scrollTo.current;
    if (!id || narrow) return;
    scrollTo.current = null;
    panelEls.current.get(id)?.scrollIntoView?.({ block: 'nearest' });
  });

  const onPanelEl = useCallback((id: string, el: HTMLElement | null) => { if (el) panelEls.current.set(id, el); else panelEls.current.delete(id); }, []);
  const onBodyEl = useCallback((id: string, el: HTMLDivElement | null) => { if (el) bodyEls.current.set(id, el); else bodyEls.current.delete(id); }, []);
  const focusFirstBody = () => {
    const first = panels.find((p) => !p.collapsed);
    if (first) bodyEls.current.get(first.section.id)?.focus();
  };

  const commitPair = (i: number, j: number, upper: number, lower: number) =>
    updateProfile((p) => {
      const next = { ...p.sidebarPanels };
      panels.forEach((pn, k) => { if (!pn.collapsed) next[pn.section.id] = heights[k]; });
      next[panels[i].section.id] = upper;
      next[panels[j].section.id] = lower;
      return { ...p, sidebarPanels: next };
    });

  // A double-click on one divider resets just that divider: its two panels share their
  // combined height evenly again, the others keep theirs.
  const resetPair = (i: number, j: number) => {
    const total = heights[i] + heights[j];
    const upper = Math.round(total / 2);
    commitPair(i, j, upper, total - upper);
  };

  const pick = (id: string) => {
    leaveFileView(tabId);
    scrollTo.current = id;
    updateRepo(path, (r) => ({ ...r, collapsed: r.collapsed.filter((k) => k !== sectionKey(id)) }));
    updateProfile((p) => ({ ...p, sidebarNarrow: false }));
  };

  // The edge's drag writes the width straight to the aside and commits it once, on release (as the
  // right panel's): a profile write per pointer move re-rendered everything that reads the profile.
  const setWidth = (w: number) => updateProfile((p) => ({ ...p, sidebarWidth: w }));

  if (viewSidebar === 'hide') return null;
  const expand = () => {
    leaveFileView(tabId);
    updateProfile((p) => ({ ...p, sidebarNarrow: false }));
  };
  if (narrow) return <NarrowStrip panels={panels} onExpand={expand} onPick={pick} />;

  return (
    <aside ref={asideRef} className="sidebar" style={{ width }} aria-label="Sidebar" {...zone}>
      <div className="sb-filter">
        <HoverTooltip content={`Collapse sidebar (${displayChord('Mod+B')})`}>
          <button type="button" className="sb-collapse" aria-label="Collapse sidebar" onClick={() => updateProfile((p) => ({ ...p, sidebarNarrow: true }))}><ChevronLeft size={14} /></button>
        </HoverTooltip>
        <ClearableInput
          ref={filterRef}
          placeholder={`Filter (${displayChord('Mod+Alt+F')})`}
          aria-label="Filter branches"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          onClear={() => setFilter('')}
          onKeyDown={(e) => {
            if (e.key === 'Escape') { setFilter(''); focusFirstBody(); }
            if (e.key === 'ArrowDown') { focusFirstBody(); e.preventDefault(); }
          }}
        />
        <PresetButton tabId={tabId} />
      </div>
      <div ref={stackRef} className="sb-stack">
        {panels.map((panel, i) => {
          const j = targets[i];
          return (
            <SidebarPanel key={panel.section.id} panel={panel} height={heights[i]} tabId={tabId} repoId={repoId} path={path} onPanelEl={onPanelEl} onBodyEl={onBodyEl}>
              {j !== null && j !== undefined && (
                <PanelDivider
                  label={`Resize ${panel.section.label} and ${panels[j].section.label}`}
                  upperH={heights[i]}
                  lowerH={heights[j]}
                  getEls={() => [panelEls.current.get(panel.section.id) ?? null, panelEls.current.get(panels[j].section.id) ?? null]}
                  onCommit={(u, l) => commitPair(i, j, u, l)}
                  onReset={() => resetPair(i, j)}
                />
              )}
            </SidebarPanel>
          );
        })}
      </div>
      <PanelResizer className="sb-resize" label="Resize sidebar" grows="right" width={width} min={MIN_W} max={MAX_W} defaultWidth={DEFAULT_SIDEBAR_W} onChange={setWidth} panelRef={asideRef} />
    </aside>
  );
}
