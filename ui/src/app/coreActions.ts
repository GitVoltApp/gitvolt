import { ArrowLeftToLine, ArrowRightToLine, Code, Copy, CopyPlus, FileX, FolderOpen, FolderPlus, Globe, Info, RotateCcw, Server, X } from 'lucide-react';
import { errorMessage } from '../api/client';
import type { Profile } from '../api/gen/Profile';
import { copyText } from '../api/transport';
import { useToast } from '../ui/toastStore';
import { activeRuntime, activeStore, activeTab, registerActions, type Action } from './actions';
import { useAbout } from './About';
import { useOpenUi } from '../open/openUi';
import { OPEN_REMOTE_TOOLTIP } from '../open/remoteExperimental';
import { useAppState } from './state';
import { guardTabClose } from '../diff/workingCopy';
import { activateTab, closeTab, cycleTab, openBlankTab, reopenClosed } from './tabs';
import { isMac } from '../ui/platformKeys';
import { loadOpeners, openersSnapshot, openFolderWith } from '../openIn/openers';
import { defaultOpener, folderEditors, NO_FOLDER_EDITOR } from '../openIn/openerRows';
import { branchPage, remotePageEntries, remotePages, visit } from '../forge/visit';
import { usePalette } from '../palette/Palette';

/**
 * The shell's own actions: tabs and the current repo. Features register theirs in
 * their own modules (fetch, clone, find, the sidebar, settings, the palette), imported from
 * `features.ts`. The tab bar's own feature module (`tabs/features.ts`) registers the `header`
 * and `overlay` slots and the tab context menu; its actions live here.
 */
const update = (fn: (p: Profile) => Profile) => useAppState.getState().updateProfile(fn);
const repoTab = () => {
  const t = activeTab();
  return t?.kind === 'repo' && t.path ? t : null;
};
const tabCount = () => useAppState.getState().profile.tabs.length;

/** Ctrl+Shift+T and the tab menu's Reopen: the last closed tab, back where it was. */
export function reopenLastClosed(): void {
  const r = reopenClosed(useAppState.getState().profile);
  if (r) useAppState.getState().setProfile(r.profile);
}

/** Shows `worktree`'s own folder in the file manager (the tab menu's "Open in file manager", and
 * `repo.openFolder`). */
export function openRepoFolder(repoId: number, worktree: string): void {
  openFolderWith(repoId, { worktree, path: null });
}

/** Opens `worktree` in the default editor that opens folders (`repo.openEditor`), listing the
 * editors first if they never were; a toast when there's none. */
export function openRepoInEditor(repoId: number, worktree: string): void {
  const toast = (m: string) => useToast.getState().show(m);
  loadOpeners().then((list) => {
    const editor = defaultOpener(folderEditors(list), openersSnapshot().last);
    if (editor) openFolderWith(repoId, { worktree, path: null }, editor);
    else toast(NO_FOLDER_EDITOR);
  }, (e: unknown) => toast(`Couldn't list editors: ${errorMessage(e)}`));
}

/** What the tab bar's empty space starts (its "Open" button, double click and menu): the same as
 * the `file.*` actions, but the tab goes to the far right of the strip, not after the active one. */
export function openFromStrip(kind: 'open' | 'clone' | 'remote' = 'open'): void {
  const { profile, tabId } = openBlankTab(useAppState.getState().profile, undefined, true);
  useAppState.getState().setProfile(profile);
  if (kind !== 'open') useOpenUi.getState().ask(tabId, kind);
}

/** A new Open tab for its Clone or its Remote section. */
function openFor(form: 'clone' | 'remote'): void {
  const { profile, tabId } = openBlankTab(useAppState.getState().profile);
  useAppState.getState().setProfile(profile);
  useOpenUi.getState().ask(tabId, form);
}

