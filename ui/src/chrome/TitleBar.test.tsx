import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { WindowChromeInfo } from './windowChrome';

vi.mock('../api/client', () => ({
  api: { saveProfile: vi.fn(async () => null), saveSettings: vi.fn(async () => null), appInfo: vi.fn(async () => ({ appVersion: 'x', gitVersion: 'y' })) },
  errorMessage: (e: unknown) => String(e),
}));
vi.mock('../app/actions', async (orig) => ({ ...(await orig<typeof import('../app/actions')>()), runAction: vi.fn(() => true) }));
vi.mock('../api/transport', () => ({ copyText: vi.fn(async () => {}) }));
// The bar's Open repository button opens its tab at the strip's end (`openFromStrip`), not through `file.openRepo`.
vi.mock('../app/coreActions', async (orig) => ({ ...(await orig<typeof import('../app/coreActions')>()), openFromStrip: vi.fn() }));

const { TitleBar, fallbackWindowMenu } = await import('./TitleBar');
const { useWindowChrome } = await import('./windowChrome');
const { useMenu, pressedAnchor } = await import('../menu/menuStore');
const { useAppState, EMPTY_PROFILE } = await import('../app/state');
const { TabBar } = await import('../tabs/TabBar');
const { runAction } = await import('../app/actions');
const { openFromStrip } = await import('../app/coreActions');

const linux = (layout: string, more: Partial<WindowChromeInfo> = {}): WindowChromeInfo => ({ frame: 'custom', platform: 'linux', layout, doubleClick: 'toggle-maximize', middleClick: 'lower', rightClick: 'menu', ...more });
const calls = () => window.__gbWindowCalls ?? [];
const bar = () => document.querySelector<HTMLElement>('.title-bar')!;
const title = () => document.querySelector<HTMLElement>('.title-bar-title span')!;
const show = (info: WindowChromeInfo | null) => { act(() => useWindowChrome.setState({ info, maximized: false, fullscreen: false })); return render(<TitleBar />); };

beforeEach(() => { document.title = 'GitVolt — orbital'; window.__gbWindowCalls = []; });
afterEach(() => { act(() => { useWindowChrome.setState({ info: null, maximized: false, fullscreen: false }); useMenu.getState().close(); }); });

