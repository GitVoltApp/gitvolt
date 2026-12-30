import { fireEvent, render, screen, within } from '@testing-library/react';
import { act, Profiler } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { LocalBranch } from '../api/gen/LocalBranch';

vi.mock('../api/client', () => ({ api: { lastPush: vi.fn(async () => null), graph: vi.fn(async () => ({})), saveProfile: vi.fn(async () => null) }, errorMessage: String, onEvent: () => () => {} }));
vi.mock('../app/graphNav', () => ({ selectCommit: vi.fn(() => true) }));

const { Sidebar } = await import('./Sidebar');
await import('../presets/branchMenus');
const { useMenu } = await import('../menu/menuStore');
const { EMPTY_GRAPH } = await import('../app/testShell');
const { createRepoViewStore, RepoViewContext } = await import('../repo/store');
const { fakeServices } = await import('../repo/testServices');
const { RepoContext } = await import('../app/repoContext');
const { useTabViews } = await import('../app/tabStores');
const { centerViewOf, closeCenterView, openCenterView, registerCenterView } = await import('../repo/centerView');
const { fileViewTarget } = await import('../repo/store');
const { useRuntime } = await import('../app/runtime');
const { openNameBox } = await import('../names/store');
const { sidebarBranchRow } = await import('./sidebarNav');
const { EMPTY_PROFILE, EMPTY_REPO_SETTINGS, useAppState } = await import('../app/state');

const branch = (name: string, isHead = false): LocalBranch => ({ name, fullName: `refs/heads/${name}`, target: name.padEnd(40, '0'), upstream: null, ahead: 0, behind: 0, gone: false, tipTime: 0, summary: '', author: '', isHead, worktree: null, checkedOut: null, pushTarget: null, pushBehind: null, rewritten: null });
const ctx = { tabId: 't', repoId: 4, path: '/r', worktree: '/r', info: null };
const profile = () => useAppState.getState().profile;
const panel = (name: string) => screen.getByRole('region', { name });
const order = () => screen.getAllByRole('region').map((r) => r.getAttribute('aria-label'));

