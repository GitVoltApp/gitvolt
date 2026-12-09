import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ForgeMr } from '../api/gen/ForgeMr';
import type { LocalBranch } from '../api/gen/LocalBranch';
import type { MenuRow } from '../menu/types';

const api = vi.hoisted(() => ({
  openUrl: vi.fn(async () => null),
  openFolder: vi.fn(async () => null),
  listOpeners: vi.fn(async () => [
    { id: 'zed', name: 'Zed', kind: 'editor', folders: true },
    { id: 'file-manager', name: 'Files', kind: 'fileManager', folders: true },
  ]),
}));
vi.mock('../api/client', () => ({ api, errorMessage: String, onEvent: () => () => {} }));
const openMrView = vi.hoisted(() => vi.fn());
vi.mock('./poll', () => ({ openMrView }));

const { useRuntime } = await import('../app/runtime');
const { EMPTY_PROFILE, useAppState } = await import('../app/state');
const { EMPTY_FORGE, useForge } = await import('./mrStore');
const { availableActions, invoke } = await import('../app/actions');
const { usePalette } = await import('../palette/Palette');
const { loadOpeners, resetOpenersForTests } = await import('../openIn/openers');
const { rows: repoMenuRows } = await import('../toolbar/RepoButton');
const { branchActions, branchPage, NO_FORGE, NO_UPSTREAM, remotePages } = await import('./visit');

const head = (over: Partial<LocalBranch> = {}): LocalBranch => ({
  name: 'feat/x', fullName: 'refs/heads/feat/x', target: 'a'.repeat(40), upstream: 'refs/remotes/origin/feat/x', ahead: 0, behind: 0, gone: false, tipTime: 0, summary: '', author: '',
  isHead: true, worktree: null, checkedOut: null, pushTarget: null, pushBehind: null, rewritten: null, ...over,
});
const remotes = [
  { name: 'origin', url: 'git@gitlab.example.com:acme/shop.git', host: 'gitlab.example.com', path: 'acme/shop', hostKind: 'gitlab' as const },
  { name: 'mirror', url: 'https://git.example.org/shop.git', host: 'git.example.org', path: 'shop', hostKind: 'generic' as const },
  { name: 'upstream', url: 'https://github.com/acme/shop.git', host: 'github.com', path: 'acme/shop', hostKind: 'github' as const },
];
const setTab = (local: LocalBranch | null) => useRuntime.setState({
  tabs: {
    t: {
      repo: { id: 4, path: '/r', name: 'shop' }, worktree: '/r-wt', info: { remotes },
      graph: { worktrees: [{ path: '/r', branch: 'refs/heads/main', isMain: true }] },
      sidebar: { locals: local ? [local] : [], remotes: [], worktrees: [], stashes: [], tags: [], submodules: {} },
    },
  },
} as never);
const mr = { number: 12, title: 'Login form', webUrl: 'https://gitlab.example.com/acme/shop/-/merge_requests/12' } as ForgeMr;
const labels = (rows: MenuRow[]) => rows.map((r) => (r.kind === 'separator' ? '---' : r.label));
const action = (rows: MenuRow[], label: string) => rows.find((r) => r.kind === 'action' && r.label === label) as Extract<MenuRow, { kind: 'action' }>;

beforeEach(() => {
  vi.clearAllMocks();
  resetOpenersForTests();
  useAppState.setState({ profile: { ...EMPTY_PROFILE, tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null, worktree: null }], activeTab: 't' } });
  useForge.setState({ byTab: {} });
  setTab(head());
});