describe('the title bar', () => {
  it("isn't there without a window to draw it for, or with the system's", () => {
    show(null);
    expect(bar()).toBeNull();
    show({ ...linux('appmenu:close'), frame: 'system' });
    expect(bar()).toBeNull();
    expect(document.querySelector('.window-edges')).toBeNull();
  });

  it("stock GNOME: ☰, the window's title, and only close", () => {
    show(linux('appmenu:close'));
    const buttons = within(bar()).getAllByRole('button');
    expect(buttons.map((b) => b.getAttribute('aria-label'))).toEqual(['Menu', 'Close']);
    expect(title()).toHaveTextContent('GitVolt — orbital');
  });

  it('follows the title as it changes', async () => {
    show(linux('appmenu:close'));
    act(() => { document.title = 'GitVolt — casino'; });
    await waitFor(() => expect(title()).toHaveTextContent('GitVolt — casino'));
  });

  it('a left-side layout puts the buttons first, with ☰ right of them', () => {
    show(linux('close,minimize,maximize:appmenu'));
    expect(within(bar()).getAllByRole('button').map((b) => b.getAttribute('aria-label'))).toEqual(['Close', 'Minimize', 'Maximize', 'Menu']);
  });

  it('the buttons ask the window, and maximize turns into restore', () => {
    show(linux(':minimize,maximize,close'));
    fireEvent.click(screen.getByRole('button', { name: 'Minimize' }));
    fireEvent.click(screen.getByRole('button', { name: 'Maximize' }));
    fireEvent.click(screen.getByRole('button', { name: 'Restore' }));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    return waitFor(() => expect(calls()).toEqual(['minimize', 'toggleMaximize', 'toggleMaximize', 'close']));
  });

  it("a window button doesn't take the focus", () => {
    show(linux('appmenu:close'));
    const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 });
    screen.getByRole('button', { name: 'Close' }).dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    fireEvent.mouseUp(document);
  });

  it('dragging its empty space or its title moves the window; ☰ never does', () => {
    show(linux('appmenu:close'));
    fireEvent.mouseDown(title(), { button: 0, clientX: 300, clientY: 10 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 330, clientY: 12 });
    expect(calls()).toEqual(['startDragging']);
    fireEvent.mouseDown(screen.getByRole('button', { name: 'Menu' }), { button: 0, clientX: 10, clientY: 10 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 40, clientY: 12 });
    fireEvent.mouseUp(document);
    expect(calls()).toEqual(['startDragging']);
  });

  it("dragging from a window button moves the window instead of running it; a click still runs it", () => {
    show(linux(':minimize,maximize,close'));
    const close = screen.getByRole('button', { name: 'Close' });
    fireEvent.mouseDown(close, { button: 0, clientX: 500, clientY: 10 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 502, clientY: 11 });
    expect(calls()).toEqual([]);
    fireEvent.mouseMove(document, { buttons: 1, clientX: 530, clientY: 12 });
    fireEvent.mouseUp(close);
    fireEvent.click(close, { detail: 1 });
    expect(calls()).toEqual(['startDragging']);
    // A press that doesn't move is a click, even after a drag the window manager ended.
    const minimize = screen.getByRole('button', { name: 'Minimize' });
    fireEvent.mouseDown(minimize, { button: 0, clientX: 400, clientY: 10 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 401, clientY: 10 });
    fireEvent.mouseUp(minimize);
    fireEvent.click(minimize, { detail: 1 });
    return waitFor(() => expect(calls()).toEqual(['startDragging', 'minimize']));
  });

  it('the keyboard still runs a window button after a drag from it', () => {
    show(linux('appmenu:close'));
    const close = screen.getByRole('button', { name: 'Close' });
    fireEvent.mouseDown(close, { button: 0, clientX: 500, clientY: 10 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 530, clientY: 12 });
    fireEvent.click(close, { detail: 0 });
    return waitFor(() => expect(calls()).toEqual(['startDragging', 'close']));
  });

  it("a double click does the desktop's double-click action, on empty space only", () => {
    show(linux('appmenu:close'));
    fireEvent.doubleClick(title());
    fireEvent.doubleClick(screen.getByRole('button', { name: 'Close' }));
    expect(calls()).toEqual(['toggleMaximize']);
    act(() => useWindowChrome.setState({ info: linux('appmenu:close', { doubleClick: 'minimize' }) }));
    fireEvent.doubleClick(bar());
    expect(calls()).toEqual(['toggleMaximize', 'minimize']);
  });

  it('a double click or the maximize button takes a full screen window out of full screen first', () => {
    show(linux('appmenu:maximize,close'));
    act(() => useWindowChrome.setState({ fullscreen: true }));
    fireEvent.doubleClick(title());
    expect(calls()).toEqual(['setFullscreen:false']);
    fireEvent.doubleClick(title());
    expect(calls()).toEqual(['setFullscreen:false', 'toggleMaximize']);
    act(() => useWindowChrome.setState({ fullscreen: true, maximized: true }));
    fireEvent.click(screen.getByRole('button', { name: 'Restore' }));
    return waitFor(() => expect(calls()).toEqual(['setFullscreen:false', 'toggleMaximize', 'setFullscreen:false']));
  });

  it('a middle click lowers the window (or what the desktop says); none does nothing', () => {
    show(linux('appmenu:close'));
    fireEvent(title(), new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    expect(calls()).toEqual(['windowManager:lower']);
    act(() => useWindowChrome.setState({ info: linux('appmenu:close', { middleClick: 'none' }) }));
    fireEvent(title(), new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    expect(calls()).toEqual(['windowManager:lower']);
  });

  it("a right click asks for the window manager's menu, and shows GitVolt's when it has none", async () => {
    show(linux('appmenu:close'));
    fireEvent.contextMenu(title(), { clientX: 200, clientY: 12 });
    expect(calls()).toEqual(['windowManager:menu']);
    await waitFor(() => expect(useMenu.getState().rows?.map((r) => ('label' in r ? r.label : r.kind))).toEqual(['Minimize', 'Maximize', 'separator', 'Close']));
    expect(useMenu.getState()).toMatchObject({ x: 200, y: 12 });
  });

  it("a right click on a button is the button's, not the title bar's", () => {
    show(linux('appmenu:close'));
    fireEvent.contextMenu(screen.getByRole('button', { name: 'Close' }));
    expect(calls()).toEqual([]);
  });

  it('the fallback menu runs on the window and says Restore when maximized', () => {
    const ops = { minimize: vi.fn(async () => {}), toggleMaximize: vi.fn(async () => {}), close: vi.fn(async () => {}) };
    const rows = fallbackWindowMenu(true, ops as never);
    expect(rows.map((r) => ('label' in r ? r.label : r.kind))).toEqual(['Minimize', 'Restore', 'separator', 'Close']);
    for (const r of rows) if (r.kind === 'action') r.run();
    expect([ops.minimize, ops.toggleMaximize, ops.close].map((f) => f.mock.calls.length)).toEqual([1, 1, 1]);
  });
});