const off = registerActions([
  {
    id: 'file.openRepo', label: 'Open repository…', group: 'File', icon: FolderPlus, tooltip: 'Open the Open Repository screen in a new tab', shortcuts: ['Mod+O'],
    run: () => update((p) => openBlankTab(p).profile),
  },
  {
    id: 'file.clone', label: 'Clone repository…', group: 'File', icon: CopyPlus, tooltip: 'Clone a repository into a new tab',
    run: () => openFor('clone'),
  },
  {
    id: 'file.openRemote', label: 'Open remote repository…', group: 'File', icon: Server, tooltip: OPEN_REMOTE_TOOLTIP,
    // The web UI can't start ssh or docker: the Open screen's Remote section says it's the desktop app's.
    run: () => openFor('remote'),
  },
  // Ctrl+W (the user's words: "close tab aka close repo, or close file like ESC if a
  // file is open"): with a file open it closes that file, else the tab — one or the other per
  // press, never both. Registered first, so it takes the chord while a file is open.
  {
    id: 'file.closeFile', label: 'Close file', group: 'File', icon: FileX, tooltip: 'Close the open file and go back to the graph', shortcuts: ['Mod+W'],
    when: () => activeStore()?.getState().diff != null,
    run: () => activeStore()?.getState().closeDiff(),
  },
  {
    id: 'file.closeTab', label: 'Close tab', group: 'File', icon: X, tooltip: 'Close the current tab', shortcuts: ['Mod+W'],
    when: () => !!activeTab(),
    run: () => {
      const t = activeTab();
      if (t) guardTabClose([t.id], () => update((p) => closeTab(p, t.id)));
    },
  },
  {
    id: 'file.reopenTab', label: 'Reopen closed tab', group: 'File', icon: RotateCcw, tooltip: 'Reopen the most recently closed tab', shortcuts: ['Mod+Shift+T'],
    when: () => useAppState.getState().profile.closedTabs.length > 0,
    run: reopenLastClosed,
  },
  {
    id: 'view.nextTab', label: 'Next tab', group: 'View', icon: ArrowRightToLine, tooltip: 'Switch to the next tab', shortcuts: ['Ctrl+Tab', 'Ctrl+PageDown', ...(isMac() ? ['Cmd+Shift+]'] : [])],
    when: () => tabCount() > 1,
    run: () => update((p) => cycleTab(p, 1)),
  },
  {
    id: 'view.prevTab', label: 'Previous tab', group: 'View', icon: ArrowLeftToLine, tooltip: 'Switch to the previous tab', shortcuts: ['Ctrl+Shift+Tab', 'Ctrl+PageUp', ...(isMac() ? ['Cmd+Shift+['] : [])],
    when: () => tabCount() > 1,
    run: () => update((p) => cycleTab(p, -1)),
  },
  // Ctrl+1…8 (⌘1…8 on macOS) go to that tab, Ctrl+9 to the last one, as in browsers. Not in the hamburger.
  ...Array.from({ length: 8 }, (_, i): Action => ({
    id: `view.tab${i + 1}`, label: `Go to tab ${i + 1}`, group: 'View', icon: ArrowRightToLine, tooltip: `Switch to tab ${i + 1}`, shortcuts: [`Mod+${i + 1}`], menu: false,
    when: () => tabCount() > i,
    run: () => update((p) => (p.tabs[i] ? activateTab(p, p.tabs[i].id) : p)),
  })),
  {
    id: 'view.lastTab', label: 'Go to the last tab', group: 'View', icon: ArrowRightToLine, tooltip: 'Switch to the last tab', shortcuts: ['Mod+9'], menu: false,
    when: () => tabCount() > 1,
    run: () => update((p) => (p.tabs.length ? activateTab(p, p.tabs[p.tabs.length - 1].id) : p)),
  },
  {
    id: 'repo.copyPath', label: 'Copy repository path', group: 'Repository', icon: Copy, tooltip: 'Copy the current repository\'s directory path',
    when: () => !!repoTab(),
    run: async () => {
      const t = repoTab();
      if (!t?.path) return;
      await copyText(t.path).then(() => useToast.getState().show('Copied'), () => useToast.getState().show('Copy failed'));
    },
  },
  {
    id: 'repo.openFolder', label: 'Open repository in file manager', group: 'Repository', icon: FolderOpen, tooltip: "Open the tab's worktree directory in the file manager",
    when: () => !!activeRuntime()?.repo,
    run: () => {
      // The tab's active worktree, not the repository's main one.
      const rt = activeRuntime();
      if (rt?.repo) openRepoFolder(rt.repo.id, rt.worktree ?? rt.repo.path);
    },
  },
  {
    id: 'repo.openEditor', label: 'Open repository in editor', group: 'Repository', icon: Code, tooltip: "Open the tab's worktree directory in the default editor",
    when: () => !!activeRuntime()?.repo,
    run: () => {
      const rt = activeRuntime();
      if (rt?.repo) openRepoInEditor(rt.repo.id, rt.worktree ?? rt.repo.path);
    },
  },
  {
    // One remote: its page at once; several: the palette lists them.
    id: 'repo.visitRemote', label: 'Open repository on its forge…', group: 'Repository', icon: Globe, tooltip: "Open a remote's project page on its forge in the browser",
    when: () => { const t = activeTab(); return !!t && remotePages(t.id).length > 0; },
    run: () => {
      const t = activeTab();
      if (!t) return;
      const pages = remotePages(t.id);
      if (pages.length === 1) visit(pages[0].url);
      else if (pages.length > 1) usePalette.getState().choose({ title: 'Remotes', placeholder: 'Open a remote in its forge', entries: remotePageEntries(t.id) });
    },
  },
  {
    id: 'repo.visitBranch', label: 'Open branch on its forge', group: 'Repository', icon: Globe, tooltip: "Open the current branch's page on its upstream's forge in the browser",
    when: () => { const t = activeTab(); const p = t ? branchPage(t.id) : null; return !!p && 'url' in p; },
    run: () => {
      const t = activeTab();
      const p = t ? branchPage(t.id) : null;
      if (p && 'url' in p) visit(p.url);
    },
  },
  {
    id: 'help.about', label: 'About GitVolt', group: 'Help', icon: Info, tooltip: 'Version information',
    run: () => useAbout.getState().setOpen(true),
  },
]);
// A dev-server hot update re-runs this module: release the old registrations first, or the
// new ones throw "already registered".
import.meta.hot?.dispose(off);
