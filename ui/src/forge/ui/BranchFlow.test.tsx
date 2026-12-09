import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RowPayload } from '../../api/gen/RowPayload';
import { BranchFlow, FlowStrip, flowFit } from './BranchFlow';
import { commitsBetween, type RangeState } from './rangeStats';

const LONG = 'feature/a-very-long-branch-name-that-cannot-fit-in-half-of-the-card';
const ready = (commits: Array<{ sha: string; summary: string }> | null): RangeState => ({ status: 'ready', stats: { commits, files: 5, added: 128, deleted: 41 } });
const flow = (stats: RangeState, extra: { count?: number | null; none?: string } = {}) => (
  <BranchFlow from={{ branch: LONG, sub: 'origin' }} into={{ branch: 'dev', sub: 'origin' }} stats={stats} {...extra} />
);

describe('BranchFlow', () => {
  it('a long branch name ends in an ellipsis and its tooltip says it whole', async () => {
    render(flow({ status: 'loading' }));
    const name = screen.getByText(LONG);
    expect(name).toHaveClass('flow-name');
    fireEvent.mouseEnter(name.closest('.flow-branch')!);
    expect(await screen.findByRole('tooltip')).toHaveTextContent(LONG);
  });

  it('counts commits, files and lines; the commit list expands and collapses', () => {
    render(flow(ready([{ sha: 'a1f3c9e00', summary: 'Build the request' }, { sha: '7be2d1000', summary: 'Resolve the currency' }])));
    const card = screen.getByRole('region', { name: 'Branches' });
    expect(card).toHaveTextContent('2 commits5 files+128−41');
    const more = within(card).getByRole('button', { name: /Show commits/ });
    expect(more).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(more);
    expect(within(card).getByRole('list', { name: 'Commits' })).toHaveTextContent('a1f3c9eBuild the request7be2d10Resolve the currency');
    fireEvent.click(within(card).getByRole('button', { name: /Hide commits/ }));
    expect(within(card).queryByRole('list', { name: 'Commits' })).toBeNull();
  });

  it('the whole bar is the toggle: one button, a click on its counts toggles too', () => {
    render(flow(ready([{ sha: 'a1f3c9e00', summary: 'Build the request' }])));
    const card = screen.getByRole('region', { name: 'Branches' });
    const bar = within(card).getByRole('button', { name: /Show commits/ });
    expect(bar).toHaveClass('flow-meta');
    expect(bar).toHaveTextContent('1 commit5 files+128−41Show commits');
    fireEvent.click(bar.querySelector('.flow-add')!);
    expect(bar).toHaveAttribute('aria-expanded', 'true');
    expect(within(card).getByRole('list', { name: 'Commits' })).toBeTruthy();
    expect(within(bar).queryAllByRole('button')).toEqual([]);
  });

  it("Compare and review is the bar's other flat segment, past the divider, its own Tab stop after the toggle; its click doesn't toggle the list", () => {
    const run = vi.fn();
    const { rerender } = render(<BranchFlow from={{ branch: 'dev', sub: 'o' }} into={{ branch: 'main', sub: 'o' }} stats={ready([{ sha: 'a1f3c9e00', summary: 'One' }])} compare={{ run, busy: false, kind: 'gitlab' }} />);
    const card = screen.getByRole('region', { name: 'Branches' });
    const compare = within(card).getByRole('button', { name: 'Compare and review' });
    expect(compare).toHaveTextContent('Compare and review');
    // Two whole buttons side by side in the bar: the toggle as it was, then the divider and Compare, nothing between.
    const bar = compare.parentElement!;
    expect(bar).toHaveClass('flow-bar', 'split');
    const toggle = within(card).getByRole('button', { name: /Show commits/ });
    expect([...bar.children]).toEqual([toggle, bar.querySelector('.flow-divider'), compare]);
    expect(toggle).toHaveTextContent('1 commit5 files+128−41Show commits');
    // The label and its chevron: no ellipsizing wrapper, only the sizer that keeps Show and Hide the same width.
    expect([...toggle.querySelector('.flow-more')!.children].map((c) => c.getAttribute('class') ?? c.tagName)).toEqual(['flow-more-text', expect.stringMatching(/lucide/)]);
    expect(toggle.compareDocumentPosition(compare) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.mouseEnter(compare);
    expect(screen.getByRole('tooltip')).toHaveTextContent("Open the merge request's changes in the diff view, where you can add inline comments on any line and send them together as a review");
    fireEvent.mouseLeave(compare);
    fireEvent.click(compare);
    expect(run).toHaveBeenCalledTimes(1);
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    // Fetching the head: the spinner for the icon, the label kept, and no second click; with no commits to
    // list, the plain counts are the left segment.
    rerender(<BranchFlow from={{ branch: 'dev', sub: 'o' }} into={{ branch: 'main', sub: 'o' }} stats={{ status: 'none' }} none="Its commits aren't fetched into this repository" compare={{ run, busy: true, kind: 'github' }} />);
    const busy = within(card).getByRole('button', { name: 'Compare and review' });
    expect(busy).toHaveAttribute('aria-busy', 'true');
    expect(busy.querySelector('.spin')).toBeTruthy();
    expect(busy).toHaveTextContent('Compare and review');
    expect(busy.parentElement!.firstElementChild).toHaveClass('flow-meta');
    expect(busy.parentElement!.firstElementChild!.tagName).toBe('DIV');
    fireEvent.click(busy);
    expect(run).toHaveBeenCalledTimes(1);
    fireEvent.mouseEnter(busy);
    expect(screen.getByRole('tooltip')).toHaveTextContent("Open the pull request's changes");
  });

  it("flowFit: the toggle's content whole, then Compare's label if it fits beside it, and the files only past its icon alone", () => {
    // A 300px toggle and a 126px label (with its gap): 335px for the toggle, the divider and the icon alone.
    expect(flowFit(533, 300, 126)).toEqual({ labelled: true, files: true });
    expect(flowFit(461, 300, 126)).toEqual({ labelled: true, files: true });
    expect(flowFit(460, 300, 126)).toEqual({ labelled: false, files: true });
    expect(flowFit(335, 300, 126)).toEqual({ labelled: false, files: true });
    expect(flowFit(334, 300, 126)).toEqual({ labelled: false, files: false });
  });

  describe('measured, as the bar narrows', () => {
    // jsdom lays nothing out: a bar of `width`, and each element as wide as its text at 6px a character.
    let width = 0;
    const restore: Array<() => void> = [];
    const stub = (prop: 'clientWidth' | 'scrollWidth', get: (el: HTMLElement) => number) => {
      Object.defineProperty(HTMLElement.prototype, prop, { configurable: true, get() { return get(this as HTMLElement); } });
      restore.push(() => { delete (HTMLElement.prototype as unknown as Record<string, unknown>)[prop]; });
    };
    beforeEach(() => {
      stub('clientWidth', (el) => (el.classList.contains('flow-bar') ? width : 0));
      stub('scrollWidth', (el) => (el.textContent ?? '').length * 6);
    });
    afterEach(() => { while (restore.length) restore.pop()!(); });
    const show = (w: number) => {
      width = w;
      render(<BranchFlow from={{ branch: 'dev', sub: 'o' }} into={{ branch: 'main', sub: 'o' }} stats={ready([{ sha: 'a1f3c9e00', summary: 'One' }])} compare={{ run() {}, busy: false, kind: 'gitlab' }} />);
      return { label: document.querySelector('.flow-compare-label')!, files: document.querySelector('.flow-files')! };
    };

    // The toggle's parts, "1 commit", "5 files", "+128", "−41" and "Show commits ", are 210px; "Compare and review", 108px.
    it('wide enough, all of it shows', () => {
      const { label, files } = show(210 + 1 + 34 + 108);
      expect(label).not.toHaveClass('flow-gone');
      expect(files).not.toHaveClass('flow-gone');
      expect(label.closest('.flow-bar')).not.toHaveClass('tight');
    });
    it("narrower, Compare's label goes first (the button keeps its name); the toggle's text stays whole", () => {
      const { label, files } = show(210 + 1 + 34 + 107);
      expect(label).toHaveClass('flow-gone');
      expect(files).not.toHaveClass('flow-gone');
      expect(label.closest('.flow-bar')).toHaveClass('tight');
      expect(screen.getByRole('button', { name: 'Compare and review' })).toBeTruthy();
      expect(screen.getByRole('button', { name: /Show commits/ }).querySelector('.flow-gone')).toBeNull();
    });
    it('narrower than the toggle and the icon alone, the counts drop their files, and nothing else', () => {
      const { label, files } = show(210 + 1 + 33);
      expect(label).toHaveClass('flow-gone');
      expect(files).toHaveClass('flow-gone');
      expect(screen.getByRole('button', { name: /Show commits/ }).querySelectorAll('.flow-gone')).toHaveLength(1);
    });
  });

  it('the two segments are halves, the left never narrower than its whole content; tight, the plain counts give way', () => {
    // jsdom applies no stylesheet: the rule itself, as the bar's classes select it.
    const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), 'forgeUi.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
    const rule = (sel: string) => [...css.matchAll(/([^{}]+)\{([^}]*)\}/g)].find((m) => m[1].split(',').map((x) => x.trim()).includes(sel))?.[2] ?? '';
    expect(rule('.flow-bar.split > button.flow-meta.flow-toggle')).toMatch(/flex: 1 1 0;.*min-width: max-content/);
    expect(rule('.flow-bar.split > .flow-meta')).toMatch(/flex: 1 1 0;.*min-width: max-content/);
    expect(rule('button.flow-compare')).toMatch(/flex: 1 1 0;/);
    expect(rule('.flow-bar.split.tight > div.flow-meta')).toMatch(/flex: 0 1 auto; min-width: 0/);
  });

  it('Show and Hide commits take the same room, so opening the list moves nothing', () => {
    render(flow(ready([{ sha: 'a1f3c9e00', summary: 'One' }])));
    const text = () => screen.getByRole('button', { name: /(Show|Hide) commits/ }).querySelector('.flow-more-text')!;
    expect(text()).toHaveTextContent(/^Show commits$/);
    expect(text()).toHaveAttribute('data-other', 'Hide commits');
    fireEvent.click(screen.getByRole('button', { name: /Show commits/ }));
    expect(text()).toHaveTextContent(/^Hide commits$/);
    expect(text()).toHaveAttribute('data-other', 'Show commits');
    // jsdom applies no stylesheet: the rule that stacks the other label, hidden, in the same cell.
    const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), 'forgeUi.css'), 'utf8');
    expect(css).toMatch(/\.flow-more-text::after \{ content: attr\(data-other\); visibility: hidden; \}/);
    expect(css).toMatch(/\.flow-more-text > span, \.flow-more-text::after \{ grid-area: 1 \/ 1; \}/);
    expect(css).toMatch(/\.flow-more-text > span \{ justify-self: end; \}/);
  });

  it('without Compare (Create), the counts take the whole bar', () => {
    render(flow(ready([{ sha: 'a1f3c9e00', summary: 'One' }])));
    const bar = screen.getByRole('button', { name: /Show commits/ }).closest('.flow-bar')!;
    expect(bar).not.toHaveClass('split');
    expect(bar.querySelector('.flow-compare')).toBeNull();
  });

  it('says Counting… while it loads, a fallback count or the note when the repository lacks the commits', () => {
    const { rerender } = render(flow({ status: 'loading' }));
    expect(screen.getByText('Counting…')).toBeTruthy();
    rerender(flow({ status: 'none' }, { none: 'Merged into dev' }));
    expect(screen.getByText('Merged into dev')).toBeTruthy();
    rerender(flow({ status: 'none' }, { count: 3 }));
    expect(screen.getByRole('region', { name: 'Branches' })).toHaveTextContent('3 commits');
    // The graph didn't reach: no list, the fallback count.
    rerender(flow(ready(null), { count: 1 }));
    expect(screen.getByRole('region', { name: 'Branches' })).toHaveTextContent('1 commit5 files');
    expect(screen.queryByRole('button', { name: /Show commits/ })).toBeNull();
  });

  it('a target branch picker is a named button; the strip shows its message and action', () => {
    const onPick = vi.fn();
    render(<BranchFlow from={{ branch: 'f', sub: 'origin' }} into={{ branch: 'dev', sub: 'origin', pick: { label: 'Target branch', onPick } }} stats={{ status: 'loading' }} strip={<FlowStrip action={<button type="button">Push</button>}>not pushed</FlowStrip>} />);
    fireEvent.click(screen.getByRole('button', { name: 'Target branch' }));
    expect(onPick).toHaveBeenCalled();
    expect(screen.getByRole('status')).toHaveTextContent('not pushed');
  });
});