describe('Open in GitLab', () => {
  it("a remote's page is its Forge link's project page; a generic host has none", () => {
    expect(remotePages('t')).toEqual([
      { remote: 'origin', url: 'https://gitlab.example.com/acme/shop', forge: 'GitLab' },
      { remote: 'upstream', url: 'https://github.com/acme/shop', forge: 'GitHub' },
    ]);
  });

  it("the current branch's page is on its upstream's forge, or says why there's none", () => {
    expect(branchPage('t')).toEqual({ url: 'https://gitlab.example.com/acme/shop/-/tree/feat/x', forge: 'GitLab', tooltip: "Open the branch's page on GitLab in the browser (origin/feat/x)" });
    setTab(head({ upstream: null }));
    expect(branchPage('t')).toEqual({ reason: NO_UPSTREAM });
    setTab(head({ upstream: 'refs/remotes/mirror/feat/x' }));
    expect(branchPage('t')).toEqual({ reason: NO_FORGE });
    setTab(null);
    expect(branchPage('t')).toBeNull();
  });

  it("the branch picker's rows: Open branch in GitLab, greyed without a page; Open MR !N when the branch has one", () => {
    const rows = branchActions('t');
    expect(rows.map((r) => [r.label, r.disabledReason])).toEqual([['Open branch in GitLab', undefined]]);
    rows[0].run();
    expect(api.openUrl).toHaveBeenCalledExactlyOnceWith('https://gitlab.example.com/acme/shop/-/tree/feat/x');
    useForge.setState({ byTab: { t: { ...EMPTY_FORGE, kind: 'gitlab', byRef: { 'refs/remotes/origin/feat/x': mr } } } });
    const withMr = branchActions('t');
    expect(withMr.map((r) => r.label)).toEqual(['Open branch in GitLab', 'Open MR !12']);
    withMr[1].run();
    expect(openMrView).toHaveBeenCalledWith('t', 12);
    setTab(head({ upstream: null }));
    expect(branchActions('t')[0]).toMatchObject({ label: 'Open branch in browser', disabledReason: NO_UPSTREAM });
  });

  it('the repository menu ends with the file manager, the editor and each remote, after a separator', async () => {
    await loadOpeners();
    const rows = repoMenuRows('t');
    expect(labels(rows)).toEqual(['/r · main', '---', 'Open in file manager', 'Open in Zed', "Open 'origin' in GitLab", "Open 'upstream' in GitHub"]);
    action(rows, 'Open in file manager').run();
    expect(api.openFolder).toHaveBeenLastCalledWith(4, { worktree: '/r-wt', path: null, opener: 'file-manager' });
    action(rows, 'Open in Zed').run();
    expect(api.openFolder).toHaveBeenLastCalledWith(4, { worktree: '/r-wt', path: null, opener: 'zed' });
    action(rows, "Open 'upstream' in GitHub").run();
    expect(api.openUrl).toHaveBeenLastCalledWith('https://github.com/acme/shop');
  });
});

describe('the palette', () => {
  const byId = (id: string) => availableActions().find((a) => a.id === id);

  it('lists the open and visit actions, each running what its menu row runs', async () => {
    await loadOpeners();
    expect(['repo.openFolder', 'repo.openEditor', 'repo.visitRemote', 'repo.visitBranch'].map((id) => byId(id)?.label)).toEqual([
      'Open repository in file manager', 'Open repository in editor', 'Open repository on its forge…', 'Open branch on its forge',
    ]);
    invoke(byId('repo.visitBranch')!);
    expect(api.openUrl).toHaveBeenLastCalledWith('https://gitlab.example.com/acme/shop/-/tree/feat/x');
    invoke(byId('repo.openFolder')!);
    expect(api.openFolder).toHaveBeenLastCalledWith(4, { worktree: '/r-wt', path: null, opener: 'file-manager' });
    invoke(byId('repo.openEditor')!);
    await vi.waitFor(() => expect(api.openFolder).toHaveBeenLastCalledWith(4, { worktree: '/r-wt', path: null, opener: 'zed' }));
    // Several remotes: the palette lists one Open per remote.
    invoke(byId('repo.visitRemote')!);
    const choices = usePalette.getState().choices!;
    expect(choices.entries.map((e) => e.label)).toEqual(["Open 'origin' in GitLab", "Open 'upstream' in GitHub"]);
    choices.entries[0].run();
    expect(api.openUrl).toHaveBeenLastCalledWith('https://gitlab.example.com/acme/shop');
    usePalette.getState().close();
  });

  it('hides Open branch when the branch has no page, and Open repository when no remote has one', () => {
    setTab(head({ upstream: null }));
    expect(byId('repo.visitBranch')).toBeUndefined();
    useRuntime.setState({ tabs: { t: { repo: { id: 4, path: '/r', name: 'shop' }, info: { remotes: [remotes[1]] } } } } as never);
    expect(byId('repo.visitRemote')).toBeUndefined();
  });
});