describe('Sidebar panels', () => {
  beforeEach(() => {
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null }], activeTab: 't' } });
    useRuntime.setState({ tabs: {} });
    useRuntime.getState().patch('t', {
      status: 'ready',
      sidebar: {
        locals: [branch('main', true), branch('feature/login'), branch('hotfix')],
        remotes: [{ name: 'origin', host: null, hostKind: 'generic', branches: [{ name: 'main', fullName: 'refs/remotes/origin/main', target: 'm'.repeat(40), tipTime: 0, summary: '', author: '' }] }],
        worktrees: [{ path: '/r', name: 'r', branch: 'main', head: 'h'.repeat(40), isMain: true, isCurrent: true, locked: false }, { path: '/w', name: 'w', branch: null, head: 'i'.repeat(40), isMain: false, isCurrent: false, locked: false }], stashes: [], tags: [{ name: 'v1', fullName: 'refs/tags/v1', target: 't'.repeat(40), time: 0 }], submodules: {},
      },
    });
  });
  const renderIt = () => render(<RepoViewContext value={createRepoViewStore(4, '/r', EMPTY_GRAPH, fakeServices())}><RepoContext value={ctx}><Sidebar /></RepoContext></RepoViewContext>);

  it('stacks a panel per section, with counts', () => {
    renderIt();
    expect(order()).toEqual(['Local', 'Remote', 'Worktrees', 'Stashes', 'Tags']);
    expect(within(panel('Local')).getByLabelText('Local count')).toHaveTextContent('3');
    expect(within(panel('Remote')).getByLabelText('Remote count')).toHaveTextContent('1');
    expect(within(panel('Stashes')).getByLabelText('Stashes count')).toHaveTextContent('0');
  });

  it('Rename puts its box in the row, the whole name in it, where the row shows without opening anything', () => {
    renderIt();
    const find = (key?: string) => sidebarBranchRow('t', 'refs/heads/feature/login', key);
    expect(find('gitflow:refs/heads/feature/login')).toBe('refs/heads/feature/login');
    act(() => { openNameBox('t', { kind: 'side', key: find()! }, { title: 'Rename feature/login', label: 'New name', placeholder: '', hint: 'Enter: rename · Esc: cancel', initial: 'feature/login', validate: () => null, submit: async () => {} }); });
    const row = within(panel('Local')).getByRole('treeitem', { name: 'feature/login' });
    const input = within(row).getByRole('textbox', { name: 'New name' });
    expect(input).toHaveValue('feature/login');
    expect(input).toHaveFocus();
    // Its hint isn't in the list, which would clip it.
    expect(row).not.toContainElement(screen.getByText('Enter: rename · Esc: cancel'));
    // A press beside the field leaves it the keyboard.
    expect(fireEvent.mouseDown(row)).toBe(false);
    fireEvent.change(input, { target: { value: 'feature/signin' } });
    // A refresh keeps it.
    const s = useRuntime.getState().tabs.t.sidebar!;
    act(() => useRuntime.getState().patch('t', { sidebar: { ...s, locals: [branch('feature/a'), ...s.locals] } }));
    expect(within(panel('Local')).getByRole('textbox', { name: 'New name' })).toHaveValue('feature/signin');
    fireEvent.keyDown(within(panel('Local')).getByRole('textbox', { name: 'New name' }), { key: 'Escape' });
    expect(within(panel('Local')).queryByRole('textbox')).toBeNull();
    act(() => useAppState.getState().updateRepo('/r', (r) => ({ ...r, collapsed: ['local:feature'] })));
    expect(find()).toBeNull();
  });

  it("warns on a local row whose upstream has another name, before the name; marks an annotated tag's icon (M.1/M.2)", () => {
    const s = useRuntime.getState().tabs.t.sidebar!;
    useRuntime.getState().patch('t', {
      sidebar: {
        ...s,
        locals: [{ ...branch('feature/a'), upstream: 'refs/remotes/origin/feature/b', upstreamMismatch: 'origin/feature/b' }, branch('main', true)],
        tags: [{ ...s.tags[0], annotation: { message: 'Release', truncated: false, tagger: 'Ada', time: 1 } }, { name: 'v2', fullName: 'refs/tags/v2', target: 'u'.repeat(40), time: 0 }],
      },
    });
    renderIt();
    const tip = "Tracks origin/feature/b, not a branch named feature/a. That's often a mistake.";
    const row = within(panel('Local')).getByRole('treeitem', { name: 'feature/a' });
    const warn = within(row).getByRole('img', { name: tip });
    expect(warn.nextElementSibling).toHaveClass('sb-label');
    fireEvent.mouseEnter(warn);
    expect(screen.getAllByRole('tooltip').some((t) => t.textContent === tip)).toBe(true);
    expect(within(panel('Local')).getAllByRole('img', { name: tip })).toHaveLength(1);
    expect(within(panel('Tags')).getAllByLabelText('annotated tag')).toHaveLength(1);
  });

  describe('hidden rows and the eye (design D)', () => {
    const hiding = (hidden: string[], locals = [branch('main', true), branch('feature/login'), branch('feature/pay'), branch('hotfix')]) => {
      const s = useRuntime.getState().tabs.t.sidebar!;
      useRuntime.getState().patch('t', {
        repo: { id: 4, path: '/r', name: 'r', worktree: '/r' } as never,
        sidebar: { ...s, locals },
        graph: { ...EMPTY_GRAPH, head: { ...EMPTY_GRAPH.head, branch: 'refs/heads/main' }, view: { trunk: ['dev'], branches: locals.map((b) => ({ name: b.name, refs: [b.fullName], state: hidden.includes(b.name) ? 'hidden' as const : 'shown' as const, by: { kind: 'otherwise' as const } })) } },
      });
    };
    const row = (name: string) => within(panel('Local')).getByRole('treeitem', { name });
    const picks = () => profile().repos['/r']?.branchPicks?.custom;

    it('a hidden branch, and a folder whose branches all are, fade with an eye-off for their icon and no trailing word', () => {
      hiding(['feature/login', 'feature/pay']);
      renderIt();
      const folder = panel('Local').querySelector<HTMLElement>('.sb-folder')!;
      for (const el of [folder, row('feature/login')]) {
        expect(el).toHaveClass('is-hidden');
        expect(el).toHaveAccessibleDescription('hidden');
        expect(el.querySelector('.sb-eye-rest svg')).toHaveClass('lucide-eye-off', 'sb-hidden-icon');
        expect(el.querySelector('.sb-state')).toBeNull();
      }
      expect(within(folder).getByRole('button', { name: 'Show feature/ in the graph' })).toBeTruthy();
      expect(within(row('feature/login')).getByRole('button', { name: 'Show feature/login in the graph' }).querySelector('.sb-eye-hover svg')).toHaveClass('lucide-eye');
      expect(row('hotfix')).not.toHaveClass('is-hidden');
      expect(row('hotfix')).not.toHaveAccessibleDescription('hidden');
      expect(within(row('hotfix')).getByRole('button', { name: 'Hide hotfix from the graph' }).querySelector('.sb-eye-rest svg')).toHaveClass('lucide-git-branch');
    });

    it("the eye hides or shows as Alt+click does, without selecting the row", () => {
      hiding(['feature/login']);
      renderIt();
      const activeBefore = within(panel('Local')).getAllByRole('treeitem').findIndex((r) => r.dataset.active === 'true');
      act(() => fireEvent.click(within(row('hotfix')).getByRole('button', { name: 'Hide hotfix from the graph' })));
      expect(picks()).toEqual({ shown: [], hidden: ['hotfix'] });
      act(() => fireEvent.click(within(row('feature/login')).getByRole('button', { name: 'Show feature/login in the graph' })));
      expect(picks()).toEqual({ shown: ['feature/login'], hidden: ['hotfix'] });
      act(() => fireEvent.click(within(panel('Local')).getByRole('button', { name: 'Hide feature/ from the graph' })));
      expect(picks()).toEqual({ shown: [], hidden: ['hotfix', 'feature/'] });
      expect(within(panel('Local')).getAllByRole('treeitem').findIndex((r) => r.dataset.active === 'true')).toBe(activeBefore);
      expect(within(panel('Local')).getByRole('treeitem', { name: /^feature/, expanded: true })).toBeTruthy();
    });

    it('the checked-out branch and the trunk have no eye; their icon stays', () => {
      hiding([], [branch('main', true), branch('dev'), branch('hotfix')]);
      renderIt();
      expect(within(row('main')).queryByRole('button')).toBeNull();
      expect(row('main').querySelector('.co-check')).toBeTruthy();
      expect(within(row('dev')).queryByRole('button')).toBeNull();
      expect(within(row('hotfix')).getByRole('button')).toBeTruthy();
      // Nor do stashes or worktrees; a tag does.
      expect(within(panel('Tags')).getAllByRole('button', { name: /from the graph/ })).toHaveLength(1);
      expect(within(panel('Worktrees')).queryAllByRole('button', { name: /from the graph/ })).toEqual([]);
    });

    it('a hidden tag, and a tag folder whose tags all are, look like hidden branches; the eye and H hide or show them', () => {
      hiding([]);
      const s = useRuntime.getState().tabs.t.sidebar!;
      const g = useRuntime.getState().tabs.t.graph!;
      const tag = (name: string) => ({ name, fullName: `refs/tags/${name}`, target: 't'.repeat(40), time: 0 });
      useRuntime.getState().patch('t', { sidebar: { ...s, tags: [tag('archive/a'), tag('archive/b'), tag('v1')] }, graph: { ...g, view: { ...g.view!, hiddenTags: ['archive/a', 'archive/b'] } } });
      useAppState.getState().updateRepo('/r', (r) => ({ ...r, sidebarSort: { tags: 'tree' } })); // Tags start newest first, flat: as a tree to show folders.
      renderIt();
      const tags = panel('Tags');
      const tagRow = (name: string) => within(tags).getByRole('treeitem', { name });
      const folder = tags.querySelector<HTMLElement>('.sb-folder')!;
      for (const el of [folder, tagRow('archive/a')]) {
        expect(el).toHaveClass('is-hidden');
        expect(el).toHaveAccessibleDescription('hidden');
        expect(el.querySelector('.sb-eye-rest svg')).toHaveClass('lucide-eye-off', 'sb-hidden-icon');
      }
      expect(tagRow('v1')).not.toHaveClass('is-hidden');
      const eye = within(tagRow('v1')).getByRole('button', { name: 'Hide v1 from the graph' });
      expect(eye.querySelector('.sb-eye-rest svg')).toHaveClass('lucide-tag');
      act(() => fireEvent.click(eye));
      expect(picks()).toEqual({ shown: [], hidden: [], hiddenTags: ['v1'] });
      act(() => fireEvent.click(within(folder).getByRole('button', { name: 'Show archive/ in the graph' })));
      expect(picks()).toEqual({ shown: [], hidden: [], shownTags: ['archive/'], hiddenTags: ['v1'] });
      // H on archive/a (hidden in the payload): shows it.
      const tree = within(tags).getByRole('tree');
      fireEvent.keyDown(tree, { key: 'ArrowDown' });
      act(() => { fireEvent.keyDown(tree, { key: 'h' }); });
      expect(picks()?.shownTags).toEqual(['archive/', 'archive/a']);
    });

    it('under All (no view) the pinned trunk has no eye, local or remote, and H on it does nothing', () => {
      const s = useRuntime.getState().tabs.t.sidebar!;
      useRuntime.getState().patch('t', {
        repo: { id: 4, path: '/r', name: 'r', worktree: '/r' } as never,
        sidebar: { ...s, locals: [branch('dev'), branch('hotfix')] },
        graph: { ...EMPTY_GRAPH, pinnedRefs: ['refs/heads/dev', 'refs/remotes/origin/dev'] },
      });
      const remote = s.remotes[0];
      useRuntime.getState().patch('t', { sidebar: { ...useRuntime.getState().tabs.t.sidebar!, remotes: [{ ...remote, branches: [{ ...remote.branches[0], name: 'dev', fullName: 'refs/remotes/origin/dev' }] }] } });
      renderIt();
      expect(within(row('dev')).queryByRole('button')).toBeNull();
      expect(within(within(panel('Remote')).getByRole('treeitem', { name: 'dev' })).queryByRole('button')).toBeNull();
      expect(within(row('hotfix')).getByRole('button', { name: 'Hide hotfix from the graph' })).toBeTruthy();
      const tree = within(panel('Local')).getByRole('tree');
      act(() => { fireEvent.keyDown(tree, { key: 'h' }); });
      expect(profile().repos['/r']).toBeUndefined();
    });

    it('H on the focused row hides or shows its branch or folder', () => {
      hiding([]);
      renderIt();
      const tree = within(panel('Local')).getByRole('tree');
      const items = within(panel('Local')).getAllByRole('treeitem');
      // main (a trunk branch, first), feature/, login, pay, hotfix: down to hotfix.
      expect(items.map((r) => r.getAttribute('aria-label') ?? r.textContent)).toEqual(['main', 'feature', 'feature/login', 'feature/pay', 'hotfix']);
      for (let i = 0; i < 4; i++) fireEvent.keyDown(tree, { key: 'ArrowDown' });
      act(() => { fireEvent.keyDown(tree, { key: 'h' }); });
      expect(picks()).toEqual({ shown: [], hidden: ['hotfix'] });
      fireEvent.keyDown(tree, { key: 'Home' });
      fireEvent.keyDown(tree, { key: 'ArrowDown' });
      act(() => { fireEvent.keyDown(tree, { key: 'H' }); });
      expect(picks()).toEqual({ shown: [], hidden: ['hotfix', 'feature/'] });
      // With a modifier it isn't ours; on the checked-out branch it does nothing.
      fireEvent.keyDown(tree, { key: 'Home' });
      act(() => { fireEvent.keyDown(tree, { key: 'h' }); fireEvent.keyDown(tree, { key: 'h', ctrlKey: true }); });
      expect(picks()).toEqual({ shown: [], hidden: ['hotfix', 'feature/'] });
    });
  });

  it('ahead/behind shows each count with a 12px arrow icon, labelled for screen readers', () => {
    const s = useRuntime.getState().tabs.t.sidebar!;
    useRuntime.getState().patch('t', { sidebar: { ...s, locals: [{ ...branch('hotfix'), upstream: 'refs/remotes/origin/hotfix', ahead: 10, behind: 11 }] } });
    renderIt();
    const ab = within(panel('Local')).getByLabelText('10 ahead, 11 behind');
    expect(ab).toHaveTextContent('1011');
    const icons = ab.querySelectorAll('svg');
    expect(icons).toHaveLength(2);
    expect([...icons].map((i) => i.getAttribute('width'))).toEqual(['12', '12']);
  });

  it('the filter filters every panel; counts follow, empty panels say so', () => {
    renderIt();
    fireEvent.change(screen.getByLabelText('Filter branches'), { target: { value: 'main' } });
    expect(within(panel('Local')).getByLabelText('Local count')).toHaveTextContent('1');
    expect(within(panel('Remote')).getByLabelText('Remote count')).toHaveTextContent('1');
    expect(within(panel('Tags')).getByLabelText('Tags count')).toHaveTextContent('0');
    expect(within(panel('Tags')).getByText('No matches')).toBeInTheDocument();
  });

  it('a key shows in the filter box at once; the panels follow in a later render', () => {
    const commits: string[] = [];
    render(
      <Profiler id="sb" onRender={() => commits.push(`${(screen.getByLabelText('Filter branches') as HTMLInputElement).value}:${within(panel('Local')).getByLabelText('Local count').textContent}`)}>
        <RepoViewContext value={createRepoViewStore(4, '/r', EMPTY_GRAPH, fakeServices())}><RepoContext value={ctx}><Sidebar /></RepoContext></RepoViewContext>
      </Profiler>,
    );
    commits.length = 0;
    fireEvent.change(screen.getByLabelText('Filter branches'), { target: { value: 'hot' } });
    expect(commits[0]).toBe('hot:3');
    expect(commits.at(-1)).toBe('hot:1');
  });

  it('a collapsed panel shrinks to its header in place and keeps its count', () => {
    renderIt();
    fireEvent.click(within(panel('Remote')).getByRole('button', { name: 'Remote' }));
    expect(order()).toEqual(['Local', 'Remote', 'Worktrees', 'Stashes', 'Tags']);
    expect(within(panel('Remote')).queryByRole('tree')).toBeNull();
    expect(within(panel('Remote')).getByLabelText('Remote count')).toHaveTextContent('1');
    expect(profile().repos['/r'].collapsed).toContain('section:remote');
  });

  it('a divider between expanded panels is a focusable separator; arrow keys resize and persist', () => {
    useAppState.getState().updateProfile((p) => ({ ...p, sidebarPanels: { local: 200, remote: 200, worktrees: 10, stashes: 10, tags: 10 } }));
    renderIt();
    const sep = screen.getByRole('separator', { name: 'Resize Local and Remote' });
    expect(sep).toHaveAttribute('tabindex', '0');
    const before = Number(sep.getAttribute('aria-valuenow'));
    fireEvent.keyDown(sep, { key: 'ArrowDown' });
    expect(profile().sidebarPanels.local).toBe(before + 24);
    expect(Number(screen.getByRole('separator', { name: 'Resize Local and Remote' }).getAttribute('aria-valuenow'))).toBe(before + 24);
  });

  it('the (<) button switches to the narrow strip; its icons show filtered counts; (>) expands', () => {
    renderIt();
    fireEvent.change(screen.getByLabelText('Filter branches'), { target: { value: 'main' } });
    fireEvent.click(screen.getByRole('button', { name: 'Collapse sidebar' }));
    expect(profile().sidebarNarrow).toBe(true);
    expect(screen.getByRole('complementary', { name: 'Sidebar (collapsed)' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Local (1)' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Expand sidebar' }));
    expect(profile().sidebarNarrow).toBe(false);
    expect(screen.getByRole('complementary', { name: 'Sidebar' })).toBeInTheDocument();
  });

  it('loads an old-shape profile (no sidebarPanels, per-remote collapse keys) without crashing', () => {
    const { sidebarPanels: _drop, ...old } = profile();
    useAppState.setState({ profile: { ...old, repos: { '/r': { ...EMPTY_REPO_SETTINGS, collapsed: ['section:remote:origin', 'origin:feature'], sidebarSort: { 'remote:origin': 'recent' } } } } as never });
    renderIt();
    expect(order()).toEqual(['Local', 'Remote', 'Worktrees', 'Stashes', 'Tags']);
    expect(within(panel('Remote')).getByLabelText('Remote count')).toHaveTextContent('1');
  });

  it('marks the checked-out branch and the current worktree (green rows), and only those', () => {
    renderIt();
    const heads = screen.getAllByRole('treeitem').filter((e) => e.classList.contains('is-head')).map((e) => e.getAttribute('aria-label'));
    expect(heads).toEqual(['main', 'r']);
    expect(within(panel('Local')).getByLabelText('current branch')).toHaveClass('co-check');
  });

  it('worktree rows: a house for the main checkout, a pine tree for linked ones; hover shows path, branch, sha', () => {
    renderIt();
    const wt = within(panel('Worktrees'));
    const main = wt.getByRole('treeitem', { name: 'r' });
    const linked = wt.getByRole('treeitem', { name: 'w' });
    expect(main.querySelector('svg')).toHaveClass('lucide-house');
    expect(main.querySelector('svg')).toHaveAttribute('aria-label', 'current worktree');
    expect(linked.querySelector('svg')).toHaveClass('lucide-tree-pine');
    fireEvent.pointerEnter(linked);
    const card = screen.getByRole('tooltip');
    expect(card).toHaveTextContent('/w');
    expect(card).toHaveTextContent('Detached at iiiiii');
    expect(card).toHaveTextContent('Linked worktree');
    fireEvent.pointerLeave(linked);
    fireEvent.pointerEnter(main);
    expect(screen.getByRole('tooltip')).toHaveTextContent('Branch: main');
    expect(screen.getByRole('tooltip')).toHaveTextContent('HEAD hhhhhh');
    expect(screen.getByRole('tooltip')).toHaveTextContent('Main checkout · current');
  });

  it('a strip icon expands the sidebar with that panel open', () => {
    useAppState.getState().updateProfile((p) => ({ ...p, sidebarNarrow: true }));
    useAppState.getState().updateRepo('/r', (r) => ({ ...r, collapsed: ['section:tags'] }));
    renderIt();
    fireEvent.click(screen.getByRole('button', { name: 'Tags (1)' }));
    expect(profile().sidebarNarrow).toBe(false);
    expect(profile().repos['/r'].collapsed).not.toContain('section:tags');
    expect(within(panel('Tags')).getByRole('tree')).toBeInTheDocument();
  });

  it('hidden while the rebase editor is open; a file view on top narrows it, and the strip leaves the view for the graph, expanded', () => {
    const offs = [registerCenterView('t-plan', () => null, { sidebar: 'hide' }), registerCenterView('t-file', () => null)];
    const store = createRepoViewStore(4, '/r', EMPTY_GRAPH, fakeServices());
    useTabViews.setState({ views: { t: { repo: 4, services: fakeServices(), store } } });
    renderIt();
    act(() => openCenterView('t', 't-plan', {}));
    expect(screen.queryByRole('complementary')).toBeNull();
    // No stray resize handle: it lives inside the sidebar and goes with it.
    expect(screen.queryByRole('separator', { name: 'Resize sidebar' })).toBeNull();
    // A file opened over the editor doesn't bring the sidebar back either.
    act(() => store.getState().openFile(fileViewTarget('a.txt', 'a'.repeat(40), { kind: 'commit', id: 'a'.repeat(40), parent: 0 })));
    expect(screen.queryByRole('complementary')).toBeNull();
    act(() => { closeCenterView('t'); store.getState().closeDiff(); });
    expect(screen.getByRole('complementary', { name: 'Sidebar' })).toBeInTheDocument();
    act(() => openCenterView('t', 't-file', {}));
    expect(screen.getByRole('complementary', { name: 'Sidebar (collapsed)' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Expand sidebar' }));
    expect(centerViewOf('t')).toBeNull();
    expect(screen.getByRole('complementary', { name: 'Sidebar' })).toBeInTheDocument();
    act(() => openCenterView('t', 't-file', {}));
    fireEvent.click(screen.getByRole('button', { name: 'Tags (1)' }));
    expect(centerViewOf('t')).toBeNull();
    expect(screen.getByRole('complementary', { name: 'Sidebar' })).toBeInTheDocument();
    useTabViews.setState({ views: {} });
    for (const off of offs) off();
  });

  it("dragging the edge resizes the sidebar live and writes the profile once, on release; arrow keys step it", async () => {
    renderIt();
    const aside = screen.getByRole('complementary', { name: 'Sidebar' });
    const edge = screen.getByRole('separator', { name: 'Resize sidebar' });
    let writes = 0;
    const off = useAppState.subscribe((s, prev) => { if (s.profile !== prev.profile) writes++; });
    fireEvent.pointerDown(edge, { clientX: 240, pointerId: 1, button: 0 });
    for (let x = 250; x <= 400; x += 10) fireEvent.pointerMove(edge, { clientX: x, pointerId: 1 });
    await act(() => new Promise<void>((r) => requestAnimationFrame(() => r())));
    // Every profile reader re-rendered on each move when the drag wrote the profile.
    expect(writes).toBe(0);
    expect(aside).toHaveStyle({ width: '400px' });
    fireEvent.pointerUp(edge, { clientX: 400, pointerId: 1 });
    expect(writes).toBe(1);
    expect(profile().sidebarWidth).toBe(400);
    fireEvent.keyDown(edge, { key: 'ArrowLeft' });
    expect(profile().sidebarWidth).toBe(384);
    expect(aside).toHaveStyle({ width: '384px' });
    off();
  });

  it('double-clicking the sidebar edge restores the default width; a panel divider evens out just its two panels', () => {
    useAppState.setState({ profile: { ...profile(), sidebarWidth: 400, sidebarPanels: { local: 300, remote: 100, worktrees: 120, stashes: 40, tags: 40 } } });
    renderIt();
    fireEvent.doubleClick(screen.getByRole('separator', { name: 'Resize sidebar' }));
    expect(profile().sidebarWidth).toBe(240);
    fireEvent.doubleClick(screen.getAllByRole('separator', { name: /^Resize Local and Remote/ })[0]);
    const after = profile().sidebarPanels;
    // Local and Remote now share their combined height evenly…
    expect(Math.abs(after.local - after.remote)).toBeLessThanOrEqual(1);
    // …and a panel the divider doesn't touch is not reset.
    expect(after.worktrees).not.toBeUndefined();
  });
});

describe('Sidebar item menus', () => {
  const rowsOpen = () => useMenu.getState().rows?.map((r) => (r.kind === 'separator' ? '---' : r.label)) ?? null;
  beforeEach(() => {
    useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 't', kind: 'repo', path: '/r', alias: null }], activeTab: 't' } });
    useRuntime.setState({ tabs: {} });
    useRuntime.getState().patch('t', {
      status: 'ready',
      sidebar: {
        locals: [branch('main', true), branch('hotfix')],
        remotes: [{ name: 'origin', host: null, hostKind: 'generic', branches: [{ name: 'main', fullName: 'refs/remotes/origin/main', target: 'm'.repeat(40), tipTime: 0, summary: '', author: '' }] }],
        worktrees: [{ path: '/w', name: 'w', branch: null, head: 'i'.repeat(40), isMain: false, isCurrent: false, locked: false }],
        stashes: [{ index: 0, id: 's'.repeat(40), message: 'WIP on main', time: 0 }], tags: [{ name: 'v1', fullName: 'refs/tags/v1', target: 't'.repeat(40), time: 0 }], submodules: {},
      },
    });
    useMenu.getState().close();
  });
  afterEach(() => act(() => useMenu.getState().close()));
  const renderIt = () => render(<RepoViewContext value={createRepoViewStore(4, '/r', EMPTY_GRAPH, fakeServices())}><RepoContext value={ctx}><Sidebar /></RepoContext></RepoViewContext>);

  it('right-click on a branch, remote folder, tag, stash and worktree opens its menu', () => {
    renderIt();
    fireEvent.contextMenu(within(panel('Local')).getByRole('treeitem', { name: 'hotfix' }));
    expect(rowsOpen()).toContain('Copy branch name');
    expect(rowsOpen()).toContain('Show in graph');
    fireEvent.contextMenu(within(panel('Remote')).getAllByRole('treeitem')[0]);
    expect(rowsOpen()).toEqual(['Copy remote name', 'Copy URL', '---', 'Delete 1 branch…']);
    fireEvent.contextMenu(within(panel('Tags')).getByRole('treeitem', { name: 'v1' }));
    expect(rowsOpen()).toContain('Copy tag name');
    fireEvent.contextMenu(within(panel('Stashes')).getByRole('treeitem', { name: /WIP on main/ }));
    expect(rowsOpen()).toContain('Copy message');
    fireEvent.contextMenu(within(panel('Worktrees')).getByRole('treeitem', { name: 'w' }));
    expect(rowsOpen()).toContain('Open in file manager');
  });

  it('a right-click outlines its row while the menu is open and never moves the active row', () => {
    renderIt();
    const items = () => within(panel('Local')).getAllByRole('treeitem');
    const activeAt = () => items().findIndex((r) => r.dataset.active === 'true');
    const before = activeAt();
    const other = before === 0 ? 1 : 0;
    fireEvent.contextMenu(items()[other]);
    expect(items()[other]).toHaveAttribute('data-context', 'true');
    expect(activeAt()).toBe(before);
    act(() => useMenu.getState().close());
    expect(items()[other]).not.toHaveAttribute('data-context');
  });

  it('a branch folder and a tag folder offer Hide folder', () => {
    const s = useRuntime.getState().tabs.t.sidebar!;
    useRuntime.getState().patch('t', { repo: { id: 4, path: '/r', name: 'r', worktree: '/r' } as never, sidebar: { ...s, locals: [branch('feature/login')], tags: [{ ...s.tags[0], name: 'rel/v1', fullName: 'refs/tags/rel/v1' }] } });
    // The tab's store, so the menu can write.
    const services = fakeServices();
    const store = createRepoViewStore(4, '/r', EMPTY_GRAPH, services);
    useTabViews.setState({ views: { t: { repo: 4, services, store } } });
    useAppState.getState().updateRepo('/r', (r) => ({ ...r, sidebarSort: { tags: 'tree' } })); // Tags start newest first, flat: as a tree to show folders.
    render(<RepoViewContext value={store}><RepoContext value={ctx}><Sidebar /></RepoContext></RepoViewContext>);
    fireEvent.contextMenu(within(panel('Local')).getByRole('treeitem', { name: 'feature' }));
    expect(rowsOpen()).toEqual(['Hide folder', '---', 'Delete 1 branch…']);
    act(() => useMenu.getState().close());
    fireEvent.contextMenu(within(panel('Tags')).getByRole('treeitem', { name: 'rel' }));
    expect(rowsOpen()).toEqual(['Hide folder']);
    act(() => useMenu.getState().close());
    useTabViews.setState({ views: {} });
  });

  it('the ContextMenu key and Shift+F10 open the active row\'s menu', () => {
    renderIt();
    const tree = within(panel('Local')).getByRole('tree');
    fireEvent.keyDown(tree, { key: 'ArrowDown' });
    fireEvent.keyDown(tree, { key: 'ContextMenu' });
    expect(rowsOpen()).toContain('Copy SHA');
    act(() => useMenu.getState().close());
    fireEvent.keyDown(tree, { key: 'F10', shiftKey: true });
    expect(rowsOpen()).toContain('Show in graph');
    act(() => useMenu.getState().close());
    fireEvent.keyDown(tree, { key: 'F10' });
    expect(rowsOpen()).toBeNull();
  });
});