describe("commitsBetween (what the tip has and the base hasn't: git's base..tip)", () => {
  const row = (id: string, parents: string[]) => ({ id, parents, summary: `s-${id}`, wip: null }) as unknown as RowPayload;
  const rows = [row('t', ['m', 'x']), row('x', ['b']), row('m', ['b']), row('b', ['r']), row('r', [])];
  it('oldest first, a merged side branch\'s commit included, the base left out; the tip itself is empty', () => {
    expect(commitsBetween(rows, 't', 'b')?.map((c) => c.sha)).toEqual(['m', 'x', 't']);
    expect(commitsBetween(rows, 'b', 'b')).toEqual([]);
  });
  it('a branch that merged its target in lists its own commits: the base is then on a second parent', () => {
    // main: o ← b ← n; the branch forked at o, merged b in, then committed on.
    const merged = [row('n', ['b']), row('t', ['g']), row('g', ['f', 'b']), row('b', ['o']), row('f', ['o']), row('o', ['z'])];
    expect(commitsBetween(merged, 't', 'b')?.map((c) => c.sha)).toEqual(['f', 'g', 't']);
  });
  it('null when the range leaves the loaded graph', () => {
    expect(commitsBetween(rows, 'gone', 'b')).toBeNull();
    expect(commitsBetween([row('t', ['u']), row('b', [])], 't', 'b')).toBeNull();
  });
});

