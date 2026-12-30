import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const rt = vi.hoisted(() => ({ openPathInTab: vi.fn(async () => undefined) }));
vi.mock('../app/runtime', async (orig) => ({ ...(await orig<typeof import('../app/runtime')>()), openPathInTab: rt.openPathInTab }));
const api = vi.hoisted(() => ({
  clone: vi.fn(),
  pickFolder: vi.fn(),
  scanFolders: vi.fn(),
  wipCounts: vi.fn(async () => ({ modified: 0, added: 0, deleted: 0, renamed: 0, conflicted: 0 })),
  appInfo: vi.fn(async () => ({ appVersion: 'x', build: null, gitVersion: 'y', installKind: 'unpackaged', home: '/home/u' })),
  suggestReposFolder: vi.fn(),
  cancelOp: vi.fn(),
}));
vi.mock('../api/client', () => ({ api, errorMessage: (e: unknown) => String((e as { message?: string }).message ?? e) }));

import { useRuntime } from '../app/runtime';
import { EMPTY_PROFILE, useAppState } from '../app/state';
import { ContextMenu } from '../menu/ContextMenu';
import { useGroupsPicker } from './groupMenu';
import { GroupsPicker } from './GroupsPicker';
import { OpenRepoScreen } from './OpenRepoScreen';
import { useOpenUi } from './openUi';
import { OPEN_REMOTE_TOOLTIP, REMOTE_CAPTION, REMOTE_EXPERIMENTAL } from './remoteExperimental';

const tab = { id: 't1', kind: 'open' as const, path: null, alias: null };
const recent = (name: string, pinned: boolean, openedAt: number) => ({ path: `/r/${name}`, name, pinned, openedAt });

