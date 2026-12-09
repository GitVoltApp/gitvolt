import { Check, FolderGit2, SquarePlus } from 'lucide-react';
import { basename } from '../app/osPath';
import { useRepoContext } from '../app/repoContext';
import { useRuntime } from '../app/runtime';
import { openMenuAt } from '../menu/menuStore';
import { pressOpener } from '../menu/pressDrag';
import type { MenuRow } from '../menu/types';
import { HoverTooltip } from '../ui/HoverTooltip';
import { openWorktreeTab, setActiveWorktree } from '../worktrees/active';
import { worktreeDisplay } from '../worktrees/paths';
import { openRepoFolder } from '../app/coreActions';
import { remotePages, visit, openRemoteLabel } from '../forge/visit';
import { ICONS } from '../menu/icons';
import { loadOpeners, openersSnapshot, openFolderWith } from '../openIn/openers';
import { openInEditorRow } from '../openIn/openerRows';



/** The worktrees, then where the repository opens: the file manager, an editor, each remote's
 * page in the browser. */
export function rows(tabId: string): MenuRow[] {
  loadOpeners().catch(() => {});
  const wts = worktreeRows(tabId);
  const open = openRows(tabId);
  return wts.length && open.length ? [...wts, { kind: 'separator' }, ...open] : [...wts, ...open];
}

function openRows(tabId: string): MenuRow[] {
  const rt = useRuntime.getState().tabs[tabId];
  const repo = rt?.repo;
  if (!repo) return [];
  const worktree = rt.worktree ?? repo.path;
  const { list, error, last } = openersSnapshot();
  const pages = remotePages(tabId);
  return [
    { kind: 'action', id: 'repoMenu.openFolder', label: 'Open in file manager', icon: ICONS.reveal, tooltip: "Open the tab's worktree directory in the file manager", run: () => openRepoFolder(repo.id, worktree) },
    openInEditorRow(list, error, last, (o) => openFolderWith(repo.id, { worktree, path: null }, o), { id: 'repoMenu.openEditor', what: "the tab's worktree directory" }),
    ...pages.map((p): MenuRow => ({ kind: 'action', id: `repoMenu.visit:${p.remote}`, label: openRemoteLabel(p.remote, p.forge, pages.length > 1), icon: ICONS.webPage, tooltip: `Open the project page on ${p.forge} in the browser (${p.url})`, run: () => visit(p.url) })),
  ];
}

function worktreeRows(tabId: string): MenuRow[] {
  const rt = useRuntime.getState().tabs[tabId];
  const wts = rt?.graph?.worktrees ?? [];
  const main = wts.find((w) => w.isMain)?.path ?? rt?.repo?.path ?? '';
  return wts.map((w): MenuRow => ({
    kind: 'action', id: `repo.worktree:${w.path}`,
    label: `${worktreeDisplay(main, w.path)}${w.branch ? ` · ${w.branch.replace(/^refs\/heads\//, '')}` : ''}`,
    icon: w.path === rt?.worktree ? Check : FolderGit2,
    tooltip: w.path === rt?.worktree ? "This tab's worktree" : `Switch this tab to ${worktreeDisplay(main, w.path)}`,
    run: () => setActiveWorktree(tabId, w.path),
    variants: [{ id: 'tab', icon: SquarePlus, tooltip: 'Open in a new tab', run: () => { void openWorktreeTab(tabId, w.path); } }],
  }));
}

/** The palette's "Switch worktree…": the same menu, at the button. */
export function openRepoMenu(tabId: string): void {
  const el = document.querySelector<HTMLElement>(`[data-tab-id="${tabId}"] [data-testid="tb-repo"]`) ?? document.querySelector<HTMLElement>('[data-testid="tb-repo"]');
  if (el) openMenuAt(el, rows(tabId), undefined, () => rows(tabId), 'Worktrees');
}

/** The toolbar's repository field: the repository's name, the active worktree's folder after it
 * when that isn't the main one, and the list of the repository's worktrees to switch between. */
export function RepoButton() {
  const { tabId } = useRepoContext();
  const name = useRuntime((s) => s.tabs[tabId]?.repo?.name);
  const sub = useRuntime((s) => {
    const rt = s.tabs[tabId];
    const main = rt?.graph?.worktrees.find((w) => w.isMain)?.path;
    return rt?.worktree && main && rt.worktree !== main ? basename(rt.worktree) : null;
  });
  return (
    <HoverTooltip content="Worktrees of this repository">
      <button type="button" className="tb-field tb-picker tb-repo" data-testid="tb-repo" aria-haspopup="menu" aria-label={`Repository: ${name}${sub ? ` (${sub})` : ''}`} {...pressOpener((el) => openMenuAt(el, rows(tabId), undefined, () => rows(tabId), 'Worktrees'))}>
        <span className="tb-caption">repository</span>
        <span className="tb-value">{name}{sub && <span className="tb-sub"> · {sub}</span>}</span>
      </button>
    </HoverTooltip>
  );
}