describe("BranchFlow's commit rows jump to the graph", () => {
  const commits = [{ sha: 'a1f3c9e00', summary: 'Build the request' }, { sha: '7be2d1000', summary: 'Resolve the currency' }];
  const show = (open: (sha: string) => void) => {
    render(<BranchFlow from={{ branch: 'dev', sub: 'origin' }} into={{ branch: 'main', sub: 'origin' }} stats={ready(commits)} jump={{ open }} />);
    fireEvent.click(screen.getByRole('button', { name: /Show commits/ }));
    return within(screen.getByRole('list', { name: 'Commits' }));
  };

  it('a loaded commit is a real button (focusable; Enter clicks it): a click opens it', () => {
    const open = vi.fn();
    const list = show(open);
    const row = list.getByRole('button', { name: /a1f3c9e/ });
    expect(row.tagName).toBe('BUTTON');
    expect(row).toHaveClass('flow-commit');
    row.focus();
    expect(row).toHaveFocus();
    fireEvent.click(row);
    expect(open).toHaveBeenCalledWith('a1f3c9e00');
  });

  it("every row is one, the list read from the repository when the graph doesn't show the branch: the jump reveals it", async () => {
    const open = vi.fn();
    const list = show(open);
    const row = list.getByRole('button', { name: /7be2d10/ });
    fireEvent.click(row);
    expect(open).toHaveBeenCalledWith('7be2d1000');
    fireEvent.mouseEnter(row);
    expect(await screen.findByRole('tooltip')).toHaveTextContent('Show 7be2d10 in the graph');
  });

  it('past the read\'s bound the count says "1000+ commits" and the list ends with a note', () => {
    const many = Array.from({ length: 1000 }, (_, i) => ({ sha: `${i}`.padStart(9, 'c'), summary: `Commit ${i}` }));
    render(<BranchFlow from={{ branch: 'dev', sub: 'origin' }} into={{ branch: 'main', sub: 'origin' }} stats={{ status: 'ready', stats: { commits: many, more: true, files: 5, added: 128, deleted: 41 } }} jump={{ open() {} }} />);
    const toggle = screen.getByRole('button', { name: /Show commits/ });
    expect(toggle).toHaveTextContent('1000+ commits5 files');
    fireEvent.click(toggle);
    const list = screen.getByRole('list', { name: 'Commits' });
    expect(list.lastElementChild).toHaveTextContent('Only the newest 1000 are listed');
    expect(within(list).getAllByRole('button')).toHaveLength(1000);
  });

  it('the "not fetched" footer is a button: it asks again with a spinner, then says it is still missing', async () => {
    let done!: (s: RangeState) => void;
    const recheck = vi.fn(() => new Promise<RangeState>((r) => { done = r; }));
    render(<BranchFlow from={{ branch: 'f', sub: 'o' }} into={{ branch: 'dev', sub: 'o' }} stats={{ status: 'none' }} none="Not fetched" recheck={recheck} />);
    const btn = screen.getByRole('button', { name: /Not fetched/ });
    expect(btn.tagName).toBe('BUTTON');
    expect(btn).toHaveAttribute('aria-busy', 'false');
    fireEvent.click(btn);
    expect(recheck).toHaveBeenCalledTimes(1);
    expect(btn).toHaveAttribute('aria-busy', 'true');
    fireEvent.click(btn);
    expect(recheck).toHaveBeenCalledTimes(1);
    await act(async () => { done({ status: 'none' }); });
    expect(btn).toHaveAttribute('aria-busy', 'false');
    fireEvent.mouseEnter(btn);
    expect(await screen.findByRole('tooltip')).toHaveTextContent(/Still not in this repository.*source branch/);
  });
});