describe('OpenRepoScreen', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    api.suggestReposFolder.mockResolvedValue('/home/u/repos');
    api.scanFolders.mockResolvedValue([]);
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'p', tabs: [tab], activeTab: 't1' } });
  });
  afterEach(cleanup);

  it('first run offers the suggested repos folder, and using it hides the banner', async () => {
    render(<OpenRepoScreen tab={tab} />);
    fireEvent.click(await screen.findByRole('button', { name: 'Use ~/repos' }));
    expect(useAppState.getState().profile.reposFolder).toBe('/home/u/repos');
    expect(screen.queryByRole('region', { name: 'Default repos directory' })).toBeNull();
    await waitFor(() => expect(api.scanFolders).toHaveBeenCalledWith(['/home/u/repos'], false));
  });

  it('a recent repository that fails to open offers Remove from recent inline, which drops it', async () => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/x', recent: [recent('gone', false, 1)] } });
    rt.openPathInTab.mockImplementationOnce(async () => { useRuntime.setState({ tabs: { t1: { error: 'not a repository' } } as never }); });
    render(<OpenRepoScreen tab={tab} />);
    fireEvent.click(screen.getByRole('button', { name: /^gone/ }));
    fireEvent.click(await screen.findByRole('button', { name: 'Remove from recent' }));
    expect(useAppState.getState().profile.recent).toEqual([]);
  });

  it('each section is a box with its caption; three columns wide, else Recent over Your repos beside the rest, Tab going down a column', () => {
    const boxes = () => [...document.querySelectorAll('.open-col')].map((col) => [...col.querySelectorAll('.open-box h2')].map((h) => h.firstChild?.textContent));
    const atWidth = (wide: boolean) => vi.stubGlobal('matchMedia', (query: string) => ({ matches: wide, media: query, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    try {
      atWidth(true);
      render(<OpenRepoScreen tab={tab} />);
      expect(boxes()).toEqual([['Recent'], ['Open', 'Clone', 'Remote · Experimental'], ['Your repos']]);
      cleanup();
      atWidth(false);
      render(<OpenRepoScreen tab={tab} />);
      expect(boxes()).toEqual([['Recent', 'Your repos'], ['Open', 'Clone', 'Remote · Experimental']]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('each box\'s primary action sits at its bottom right, after its fields and hint', () => {
    render(<OpenRepoScreen tab={tab} />);
    for (const name of [/Open directory/, /^Clone$/, /Open remote repository/]) {
      const button = screen.getByRole('button', { name });
      const row = button.closest('.open-actions')!;
      expect(row).not.toBeNull();
      expect(row.closest('.open-box')!.lastElementChild === row || row.parentElement!.lastElementChild === row).toBe(true);
    }
  });

  it('the remote form is the desktop app\'s: here it says so, and its button is off', () => {
    render(<OpenRepoScreen tab={tab} />);
    const open = screen.getByRole('button', { name: 'Open remote repository…' });
    expect(open).toBeDisabled();
    expect(open).toHaveAccessibleDescription(/^Desktop app only/);
  });

  it('the remote box explains the feature as the desktop app does before it\'s on', () => {
    render(<OpenRepoScreen tab={tab} />);
    const box = screen.getByRole('region', { name: 'Remote · Experimental' });
    expect(box.querySelector('p')).toHaveTextContent(/^Experimental: remote repositories are new and may change\. Feedback is welcome in GitHub issues\.$/);
    expect(box).toHaveTextContent('Open a repository on another Linux or Windows machine over SSH, or inside a Docker or Podman container, from this app.');
    const how = within(box).getAllByRole('listitem').map((li) => li.textContent);
    expect(how).toHaveLength(3);
    expect(how[0]).toMatch(/^GitVolt downloads a small helper program, gitvolt-agent \(about 5 MB for each of Linux x86_64 and ARM64, and 6 MB for Windows when you first connect to a Windows machine\)/);
    expect(how[1]).toContain('no port is opened');
    expect(how[2]).toContain('Forge accounts and tokens stay on this computer');
  });

  it('the (?) after the remote caption shows the explanation on hover and focus, and Esc hides it', () => {
    render(<OpenRepoScreen tab={tab} />);
    const help = screen.getByRole('button', { name: 'About remote repositories' });
    expect(screen.queryByRole('tooltip')).toBeNull();
    fireEvent.mouseEnter(help.parentElement!);
    expect(screen.getByRole('tooltip')).toHaveTextContent('Experimental: remote repositories are new and may change.');
    expect(screen.getByRole('tooltip')).toHaveTextContent('no port is opened');
    fireEvent.mouseLeave(help.parentElement!);
    expect(screen.queryByRole('tooltip')).toBeNull();
    act(() => help.focus());
    expect(help).toHaveAccessibleDescription(/^Experimental: remote repositories are new/);
    fireEvent.keyDown(help, { key: 'Escape' });
    expect(screen.queryByRole('tooltip')).toBeNull();
    act(() => help.blur());
    expect(help).toBeInstanceOf(HTMLButtonElement);
    expect(help.tabIndex).toBe(0);
  });

  it('remote repositories are marked experimental: the caption, the first line and the command\'s tooltip', () => {
    expect(REMOTE_EXPERIMENTAL).toBe(true);
    expect(REMOTE_CAPTION).toBe('Remote · Experimental');
    expect(OPEN_REMOTE_TOOLTIP).toBe('Open a repository over SSH or in a Docker or Podman container (experimental)');
  });

  it('recent: pinned first, then newest; the filter narrows it', () => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/x', recent: [recent('old', false, 1), recent('new', false, 9), recent('pin', true, 0)] } });
    render(<OpenRepoScreen tab={tab} />);
    const names = () => screen.getAllByRole('button', { name: /^(old|new|pin)\b/ }).map((b) => b.querySelector('.open-name')!.textContent);
    expect(names()).toEqual(['pin', 'new', 'old']);
    fireEvent.change(screen.getByLabelText('Filter recent repositories'), { target: { value: 'ol' } });
    expect(names()).toEqual(['old']);
  });

  it('the clone destination follows the URL until it is edited', () => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/home/u/repos/' } });
    render(<OpenRepoScreen tab={tab} />);
    const dest = screen.getByLabelText('Destination') as HTMLInputElement;
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'git@h:g/proj.git' } });
    expect(dest.value).toBe('/home/u/repos/proj');
    fireEvent.change(dest, { target: { value: '/elsewhere/p' } });
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'git@h:g/other.git' } });
    expect(dest.value).toBe('/elsewhere/p');
  });

  it('a failed clone shows its error inline and re-enables the form', async () => {
    api.clone.mockRejectedValue({ kind: 'Io', message: 'destination exists' });
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/home/u/repos' } });
    render(<OpenRepoScreen tab={tab} />);
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'file:///o.git' } });
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Clone' })); });
    expect((await screen.findByRole('alert')).textContent).toBe('destination exists');
    expect(api.clone).toHaveBeenCalledWith('file:///o.git', '/home/u/repos/o');
    expect((screen.getByLabelText('Repository URL') as HTMLInputElement).disabled).toBe(false);
  });

  const startClone = async (kind?: string) => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/home/u/repos', tabs: [tab], activeTab: 't1' } });
    if (kind) api.clone.mockRejectedValue({ kind, message: 'raw' });
    render(<OpenRepoScreen tab={tab} />);
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'file:///o.git' } });
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Clone' })); });
  };

  it.each([['Cancelled', 'Clone cancelled'], ['AuthFailed', 'Authentication failed or was cancelled']])('a %s clone reads "%s"', async (kind, text) => {
    await startClone(kind);
    expect((await screen.findByRole('alert')).textContent).toBe(text);
  });

  it('an invalid URL or relative destination disables Clone and says why', () => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/r' } });
    render(<OpenRepoScreen tab={tab} />);
    const clone = screen.getByRole('button', { name: 'Clone' }) as HTMLButtonElement;
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'nonsense' } });
    expect(screen.getByRole('alert').textContent).toMatch(/Not a repository URL/);
    expect(clone.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'file:///o.git' } });
    expect(clone.disabled).toBe(false);
    fireEvent.change(screen.getByLabelText('Destination'), { target: { value: 'rel/o' } });
    expect(screen.getByRole('alert').textContent).toMatch(/absolute/);
    expect(clone.disabled).toBe(true);
  });

  it('Repositories and Groups are its tabs: what was typed stays, the next page opens on the last chosen, Clone and the remote form on theirs', () => {
    const chosen = () => screen.getByRole('tab', { selected: true }).textContent;
    render(<OpenRepoScreen tab={tab} />);
    expect(chosen()).toBe('Repositories');
    expect(screen.queryByRole('button', { name: 'New group' })).toBeNull();
    fireEvent.change(screen.getByLabelText('Repository URL'), { target: { value: 'file:///o.git' } });
    fireEvent.click(screen.getByRole('tab', { name: 'Groups' }));
    expect(screen.getByRole('button', { name: 'New group' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Clone' })).toBeNull();
    fireEvent.click(screen.getByRole('tab', { name: 'Repositories' }));
    expect((screen.getByLabelText('Repository URL') as HTMLInputElement).value).toBe('file:///o.git');
    fireEvent.click(screen.getByRole('tab', { name: 'Groups' }));
    cleanup();
    render(<OpenRepoScreen tab={tab} />);
    expect(chosen()).toBe('Groups');
    for (const form of ['clone', 'remote'] as const) {
      cleanup();
      useOpenUi.getState().ask('t1', form);
      render(<OpenRepoScreen tab={tab} />);
      expect(chosen(), form).toBe('Repositories');
      expect(document.activeElement === screen.getByLabelText('Repository URL')).toBe(form === 'clone');
    }
  });

  it("a recent repository's menu has its groups", () => {
    useAppState.setState((s) => ({ profile: { ...s.profile, recent: [recent('harbor', false, 1)], repoGroups: [{ id: 'g', name: 'work', color: 'blue', parent: null, repos: [] }] } }));
    render(<><OpenRepoScreen tab={tab} /><GroupsPicker /><ContextMenu /></>);
    fireEvent.contextMenu(screen.getByRole('button', { name: /^harbor/ }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Groups…' }));
    fireEvent.click(screen.getByRole('option', { name: 'work' }));
    expect(useAppState.getState().profile.repoGroups![0].repos).toEqual([{ path: '/r/harbor', name: 'harbor' }]);
    act(() => useGroupsPicker.setState({ req: null }));
  });

  it("a group's Open all puts its repositories in a tab group where this tab was, the first shown", () => {
    const repos = ['harbor', 'atlas'].map((name) => ({ path: `/r/${name}`, name }));
    useAppState.setState((s) => ({ profile: { ...s.profile, repoGroups: [{ id: 'g', name: 'work', color: 'blue', parent: null, repos }] } }));
    render(<OpenRepoScreen tab={tab} />);
    fireEvent.click(screen.getByRole('tab', { name: 'Groups' }));
    fireEvent.click(screen.getByRole('button', { name: 'Open all in work' }));
    const p = useAppState.getState().profile;
    expect([p.tabs.map((t) => t.path), p.activeTab]).toEqual([['/r/atlas', '/r/harbor'], p.tabs[0].id]);
    expect(p.tabGroups).toEqual([{ id: 'g', name: 'work', color: 'blue', collapsed: false, tabs: p.tabs.map((t) => t.id) }]);
  });

  it('the finished clone fills the tab that started it', async () => {
    api.clone.mockResolvedValue({ id: 1, path: '/home/u/repos/o', name: 'o' });
    await startClone();
    expect(rt.openPathInTab).toHaveBeenCalledWith('/home/u/repos/o', 't1');
  });

  it('a clone whose tab was closed meanwhile opens in a new tab', async () => {
    let finish!: (v: unknown) => void;
    api.clone.mockReturnValue(new Promise((r) => { finish = r; }));
    await startClone();
    act(() => useAppState.setState({ profile: { ...useAppState.getState().profile, tabs: [], activeTab: null } }));
    await act(async () => { finish({ id: 1, path: '/home/u/repos/o', name: 'o' }); });
    expect(rt.openPathInTab).toHaveBeenCalledWith('/home/u/repos/o', undefined);
  });

  it('a failed scan and a failed folder pick show inline errors', async () => {
    api.scanFolders.mockRejectedValue({ message: 'permission denied' });
    api.pickFolder.mockRejectedValue({ message: 'no portal' });
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/x' } });
    render(<OpenRepoScreen tab={tab} />);
    expect((await screen.findByRole('alert')).textContent).toBe("Couldn't scan: permission denied");
    expect(screen.queryByText(/No repositories found/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Open directory/ }));
    await waitFor(() => expect(screen.getAllByRole('alert').map((a) => a.textContent)).toContain('no portal'));
  });

  it('Your repos merges the profile folders; + adds a picked folder, x removes one', async () => {
    api.scanFolders.mockResolvedValue([{ path: '/a/one', name: 'one', branch: 'main', modified: 1 }]);
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/a', reposFolders: ['/a'] } });
    render(<OpenRepoScreen tab={tab} />);
    await waitFor(() => expect(api.scanFolders).toHaveBeenLastCalledWith(['/a'], false));
    expect(document.querySelector('.open-yours .open-from')).toBeNull(); // one directory: no tag
    api.pickFolder.mockResolvedValueOnce('/b');
    fireEvent.click(screen.getByRole('button', { name: 'Add directory' }));
    await waitFor(() => expect(useAppState.getState().profile.reposFolders).toEqual(['/a', '/b']));
    await waitFor(() => expect(api.scanFolders).toHaveBeenLastCalledWith(['/a', '/b'], false));
    // Two directories: each row names the one it came from.
    await waitFor(() => expect(document.querySelector('.open-yours .open-from')?.textContent).toBe('a'));
    api.pickFolder.mockResolvedValueOnce('/b/'); // the same folder again: not added twice
    fireEvent.click(screen.getByRole('button', { name: 'Add directory' }));
    await waitFor(() => expect(api.pickFolder).toHaveBeenCalledTimes(2));
    expect(useAppState.getState().profile.reposFolders).toEqual(['/a', '/b']);
    fireEvent.click(screen.getByRole('button', { name: 'Remove directory /a' }));
    expect(useAppState.getState().profile.reposFolders).toEqual(['/b']);
    await waitFor(() => expect(api.scanFolders).toHaveBeenLastCalledWith(['/b'], false));
    expect(screen.getByRole('list', { name: 'Scanned directories' }).textContent).not.toContain('/a');
  });

  it('Your repos: the filter narrows by name or path, and the sort toggles between recent and A–Z, remembered', async () => {
    localStorage.removeItem('gitvolt.yourReposOrder.v1');
    api.scanFolders.mockResolvedValue([
      { path: '/a/zeta', name: 'zeta', branch: 'main', modified: 3 },
      { path: '/a/alpha', name: 'alpha', branch: 'main', modified: 2 },
      { path: '/a/work/mid', name: 'mid', branch: null, modified: 1, worktreeOf: 'alpha' },
    ]);
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/a', reposFolders: ['/a'] } });
    render(<OpenRepoScreen tab={tab} />);
    const names = () => [...document.querySelectorAll('.open-yours .open-name')].map((n) => n.textContent);
    await waitFor(() => expect(names()).toEqual(['zeta', 'alpha', 'mid']));
    // A linked worktree has the tree icon, and its tooltip says whose it is.
    expect(document.querySelectorAll('.open-yours .open-wt-icon')).toHaveLength(1);
    const mid = screen.getByRole('button', { name: /^mid/ });
    expect(mid.getAttribute('aria-description')).toBe('worktree of alpha');
    fireEvent.mouseEnter(mid);
    expect((await screen.findByRole('tooltip')).textContent).toBe('/a/work/midWorktree of alphaDetached HEAD');
    fireEvent.mouseLeave(mid);
    fireEvent.click(screen.getByRole('button', { name: 'Sort A–Z' }));
    expect(names()).toEqual(['alpha', 'mid', 'zeta']);
    expect(localStorage.getItem('gitvolt.yourReposOrder.v1')).toBe('alpha');
    const filter = screen.getByRole('textbox', { name: 'Filter your repositories' });
    fireEvent.change(filter, { target: { value: 'WORK' } });
    expect(names()).toEqual(['mid']);
    fireEvent.change(filter, { target: { value: 'nothing' } });
    expect(screen.getByText('No repository matches.')).toBeTruthy();
    fireEvent.change(filter, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'Sort by most recently changed' }));
    expect(names()).toEqual(['zeta', 'alpha', 'mid']);
  });

  it('Your repos groups by directory on request, each list under its directory, remembered; one directory has no toggle', async () => {
    localStorage.removeItem('gitvolt.yourReposLayout.v1');
    api.scanFolders.mockResolvedValue([
      { path: '/a/one', name: 'one', branch: 'main', modified: 2 },
      { path: '/b/two', name: 'two', branch: 'main', modified: 3 },
    ]);
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/a', reposFolders: ['/a', '/b'] } });
    render(<OpenRepoScreen tab={tab} />);
    await waitFor(() => expect(document.querySelectorAll('.open-yours .open-row')).toHaveLength(2));
    expect(document.querySelectorAll('.open-yours .open-from')).toHaveLength(2); // one list: rows say their directory
    fireEvent.click(screen.getByRole('button', { name: 'Group by directory' }));
    expect(localStorage.getItem('gitvolt.yourReposLayout.v1')).toBe('grouped');
    const groups = [...screen.getByRole('list', { name: 'Scanned directories' }).querySelectorAll(':scope > li')];
    expect(groups.map((g) => [g.querySelector('.open-folder-path')?.textContent, [...g.querySelectorAll('.open-name')].map((n) => n.textContent)])).toEqual([['/a', ['one']], ['/b', ['two']]]);
    expect(document.querySelector('.open-yours .open-from')).toBeNull(); // the heading says it
    fireEvent.change(screen.getByRole('textbox', { name: 'Filter your repositories' }), { target: { value: 'two' } });
    expect(groups[0].textContent).toContain('No repository matches.');
    fireEvent.click(screen.getByRole('button', { name: 'Remove directory /a' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Show as one list' })).toBeNull());
    expect(screen.getByRole('list', { name: 'Scanned directories' }).querySelector('.open-folder-chip')).toBeTruthy();
  });

  it('a profile with every folder removed says how to add one', () => {
    useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'p', reposFolder: '/a', reposFolders: [] } });
    render(<OpenRepoScreen tab={tab} />);
    expect(screen.getByText(/Add a directory with \+/)).toBeTruthy();
    expect(api.scanFolders).not.toHaveBeenCalled();
  });
});