describe('the resize edges', () => {
  it('each edge and corner resizes from where it is; none while maximized', () => {
    show(linux('appmenu:close'));
    const edges = [...document.querySelectorAll<HTMLElement>('.window-edge')];
    expect(edges.map((e) => e.dataset.direction)).toEqual(['North', 'NorthEast', 'East', 'SouthEast', 'South', 'SouthWest', 'West', 'NorthWest']);
    fireEvent.mouseDown(document.querySelector('.window-edge-se')!, { button: 0 });
    fireEvent.mouseDown(document.querySelector('.window-edge-w')!, { button: 2 });
    expect(calls()).toEqual(['startResizeDragging:SouthEast']);
    act(() => useWindowChrome.setState({ maximized: true }));
    expect(document.querySelector('.window-edges')).toBeNull();
  });
});

describe('on macOS', () => {
  const mac = (more: Partial<WindowChromeInfo> = {}): WindowChromeInfo => ({ frame: 'custom', platform: 'macos', layout: '', doubleClick: 'toggle-maximize', middleClick: 'none', rightClick: 'none', ...more });
  const order = () => [...bar().children].map((el) => el.getAttribute('aria-label') ?? el.className);

  it("the traffic lights' slot, then ☰ and the title, and no buttons of its own", () => {
    show(mac());
    expect(order()).toEqual(['title-bar-lights', 'Menu', 'title-bar-title']);
    expect(within(bar()).getAllByRole('button').map((b) => b.getAttribute('aria-label'))).toEqual(['Menu']);
    expect(bar()).toHaveClass('platform-macos');
    // The window keeps macOS's frame, which resizes it.
    expect(document.querySelector('.window-edges')).toBeNull();
  });

  it('full screen hides the traffic lights, and their slot goes; it comes back after', () => {
    show(mac());
    act(() => useWindowChrome.setState({ fullscreen: true }));
    expect(order()).toEqual(['Menu', 'title-bar-title']);
    act(() => useWindowChrome.setState({ fullscreen: false }));
    expect(order()).toEqual(['title-bar-lights', 'Menu', 'title-bar-title']);
  });

  it('drags from its empty space and title, and a double click does what System Settings says', () => {
    show(mac({ doubleClick: 'minimize' }));
    fireEvent.mouseDown(document.querySelector('.title-bar-lights')!, { button: 0, clientX: 30, clientY: 15 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 60, clientY: 20 });
    fireEvent.doubleClick(title());
    act(() => useWindowChrome.setState({ info: mac({ doubleClick: 'none' }) }));
    fireEvent.doubleClick(title());
    expect(calls()).toEqual(['startDragging', 'minimize']);
  });

  it('a middle or right click does nothing, as on a macOS title bar', () => {
    show(mac());
    fireEvent(title(), new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    fireEvent.contextMenu(title(), { clientX: 200, clientY: 12 });
    expect(calls()).toEqual([]);
    expect(useMenu.getState().rows).toBeFalsy();
  });
});

describe('on Windows', () => {
  const windows = (more: Partial<WindowChromeInfo> = {}): WindowChromeInfo => ({ ...linux(':minimize,maximize,close'), platform: 'windows', middleClick: 'none', ...more });
  const glyph = (name: string) => screen.getByRole('button', { name }).querySelector('svg')!.innerHTML;

  it("☰, the window's title, then flat minimize, maximize and close; maximize turns into restore", () => {
    show(windows());
    expect(bar()).toHaveClass('platform-windows');
    expect(within(bar()).getAllByRole('button').map((b) => b.getAttribute('aria-label'))).toEqual(['Menu', 'Minimize', 'Maximize', 'Close']);
    expect(title()).toHaveTextContent('GitVolt — orbital');
    // Windows' own glyphs: a full-box square, then two squares to restore.
    expect(glyph('Maximize')).toBe('<rect x="0.5" y="0.5" width="9" height="9"></rect>');
    act(() => useWindowChrome.setState({ maximized: true }));
    expect(glyph('Restore')).toBe('<rect x="0.5" y="2.5" width="7" height="7"></rect><path d="M2.5 2.5v-2h7v7h-2"></path>');
    expect(glyph('Close')).toBe('<path d="M0 0l10 10M10 0L0 10"></path>');
  });

  it('the buttons ask the window', () => {
    show(windows());
    for (const name of ['Minimize', 'Maximize', 'Restore', 'Close']) fireEvent.click(screen.getByRole('button', { name }));
    return waitFor(() => expect(calls()).toEqual(['minimize', 'toggleMaximize', 'toggleMaximize', 'close']));
  });

  it("only the top edge and corners are the page's: the system's border resizes from the rest", () => {
    show(windows());
    expect([...document.querySelectorAll<HTMLElement>('.window-edge')].map((e) => e.dataset.direction)).toEqual(['North', 'NorthEast', 'NorthWest']);
    fireEvent.mouseDown(document.querySelector('.window-edge-n')!, { button: 0 });
    expect(calls()).toEqual(['startResizeDragging:North']);
  });

  it('a double click maximizes, a right click asks for the window menu, a middle click does nothing', () => {
    show(windows());
    fireEvent.doubleClick(title());
    fireEvent(title(), new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    fireEvent.contextMenu(title(), { clientX: 200, clientY: 12 });
    expect(calls()).toEqual(['toggleMaximize', 'windowManager:menu']);
  });

  it('Alt+Space opens the window menu for the keyboard, under GitVolt\'s title bar only', async () => {
    const { WINDOW_MENU } = await import('./feature');
    expect(WINDOW_MENU.shortcuts).toEqual(['Alt+Space']);
    expect(WINDOW_MENU.when!()).toBe(false);
    act(() => useWindowChrome.setState({ info: { ...linux('appmenu:close'), platform: 'macos' } }));
    expect(WINDOW_MENU.when!()).toBe(false);
    act(() => useWindowChrome.setState({ info: windows() }));
    expect(WINDOW_MENU.when!()).toBe(true);
    await WINDOW_MENU.run();
    expect(calls()).toEqual(['windowManager:keyboard-menu']);
  });
});

describe('the tab bar under the title bar', () => {
  beforeEach(() => act(() => useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 'a', kind: 'repo', path: '/a', alias: null }], activeTab: 'a' } })));
  afterEach(() => act(() => useAppState.setState({ profile: EMPTY_PROFILE })));

  it('☰ is in the title bar, and the strip\'s empty space moves the window, its tabs never', () => {
    act(() => useWindowChrome.setState({ info: linux('appmenu:close') }));
    render(<TabBar />);
    expect(document.querySelector('.tab-bar')!.querySelector('[aria-label="Menu"]')).toBeNull();
    const strip = screen.getByRole('tablist');
    fireEvent.mouseDown(screen.getByRole('tab'), { button: 0, clientX: 40, clientY: 40 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 80, clientY: 40 });
    fireEvent.mouseUp(document);
    expect(calls()).toEqual([]);
    fireEvent.mouseDown(strip, { button: 0, clientX: 600, clientY: 40 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 640, clientY: 40 });
    expect(calls()).toEqual(['startDragging']);
  });

  it('with the system title bar, ☰ stays in the tab bar and the strip moves nothing', () => {
    render(<TabBar />);
    expect(document.querySelector('.tab-bar')!.querySelector('[aria-label="Menu"]')).not.toBeNull();
    fireEvent.mouseDown(screen.getByRole('tablist'), { button: 0, clientX: 600, clientY: 40 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 640, clientY: 40 });
    fireEvent.mouseUp(document);
    expect(calls()).toEqual([]);
  });

  const pressMove = (el: Element) => {
    fireEvent.mouseDown(el, { button: 0, clientX: 600, clientY: 20 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 640, clientY: 20 });
    fireEvent.mouseUp(el);
    fireEvent.click(el, { detail: 1 });
  };
  const menuOpen = () => useMenu.getState().rows !== null;
  const btn = (name: string) => screen.getByRole('button', { name: new RegExp(`^${name}`) });

  it('Open repository, the bell and Settings move the window on a press-and-move, and act on a click', () => {
    vi.mocked(runAction).mockClear();
    act(() => useWindowChrome.setState({ info: linux('appmenu:close') }));
    render(<TabBar />);
    for (const name of ['Open repository', 'Notifications', 'Settings']) {
      window.__gbWindowCalls = [];
      pressMove(btn(name));
      expect(calls()).toEqual(['startDragging']);
    }
    expect(menuOpen()).toBe(false);
    expect(runAction).not.toHaveBeenCalled();
    fireEvent.mouseDown(btn('Notifications'), { button: 0, clientX: 600, clientY: 20 });
    fireEvent.mouseUp(document);
    fireEvent.click(btn('Notifications'), { detail: 1 });
    expect(menuOpen()).toBe(true);
    act(() => useMenu.getState().close());
    fireEvent.mouseDown(btn('Settings'), { button: 0, clientX: 600, clientY: 20 });
    fireEvent.mouseUp(document);
    fireEvent.click(btn('Settings'), { detail: 1 });
    expect(runAction).toHaveBeenCalledWith('file.settings');
    // The keyboard's click always runs, even after a move.
    pressMove(btn('Open repository'));
    fireEvent.click(btn('Open repository'), { detail: 0 });
    expect(openFromStrip).toHaveBeenCalled();
  });

  it('a second click on the bell closes its menu', () => {
    render(<TabBar />);
    fireEvent.click(btn('Notifications'));
    expect(menuOpen()).toBe(true);
    // The open menu's outside-press dismiss (ContextMenu) calls this on the press, then the click follows.
    act(() => { pressedAnchor(btn('Notifications')); useMenu.getState().close(); });
    fireEvent.click(btn('Notifications'));
    expect(menuOpen()).toBe(false);
  });

  it('with the system title bar the buttons move nothing', () => {
    vi.mocked(runAction).mockClear();
    vi.mocked(openFromStrip).mockClear();
    render(<TabBar />);
    for (const name of ['Open repository', 'Settings']) pressMove(btn(name));
    expect(calls()).toEqual([]);
    expect(openFromStrip).toHaveBeenCalledTimes(1);
    expect(runAction).toHaveBeenCalledWith('file.settings');
  });
});

describe('compact mode: the tab bar is the title bar, the same on every platform', () => {
  const tabBar = () => document.querySelector<HTMLElement>('.tab-bar')!;
  const parts = () => [...tabBar().children].map((el) => el.getAttribute('aria-label') ?? el.className.split(' ')[0]);
  const showCompact = (info: WindowChromeInfo, tabs = 1) => {
    act(() => {
      useWindowChrome.setState({ info: { ...info, compact: true }, maximized: false, fullscreen: false });
      useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', name: 'Default', tabs: Array.from({ length: tabs }, (_, i) => ({ id: `t${i}`, kind: 'repo' as const, path: `/r${i}`, alias: null })), activeTab: 't0' } });
    });
    render(<><TitleBar /><TabBar /></>);
  };
  const mac = (): WindowChromeInfo => ({ frame: 'custom', platform: 'macos', layout: '', doubleClick: 'toggle-maximize', middleClick: 'none', rightClick: 'none' });
  const windows = (): WindowChromeInfo => ({ ...linux(':minimize,maximize,close'), platform: 'windows', middleClick: 'none' });
  afterEach(() => act(() => useAppState.setState({ profile: EMPTY_PROFILE })));

  it('on Windows: no title bar row; ☰, the tabs, the drag space, then the window buttons in the tab bar', () => {
    showCompact(windows());
    expect(bar()).toBeNull();
    expect(tabBar()).toHaveClass('compact', 'platform-windows');
    expect(parts()).toEqual(['tab-bar-drag', 'Menu', 'Open repository', 'Repositories', 'tab-bar-drag', 'Notifications', 'Settings', 'Profile: Default', 'title-bar-buttons']);
    expect(within(tabBar()).getAllByRole('button').slice(-3).map((b) => b.getAttribute('aria-label'))).toEqual(['Minimize', 'Maximize', 'Close']);
    // The page's top edge still resizes the window.
    expect(document.querySelector('.window-edge-n')).not.toBeNull();
  });

  it('on Linux: the window buttons on the side GNOME puts them', () => {
    showCompact(linux('close:minimize'));
    expect(parts()[0]).toBe('title-bar-buttons');
    expect(parts().slice(1, 4)).toEqual(['tab-bar-drag', 'Menu', 'Open repository']);
    expect(within(tabBar()).getAllByRole('button')[0]).toHaveAccessibleName('Close');
    // Maximized, the space stays: the close button is the screen's corner, not the space.
    act(() => useWindowChrome.setState({ maximized: true }));
    expect(screen.getByTestId('tab-bar-drag-lead')).toBeInTheDocument();
  });

  it('the space before ☰ moves the window, and goes when maximized with nothing on the left', () => {
    showCompact(windows());
    fireEvent.mouseDown(screen.getByTestId('tab-bar-drag-lead'), { button: 0, clientX: 10, clientY: 15 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 50, clientY: 20 });
    fireEvent.mouseUp(document);
    expect(calls()).toEqual(['startDragging']);
    act(() => useWindowChrome.setState({ maximized: true }));
    expect(screen.queryByTestId('tab-bar-drag-lead')).toBeNull();
  });

  it("on macOS: the traffic lights' slot first, and nothing at the end; full screen drops the slot", () => {
    showCompact(mac());
    expect(bar()).toBeNull();
    expect(parts().slice(0, 4)).toEqual(['title-bar-lights', 'tab-bar-drag', 'Menu', 'Open repository']);
    expect(parts().at(-1)).toBe('Profile: Default');
    expect(document.querySelector('.window-edge')).toBeNull();
    act(() => useWindowChrome.setState({ fullscreen: true }));
    expect(parts()[0]).toBe('Menu');
  });

  it("the drag space and the strip's empty space move the window, and a double click does what a title bar's does", () => {
    showCompact(windows());
    fireEvent.mouseDown(screen.getByTestId('tab-bar-drag'), { button: 0, clientX: 900, clientY: 15 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 940, clientY: 20 });
    fireEvent.mouseUp(document);
    fireEvent.mouseDown(screen.getByRole('tablist'), { button: 0, clientX: 600, clientY: 15 });
    fireEvent.mouseMove(document, { buttons: 1, clientX: 640, clientY: 20 });
    fireEvent.mouseUp(document);
    fireEvent.doubleClick(screen.getByRole('tablist'));
    fireEvent.doubleClick(screen.getByTestId('tab-bar-drag'));
    // Not a new tab, as the strip's double click is without compact mode.
    expect(useAppState.getState().profile.tabs).toHaveLength(1);
    expect(calls()).toEqual(['startDragging', 'startDragging', 'toggleMaximize', 'toggleMaximize']);
  });

  it('keeps the drag space with a full strip: the tabs scroll, nothing on the right goes', () => {
    showCompact(windows(), 30);
    expect(screen.getByTestId('tab-bar-drag')).toBeInTheDocument();
    expect(screen.getAllByRole('tab')).toHaveLength(30);
    for (const name of ['Notifications', 'Settings', 'Profile: Default', 'Close']) expect(within(tabBar()).getByRole('button', { name })).toBeInTheDocument();
  });

  it('is off under the system title bar: the plain tab bar, ☰ in it', () => {
    act(() => {
      useWindowChrome.setState({ info: { ...windows(), frame: 'system', compact: false }, maximized: false, fullscreen: false });
      useAppState.setState({ loaded: true, profile: { ...EMPTY_PROFILE, id: 'default', tabs: [{ id: 'a', kind: 'repo', path: '/a', alias: null }], activeTab: 'a' } });
    });
    render(<><TitleBar /><TabBar /></>);
    expect(tabBar()).not.toHaveClass('compact');
    expect(screen.queryByTestId('tab-bar-drag')).toBeNull();
    expect(within(tabBar()).getByRole('button', { name: 'Menu' })).toBeInTheDocument();
  });
});
