import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { RefLabel } from '../api/gen/RefLabel';
import type { RemoteRefLabel } from '../api/gen/RemoteRefLabel';
import type { TagRemoteLabel } from '../api/gen/TagRemoteLabel';
import type { TagRemoteState } from '../api/gen/TagRemoteState';
import { CHIP_GAP, CHIP_PAD, chipFont, chipWidth, textWidth } from './chipFit';
import { chipRefs } from './membership';
import { RefLabels } from './RefLabels';
import { useBranchDrag } from './branchDrag';
import { useTheme } from '../theme/store';
import { THEMES } from '../theme/themes';

const remote = (name: string, branch: string): RemoteRefLabel => ({ fullName: `refs/remotes/${name}/${branch}`, remote: name, host: null, hostKind: 'generic' });

const remoteOnly = (branch: string, ...remotes: string[]): RefLabel => ({
  row: 0, name: branch, local: null, tag: false, isHead: false, worktree: null, checkedOut: null,
  remotes: remotes.map((r) => remote(r, branch)),
});

const LONG = 'feature/a-very-long-branch-name-that-the-chip-truncates';

describe('RefLabels', () => {
  it('draws the rebased branch with a spinner at HEAD, even with no label of its own', () => {
    const { rerender } = render(<RefLabels labels={[]} color={0} rebasing="main" />);
    expect(screen.getByLabelText('main (rebasing)')).toHaveClass('ref-rebasing');
    const other = remoteOnly('topic', 'origin');
    rerender(<RefLabels labels={[other]} color={0} rebasing="main" />);
    expect(screen.getByLabelText('main (rebasing)')).toBeInTheDocument();
    rerender(<RefLabels labels={[other]} color={0} />);
    expect(screen.queryByLabelText('main (rebasing)')).toBeNull();
  });

  it('the rebasing chip expands on hover to its full name like the other chips, with its tooltip', () => {
    render(<RefLabels labels={[]} color={0} rebasing={LONG} width={60} />);
    const chip = screen.getByLabelText(`${LONG} (rebasing)`);
    expect(chip.querySelector('.ref-label-full')).toBeNull();
    fireEvent.mouseEnter(chip);
    expect(chip.querySelector('.ref-label-full .ref-name-full')).toHaveTextContent(LONG);
    expect(screen.getByRole('tooltip')).toHaveTextContent(`${LONG} is being rebased`);
    fireEvent.mouseLeave(chip);
    expect(chip.querySelector('.ref-label-full')).toBeNull();
  });

  it('in a column too narrow for them, the rebasing chip ellipsizes and the chips after it stay whole', () => {
    const detached: RefLabel = { row: 0, name: 'HEAD', local: null, tag: false, isHead: true, worktree: null, checkedOut: '/work/ferry', remotes: [] };
    const { container } = render(<RefLabels labels={[detached]} color={0} rebasing={LONG} width={160} />);
    const rebasing = screen.getByLabelText(`${LONG} (rebasing)`);
    // Its floor is its spinner, padding and border: the name gives up its room, not its icon.
    expect(rebasing.style.minWidth).toBe(`${CHIP_PAD + 12 + CHIP_GAP + 2}px`);
    const head = container.querySelector<HTMLElement>('.ref-labels > .ref-label-head:not(.ref-rebasing)')!;
    // `.ref-label-next` never shrinks (graph.css), so it isn't cut off at the column's edge.
    expect(head).toHaveClass('ref-label-next');
    expect(head.style.minWidth).toBe('');
  });

  it("a long first chip's floor keeps its icons, so the chip after it isn't pushed past the column's edge", () => {
    const first: RefLabel = { row: 0, name: LONG, local: `refs/heads/${LONG}`, tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [remote('origin', LONG)] };
    const tag: RefLabel = { row: 0, name: 'v1', local: null, tag: true, isHead: false, worktree: null, checkedOut: null, remotes: [] };
    const { container } = render(<RefLabels labels={[first, tag]} color={0} width={2000} />);
    const chips = container.querySelectorAll<HTMLElement>('.ref-labels > .ref-label');
    expect(chips).toHaveLength(2);
    expect(chips[0].style.minWidth).toBe(`${chipWidth(first, chipFont()) - textWidth(LONG, chipFont())}px`);
    expect(chips[1]).toHaveClass('ref-label-next');
  });

  it('a detached HEAD beside other chips is icon-only, named by its tooltip, and expands to "HEAD" on hover', () => {
    const detached: RefLabel = { row: 0, name: 'HEAD', local: null, tag: false, isHead: true, worktree: null, checkedOut: null, remotes: [] };
    const main: RefLabel = { row: 0, name: 'main', local: 'refs/heads/main', tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [] };
    const { container, rerender } = render(<RefLabels labels={[detached, main]} color={0} rebasing="feature/x" width={300} sha={'c'.repeat(40)} />);
    const head = container.querySelector<HTMLElement>('.ref-labels > .ref-label-head:not(.ref-rebasing)')!;
    expect(head).toHaveClass('compact');
    expect(head.querySelector('.ref-name')).toBeNull();
    fireEvent.mouseEnter(head);
    expect(screen.getByRole('tooltip')).toHaveTextContent('HEAD (detached at ccccccc)');
    expect(head.querySelector('.ref-label-full')).toHaveTextContent('HEAD');
    fireEvent.mouseLeave(head);
    // Alone in its cell, it keeps its name.
    rerender(<RefLabels labels={[detached]} color={0} width={300} sha={'c'.repeat(40)} />);
    const alone = container.querySelector<HTMLElement>('.ref-labels > .ref-label-head')!;
    expect(alone).not.toHaveClass('compact');
    expect(alone).toHaveTextContent('HEAD');
  });

  it("marks the checked-out branch's chip, its bigger check and its connector; other rows' aren't", () => {
    const head: RefLabel = { row: 0, name: 'main', local: 'refs/heads/main', tag: false, isHead: true, worktree: null, checkedOut: null, remotes: [] };
    const { container, rerender } = render(<RefLabels labels={[head, remoteOnly('topic', 'origin')]} color={0} membership={{ name: 'x', color: 1, ref: 'refs/heads/x' }} />);
    const labels = container.querySelector('.ref-labels')!;
    expect(labels).toHaveClass('ref-labels-head');
    expect(labels.querySelector(':scope > .ref-label')).toHaveClass('ref-label-head');
    expect(labels.querySelector(':scope > .ref-label [aria-label="HEAD"]')).toHaveClass('ref-head-check');
    // The dimmed membership chip is never the head chip.
    expect(labels.querySelector('.ref-label-dim')).not.toHaveClass('ref-label-head');
    rerender(<RefLabels labels={[remoteOnly('topic', 'origin')]} color={0} />);
    expect(container.querySelector('.ref-labels')).not.toHaveClass('ref-labels-head');
    expect(container.querySelector('.ref-label-head')).toBeNull();
  });

  it('outline source icons (laptop, generic remote) are a step bigger than the filled brand marks, so they read the same size', () => {
    const label: RefLabel = {
      row: 0, name: 'dev', local: 'refs/heads/dev', tag: false, isHead: false, worktree: null, checkedOut: null,
      remotes: [{ fullName: 'refs/remotes/origin/dev', remote: 'origin', host: 'gitlab.example.com', hostKind: 'gitlab' }, remote('backup', 'dev')],
    };
    const { container } = render(<RefLabels labels={[label]} color={0} />);
    const chip = container.querySelector('.ref-label')!;
    const sizeOf = (sel: string) => chip.querySelector(sel)!.getAttribute('width');
    expect(sizeOf('[aria-label="local"]')).toBe('14');
    expect(sizeOf('[data-host-kind="generic"]')).toBe('14');
    expect(sizeOf('[data-host-kind="gitlab"]')).toBe('12');
  });

  /** A source icon's hover target in the expanded (hovered) copy, the one the pointer can reach. */
  const fullIcon = (container: HTMLElement, aria: string) => container.querySelector('.ref-label-full')!.querySelector(`[aria-label="${aria}"]`)!.closest('.ref-icon')!;

  it('shows a remote-only label by its branch part; its remote icon\'s (instant) tooltip reads `origin → <branch> (Remote)`', () => {
    const { container } = render(<RefLabels labels={[remoteOnly('p/janderson/foo', 'origin')]} color={0} />);
    const chip = screen.getByText('p/janderson/foo').closest('.ref-label')!;
    expect(chip).not.toHaveAttribute('title');
    fireEvent.mouseEnter(chip);
    // The name itself has no tooltip.
    expect(screen.queryByRole('tooltip')).toBeNull();
    fireEvent.mouseEnter(fullIcon(container, 'remote origin'));
    const tip = screen.getByRole('tooltip');
    expect(tip.textContent).toBe('origin → p/janderson/foo (Remote)');
    // The remote name is highlighted, the branch dimmed (tooltip.css / graph.css).
    expect(tip.querySelector('.ref-tip-remote')!.textContent).toBe('origin');
    expect(tip.querySelector('.ref-tip-branch')!.textContent).toBe('p/janderson/foo');
  });

  it('one chip per branch name: one icon per ref, each with its own short-name tooltip (no refs/heads/)', () => {
    const label: RefLabel = { row: 0, name: 'foo', local: 'refs/heads/foo', tag: false, isHead: true, worktree: null, checkedOut: null, remotes: [remote('origin', 'foo'), remote('upstream', 'foo')] };
    const { container } = render(<RefLabels labels={[label]} color={0} />);
    const chip = container.querySelector('.ref-labels > .ref-label')!;
    expect(chip.querySelectorAll(':scope > .ref-icon [aria-label="local"]')).toHaveLength(1);
    expect(chip.querySelector('[aria-label="remote origin"]')).not.toBeNull();
    expect(chip.querySelector('[aria-label="remote upstream"]')).not.toBeNull();
    fireEvent.mouseEnter(chip);
    expect(screen.queryByRole('tooltip')).toBeNull();
    for (const [aria, tip] of [['local', 'foo (Local)'], ['remote origin', 'origin → foo (Remote)'], ['remote upstream', 'upstream → foo (Remote)']]) {
      const icon = fullIcon(container, aria);
      fireEvent.mouseEnter(icon);
      expect(screen.getByRole('tooltip').textContent).toBe(tip);
      // Back onto the copy's name: still over the chip, so it stays expanded, with no tooltip.
      fireEvent.mouseLeave(icon, { relatedTarget: container.querySelector('.ref-name-full') });
      expect(screen.queryByRole('tooltip')).toBeNull();
    }
    expect(document.body.textContent).not.toMatch(/refs\//);
  });

  it('a remote icon keeps the upstream\'s own branch name when it differs from the local one', () => {
    const label: RefLabel = { row: 0, name: 'foo', local: 'refs/heads/foo', tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [remote('origin', 'feature/foo')] };
    const { container } = render(<RefLabels labels={[label]} color={0} />);
    fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
    fireEvent.mouseEnter(fullIcon(container, 'remote origin'));
    expect(screen.getByRole('tooltip').textContent).toBe('origin → feature/foo (Remote)');
  });

  it('the resting chip\'s icons show their tooltip too, at once: the pointer can land on one before the expanded copy covers it', () => {
    const label: RefLabel = { row: 0, name: 'foo', local: 'refs/heads/foo', tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [] };
    const { container } = render(<RefLabels labels={[label]} color={0} />);
    fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label > .ref-icon')!);
    expect(screen.getByRole('tooltip').textContent).toBe('foo (Local)');
  });

  it('stays expanded while the pointer moves onto the expanded copy (including its icons), collapses on leaving it', () => {
    const label: RefLabel = { row: 0, name: LONG, local: `refs/heads/${LONG}`, tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [remote('origin', LONG)] };
    const { container } = render(<div data-testid="outside"><RefLabels labels={[label]} color={0} /></div>);
    const chip = container.querySelector('.ref-labels > .ref-label')!;
    fireEvent.mouseEnter(chip);
    const icon = fullIcon(container, 'remote origin');
    // Onto the copy's cloud icon, past the resting chip's right edge: still expanded, and the
    // icon's tooltip shows.
    fireEvent.mouseLeave(chip, { relatedTarget: icon });
    fireEvent.mouseEnter(icon);
    expect(container.querySelector('.ref-label-full')).not.toBeNull();
    expect(screen.getByRole('tooltip').textContent).toBe(`origin → ${LONG} (Remote)`);
    fireEvent.mouseLeave(chip, { relatedTarget: screen.getByTestId('outside') });
    expect(container.querySelector('.ref-label-full')).toBeNull();
  });

  describe('the hover stack', () => {
    const three = [remoteOnly('main', 'origin'), remoteOnly('foo', 'origin', 'upstream'), remoteOnly(LONG, 'fork')];
    const rows = (c: HTMLElement) => [...c.querySelectorAll('.ref-stack > .ref-stack-row')];

    it('hovering the chip or the +N badge stacks one full row per label; nothing renders before; leaving closes it', () => {
      const { container } = render(<RefLabels labels={three} color={0} />);
      expect(container.querySelector('.ref-stack')).toBeNull();
      for (const el of [container.querySelector('.ref-labels > .ref-label')!, screen.getByText('+2').closest('.ref-more')!]) {
        fireEvent.mouseEnter(el);
        expect(rows(container).map((r) => r.querySelector('.ref-name-full')!.textContent)).toEqual(['main', 'foo', LONG]);
        expect(el.contains(container.querySelector('.ref-stack'))).toBe(true);
        expect(container.querySelector('.ref-label-full')).toBeNull();
        // Rows keep their source icons (and their tooltips).
        expect(rows(container)[1].querySelectorAll('.ref-icon')).toHaveLength(2);
        fireEvent.mouseLeave(el);
        expect(container.querySelector('.ref-stack')).toBeNull();
      }
      expect(screen.queryByRole('tooltip')).toBeNull();
    });

    it('is never compact, even in a compact column', () => {
      const { container } = render(<RefLabels labels={three} color={0} compact />);
      fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
      expect(rows(container)).toHaveLength(3);
      expect(rows(container)[0].querySelector('.ref-name-full')!.textContent).toBe('main');
    });

    it("a row's hover starts that ref's branch focus, leaving or unmounting ends it", () => {
      const calls: (readonly string[] | null)[] = [];
      const { container, unmount } = render(<RefLabels labels={three} color={0} onBranchHover={(r) => calls.push(r)} />);
      fireEvent.mouseEnter(screen.getByText('+2').closest('.ref-more')!);
      fireEvent.mouseEnter(rows(container)[2]);
      expect(calls.at(-1)).toEqual(chipRefs(three[2]));
      fireEvent.mouseLeave(rows(container)[2], { relatedTarget: container.querySelector('.ref-stack') });
      expect(calls.at(-1)).toBeNull();
      fireEvent.mouseEnter(rows(container)[1]);
      expect(calls.at(-1)).toEqual(chipRefs(three[1]));
      unmount();
      expect(calls.at(-1)).toBeNull();
    });

    it("a row's right-click opens that label's menu (once, not the first chip's)", () => {
      const seen: string[] = [];
      const { container } = render(<RefLabels labels={three} color={0} onContextMenu={(l) => seen.push(l.name)} />);
      fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
      fireEvent.contextMenu(rows(container)[1]);
      fireEvent.contextMenu(rows(container)[0]);
      expect(seen).toEqual(['foo', 'main']);
    });

    it('a single label keeps the one-chip copy and has no +N or stack', () => {
      const { container } = render(<RefLabels labels={[three[0]]} color={0} />);
      fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
      expect(container.querySelector('.ref-label-full')).not.toBeNull();
      expect(container.querySelector('.ref-stack')).toBeNull();
      expect(container.querySelector('.ref-more')).toBeNull();
    });
  });

  it('a membership chip goes after the real chips and the +N badge, before the connector, without changing them', () => {
    const tagOnly: RefLabel = { row: 0, name: 'v1', local: null, remotes: [], tag: true, isHead: false, worktree: null, checkedOut: null };
    const membership = { name: 'main', color: 2, ref: 'refs/heads/main' };
    const { container } = render(<RefLabels labels={[tagOnly, remoteOnly('x', 'origin')]} color={0} membership={membership} />);
    const kids = [...container.querySelector('.ref-labels')!.children].map((el) => el.className);
    expect(kids).toEqual(['ref-label', 'ref-more', 'ref-dim-slot', 'ref-connector']);
    expect(container.querySelector('.ref-more')).toHaveTextContent('+1');
    const slot = container.querySelector('.ref-dim-slot')!;
    // The line filler first (it carries the connector line when the chip is dropped), then the chip.
    expect([...slot.children].map((el) => el.className)).toEqual(['ref-dim-fill', 'ref-label ref-label-dim']);
    expect(slot.querySelector('.ref-label-dim')).toHaveTextContent('main');
  });

  it('the membership chip expands like the others while hovered: an untruncated copy over it, gone on leaving', () => {
    const tagOnly: RefLabel = { row: 0, name: 'v1', local: null, remotes: [], tag: true, isHead: false, worktree: null, checkedOut: null };
    const membership = { name: LONG, color: 1, ref: `refs/heads/${LONG}` };
    // Alone on its row, and after a real chip (in the slot).
    for (const labels of [[], [tagOnly]]) {
      const { container, unmount } = render(<RefLabels labels={labels} color={0} membership={membership} />);
      const dim = container.querySelector('.ref-label-dim')!;
      expect(container.querySelector('.ref-label-full')).toBeNull();
      fireEvent.mouseEnter(dim);
      const full = dim.querySelector(':scope > .ref-label-full');
      expect(full).toHaveTextContent(LONG);
      expect(full).toHaveAttribute('aria-hidden', 'true');
      expect(full!.querySelector('.ref-name-full')).not.toBeNull();
      // Still no tooltip on the name.
      expect(screen.queryByRole('tooltip')).toBeNull();
      fireEvent.mouseLeave(dim);
      expect(container.querySelector('.ref-label-full')).toBeNull();
      unmount();
    }
  });

  it('with no chips of its own, the membership chip stands alone (no connector)', () => {
    const { container } = render(<RefLabels labels={[]} color={0} membership={{ name: 'main', color: 0, ref: 'refs/heads/main' }} />);
    expect(container.querySelector('.ref-label-dim')).toHaveTextContent('main');
    expect(container.querySelector('.ref-connector')).toBeNull();
    expect(container.querySelector('.ref-dim-slot')).toBeNull();
  });

  it('hovering the chip floats an untruncated copy over it, and leaving collapses it', () => {
    const label: RefLabel = { row: 0, name: LONG, local: `refs/heads/${LONG}`, tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [] };
    const { container } = render(<RefLabels labels={[label]} color={0} />);
    expect(container.querySelector('.ref-label-full')).toBeNull();
    const chip = container.querySelector('.ref-labels > .ref-label')!;
    fireEvent.mouseEnter(chip);

    const full = container.querySelector('.ref-label-full')!;
    expect(full).not.toBeNull();
    expect(full).toHaveAttribute('aria-hidden', 'true');
    // An overlay (absolutely positioned inside the chip), not a width change of the in-flow chip.
    expect(chip.contains(full)).toBe(true);
    const name = full.querySelector('.ref-name-full')!;
    expect(name.textContent).toBe(LONG);
    // The full name: none of the truncating class or styles.
    expect(name).not.toHaveClass('ref-name');
    expect(full.querySelector('.ref-name')).toBeNull();
    expect((name as HTMLElement).style.textOverflow).toBe('');
    expect((full as HTMLElement).style.maxWidth).toBe('');
    // The in-flow chip and the connector are untouched.
    expect(chip.querySelector(':scope > .ref-name')!.textContent).toBe(LONG);
    expect(container.querySelector('.ref-connector')).not.toBeNull();

    fireEvent.mouseLeave(chip);
    expect(container.querySelector('.ref-label-full')).toBeNull();
  });
});

describe('RefLabels and the theme', () => {
  it("colours the chip, its connector and the dimmed membership chip in the theme's lanes, a custom theme's included", () => {
    act(() => useTheme.getState().set(THEMES['default-dark']));
    const { container } = render(<RefLabels labels={[remoteOnly('topic', 'origin')]} color={2} membership={{ name: 'x', color: 3, ref: 'refs/heads/x' }} />);
    const lane = () => (container.querySelector('.ref-labels') as HTMLElement).style.getPropertyValue('--lane-color');
    const dim = () => (container.querySelector('.ref-label-dim') as HTMLElement).style.getPropertyValue('--lane-color');
    expect(lane()).toBe(THEMES['default-dark'].graph[2]);
    act(() => useTheme.getState().set({ ...THEMES.dracula, graph: THEMES.dracula.graph.map((c, i) => (i === 2 ? '#123456' : c)) }));
    expect(lane()).toBe('#123456');
    expect(dim()).toBe(THEMES.dracula.graph[3]);
    act(() => useTheme.getState().set(THEMES['default-dark']));
  });
});

describe('RefLabels, several labels', () => {
  const local = (name: string, isHead = false): RefLabel => ({ row: 0, name, local: `refs/heads/${name}`, tag: false, isHead, worktree: null, checkedOut: null, remotes: [] });
  const labels = [local('dev', true), local('prod'), local('staging')];

  it('shows every chip side by side when the column has room, with no +N', () => {
    const { container } = render(<RefLabels labels={labels} color={0} width={600} />);
    const chips = container.querySelectorAll('.ref-labels > .ref-label');
    expect([...chips].map((c) => c.textContent)).toEqual(['dev', 'prod', 'staging']);
    expect(chips[0]).toHaveClass('ref-label-head');
    expect(chips[1]).not.toHaveClass('ref-label-head');
    expect(container.querySelector('.ref-more')).toBeNull();
  });

  it('shows what fits and collapses the rest into a lane-coloured +N (lit when the first chip is HEAD)', () => {
    const { container } = render(<RefLabels labels={labels} color={0} width={160} />);
    expect(container.querySelectorAll('.ref-labels > .ref-label')).toHaveLength(2);
    const more = container.querySelector('.ref-more')!;
    expect(more).toHaveTextContent('+1');
    expect(more).toHaveClass('ref-more-head');
  });

  it('warns, first in the chip, when the upstream has another branch name; its own instant tooltip', () => {
    const tip = "Tracks origin/feature/b, not a branch named feature/a. That's often a mistake.";
    const { container, rerender } = render(<RefLabels labels={[{ ...local('feature/a'), upstreamMismatch: 'origin/feature/b' }]} color={0} />);
    const chip = container.querySelector('.ref-labels > .ref-label')!;
    const warn = screen.getByRole('img', { name: tip });
    expect(chip.firstElementChild).toBe(warn);
    fireEvent.mouseEnter(warn);
    expect(screen.getByRole('tooltip')).toHaveTextContent(tip);
    fireEvent.mouseLeave(warn);
    rerender(<RefLabels labels={[local('feature/a')]} color={0} />);
    expect(container.querySelector('.upstream-warn')).toBeNull();
  });

  it("marks an annotated tag and shows its message, tagger and date; a lightweight tag's names its commit", () => {
    const tag = (annotation?: RefLabel['annotation']): RefLabel => ({ row: 0, name: 'v1.0', local: null, tag: true, isHead: false, worktree: null, checkedOut: null, remotes: [], ...(annotation && { annotation }) });
    const { container, rerender } = render(<RefLabels labels={[tag({ message: 'Release 1.0\n\nNotes', truncated: true, tagger: 'Ada', time: 1_700_000_000 })]} color={0} sha={'abcdef1234'.padEnd(40, '0')} />);
    expect(screen.getByLabelText('annotated tag')).toBeInTheDocument();
    fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
    const tip = screen.getByRole('tooltip');
    expect(tip.querySelector('.tag-tip-message')!.textContent).toBe('Release 1.0\n\nNotes\n…');
    expect(tip.querySelector('.tag-tip-meta')).toHaveTextContent(/^Ada · 2023-11-1\d/);
    fireEvent.mouseLeave(container.querySelector('.ref-labels > .ref-label')!);
    rerender(<RefLabels labels={[tag()]} color={0} sha={'abcdef1234'.padEnd(40, '0')} />);
    expect(screen.queryByLabelText('annotated tag')).toBeNull();
    expect(screen.getByLabelText('tag')).toBeInTheDocument();
    fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
    expect(screen.getByRole('tooltip')).toHaveTextContent('Lightweight tagabcdef');
  });

  it('compact, or no width: the first chip and +N; the badge is not lit off the active branch', () => {
    const { container, rerender } = render(<RefLabels labels={labels} color={0} width={600} compact />);
    expect(container.querySelectorAll('.ref-labels > .ref-label')).toHaveLength(1);
    expect(container.querySelector('.ref-more')).toHaveTextContent('+2');
    rerender(<RefLabels labels={[local('prod'), local('dev')]} color={0} />);
    expect(container.querySelector('.ref-more')).toHaveTextContent('+1');
    expect(container.querySelector('.ref-more')).not.toHaveClass('ref-more-head');
  });
});

describe("a worktree's detached-HEAD chip", () => {
  const sha = 'c'.repeat(40);
  const wt = (name: string, isHead = false): RefLabel => ({ row: 0, name, local: null, tag: false, isHead, worktree: isHead ? null : `/src/${name}`, checkedOut: `/src/${name}`, remotes: [] });
  const main: RefLabel = { row: 0, name: 'main', local: 'refs/heads/main', tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [] };

  it("another worktree's: its folder name and the worktree icon; hovering shows its path", () => {
    const { container } = render(<RefLabels labels={[wt('wt-two')]} color={0} width={300} sha={sha} />);
    const chip = container.querySelector<HTMLElement>('.ref-labels > .ref-label')!;
    expect(chip).toHaveClass('ref-worktree');
    expect(chip).not.toHaveClass('ref-label-head');
    expect(chip.querySelector('.ref-name')).toHaveTextContent('wt-two');
    expect(chip.querySelector('[aria-label="worktree"]')).not.toBeNull();
    expect(chip).not.toHaveTextContent('(detached)');
    fireEvent.mouseEnter(chip);
    expect(screen.getByRole('tooltip')).toHaveTextContent('/src/wt-two (HEAD detached at ccccccc)');
  });

  it("the active worktree's: HEAD's check and look, its name, then (detached); icon-only when crowded, like HEAD's", () => {
    const { container, rerender } = render(<RefLabels labels={[wt('wt-one', true)]} color={0} width={300} sha={sha} />);
    const chip = container.querySelector<HTMLElement>('.ref-labels > .ref-label')!;
    expect(chip).toHaveClass('ref-label-head', 'ref-worktree');
    expect(chip.querySelector('[aria-label="HEAD"]')).not.toBeNull();
    expect(chip.querySelector('[aria-label="worktree"]')).not.toBeNull();
    expect(chip.querySelector('.ref-name')).toHaveTextContent('wt-one');
    expect(chip.querySelector('.ref-detached')).toHaveTextContent('(detached)');
    rerender(<RefLabels labels={[wt('wt-one', true), main]} color={0} width={300} sha={sha} />);
    const crowded = container.querySelector<HTMLElement>('.ref-labels > .ref-label-head')!;
    expect(crowded).toHaveClass('compact');
    expect(crowded.querySelector('.ref-name')).toBeNull();
    expect(crowded.querySelector('[aria-label="worktree"]')).not.toBeNull();
  });

  it('several worktrees on one commit: a chip each, the overflow in +N as for branches', () => {
    const many = [wt('wt-a'), wt('wt-b'), wt('wt-c')];
    const { container, rerender } = render(<RefLabels labels={many} color={0} width={600} />);
    expect([...container.querySelectorAll('.ref-labels > .ref-label .ref-name')].map((c) => c.textContent)).toEqual(['wt-a', 'wt-b', 'wt-c']);
    rerender(<RefLabels labels={many} color={0} width={150} />);
    expect(container.querySelector('.ref-more')).toHaveTextContent(/^\+[12]$/);
  });

  it('a double-click and a right-click hand over the label; a click bubbles to the row to select it', () => {
    const onRowClick = vi.fn();
    const onDoubleClick = vi.fn();
    const onContextMenu = vi.fn();
    const label = wt('wt-two');
    const { container } = render(<div onClick={onRowClick}><RefLabels labels={[label, main]} color={0} width={600} onDoubleClick={onDoubleClick} onContextMenu={onContextMenu} /></div>);
    const chip = container.querySelector<HTMLElement>('.ref-worktree')!;
    fireEvent.click(chip);
    expect(onRowClick).toHaveBeenCalledTimes(1);
    expect(onDoubleClick).not.toHaveBeenCalled();
    fireEvent.doubleClick(chip);
    expect(onDoubleClick).toHaveBeenCalledWith(label, expect.anything());
    fireEvent.contextMenu(chip);
    expect(onContextMenu).toHaveBeenCalledWith(label, expect.anything());
  });

  it("the chip's tooltip sits beside its open stack, and gives way at once to the next row and its icons", () => {
    const labels = [wt('wt-with-a-long-folder-name'), remoteOnly('dev', 'origin')];
    const { container } = render(<RefLabels labels={labels} color={0} width={90} sha={sha} />);
    const chip = container.querySelector<HTMLElement>('.ref-labels > .ref-worktree')!;
    const box = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
      if (this.classList.contains('ref-stack')) return new DOMRect(100, 40, 240, 44);
      if (this === chip) return new DOMRect(100, 40, 80, 22);
      return new DOMRect(0, 0, 0, 0);
    });
    const tips = () => screen.queryAllByRole('tooltip').map((t) => t.textContent);
    fireEvent.mouseEnter(chip);
    expect(tips()).toEqual(['/src/wt-with-a-long-folder-name (HEAD detached at ccccccc)']);
    // Right of the stack, at the chip's height: not over the row below it.
    expect(screen.getByRole('tooltip').style.left).toBe(`${340 + 6}px`);
    expect(screen.getByRole('tooltip').style.top).toBe('51px');
    const next = [...container.querySelectorAll<HTMLElement>('.ref-stack-row')][1];
    fireEvent.mouseEnter(next, { relatedTarget: chip });
    expect(tips()).toEqual([]);
    const icon = next.querySelector<HTMLElement>('.ref-icon')!;
    fireEvent.mouseEnter(icon, { relatedTarget: next });
    expect(tips()).toEqual(['origin → dev (Remote)']);
    fireEvent.mouseLeave(icon, { relatedTarget: next });
    fireEvent.mouseLeave(next, { relatedTarget: chip });
    expect(tips()).toEqual(['/src/wt-with-a-long-folder-name (HEAD detached at ccccccc)']);
    box.mockRestore();
  });

  it("a hidden one's row in the hover stack: its tooltip, and a click bubbles to the row", () => {
    const onRowClick = vi.fn();
    const hidden = wt('wt-hidden-in-the-stack');
    const { container } = render(<div onClick={onRowClick}><RefLabels labels={[main, hidden]} color={0} width={90} sha={sha} /></div>);
    fireEvent.mouseEnter(container.querySelector('.ref-more')!);
    const row = [...container.querySelectorAll<HTMLElement>('.ref-stack-row')].find((r) => r.textContent?.includes('wt-hidden-in-the-stack'))!;
    fireEvent.mouseEnter(row);
    expect(screen.getByRole('tooltip')).toHaveTextContent('/src/wt-hidden-in-the-stack (HEAD detached at ccccccc)');
    fireEvent.click(row);
    expect(onRowClick).toHaveBeenCalledTimes(1);
  });
});

describe('branch drag', () => {
  const local = (name: string, extra: Partial<RefLabel> = {}): RefLabel => ({ row: 0, name, local: `refs/heads/${name}`, tag: false, isHead: false, worktree: null, checkedOut: null, remotes: [], ...extra });
  const tag: RefLabel = { row: 0, name: 'v1', local: null, tag: true, isHead: false, worktree: null, checkedOut: null, remotes: [] };
  const detached: RefLabel = { row: 0, name: 'HEAD', local: null, tag: false, isHead: true, worktree: null, checkedOut: null, remotes: [] };
  const worktree: RefLabel = { row: 0, name: 'wt', local: null, tag: false, isHead: false, worktree: '/src/wt', checkedOut: '/src/wt', remotes: [] };
  const dragRefs = (c: HTMLElement) => [...c.querySelectorAll('[data-drag-branch]')].map((el) => `${el.className.split(' ')[0]} ${el.getAttribute('data-drag-branch')}`);

  it('local branch chips and their stack rows carry their ref; tags, remote-only, detached-HEAD, worktree, rebasing and membership chips do not', () => {
    const labels = [local('main', { isHead: true, remotes: [remote('origin', 'main')] }), tag, remoteOnly('topic', 'origin'), worktree, local('elsewhere', { worktree: '/src/b', checkedOut: '/src/b' })];
    const { container } = render(<RefLabels labels={labels} color={0} width={2000} rebasing="feature/r" membership={{ name: 'x', color: 1, ref: 'refs/heads/x' }} />);
    expect(dragRefs(container)).toEqual(['ref-label refs/heads/main', 'ref-label refs/heads/elsewhere']);
    const { container: alone } = render(<RefLabels labels={[detached]} color={0} />);
    expect(dragRefs(alone)).toEqual([]);
    const { container: stacked } = render(<RefLabels labels={[local('a'), tag, local('b')]} color={0} />);
    fireEvent.mouseEnter(stacked.querySelector('.ref-labels > .ref-label')!);
    expect(dragRefs(stacked)).toEqual(['ref-label refs/heads/a', 'ref-stack-row refs/heads/a', 'ref-stack-row refs/heads/b']);
  });

  it("the dragged branch's chips and the one under the pointer follow the drag store", () => {
    const { container } = render(<><RefLabels labels={[local('a')]} color={0} /><RefLabels labels={[local('b'), local('c')]} color={0} /></>);
    const chip = (name: string) => container.querySelector<HTMLElement>(`.ref-label[data-drag-branch="refs/heads/${name}"]`)!;
    act(() => useBranchDrag.setState({ drag: { from: 'refs/heads/a', over: 'refs/heads/b', x: 0, y: 0 } }));
    expect(chip('a').classList).toContain('is-drag-source');
    expect(chip('b').classList).toContain('is-drop-target');
    fireEvent.mouseEnter(chip('b'));
    const row = (name: string) => container.querySelector(`.ref-stack-row[data-drag-branch="refs/heads/${name}"]`)!;
    expect(row('b').classList).toContain('is-drop-target');
    expect(row('c').classList).not.toContain('is-drop-target');
    act(() => useBranchDrag.setState({ drag: { from: 'refs/heads/a', over: 'refs/heads/c', x: 0, y: 0 } }));
    expect(chip('b').classList).not.toContain('is-drop-target');
    expect(row('c').classList).toContain('is-drop-target');
    act(() => useBranchDrag.setState({ drag: null }));
    expect(container.querySelectorAll('.is-drop-target, .is-drag-source')).toHaveLength(0);
  });
});

describe("a tag chip's sources (the remotes' known tags)", () => {
  const on = (remote: string, state: TagRemoteState, commit?: string): TagRemoteLabel => ({ remote, host: null, hostKind: 'generic', state, ...(commit ? { commit } : {}) });
  const tag = (tagRemotes?: TagRemoteLabel[]): RefLabel => ({ row: 0, name: 'v1', local: null, tag: true, isHead: false, worktree: null, checkedOut: null, remotes: [], ...(tagRemotes && { tagRemotes }) });
  const icons = (c: HTMLElement) => [...c.querySelectorAll('.ref-labels > .ref-label > .ref-icon')];
  /** The icon's own tooltip (the chip's tag tooltip opens with it). */
  const tipOf = (icon: Element) => {
    fireEvent.mouseEnter(icon);
    const texts = screen.getAllByRole('tooltip').map((t) => t.textContent).filter((t) => !t?.startsWith('Lightweight tag'));
    fireEvent.mouseLeave(icon);
    return texts.join(' | ');
  };

  it('unknown (no remote listed yet): the tag icon alone, no source icon', () => {
    const { container } = render(<RefLabels labels={[tag()]} color={0} />);
    expect(screen.getByLabelText('tag')).toBeInTheDocument();
    expect(icons(container)).toHaveLength(0);
  });

  it('on a remote at this commit: its icon, `origin → v1 (Remote)`; one lacking it shows nothing', () => {
    const { container } = render(<RefLabels labels={[tag([on('fork', 'missing'), on('origin', 'same')])]} color={0} />);
    expect(icons(container).map((i) => i.querySelector('[aria-label]')!.getAttribute('aria-label'))).toEqual(['remote origin']);
    expect(tipOf(icons(container)[0])).toBe('origin → v1 (Remote)');
    expect(screen.queryByLabelText('local only')).toBeNull();
  });

  it('on no known remote: the laptop, `v1 (Local only)`', () => {
    const { container } = render(<RefLabels labels={[tag([on('origin', 'missing')])]} color={0} />);
    expect(icons(container)).toHaveLength(1);
    expect(screen.getByLabelText('local only')).toBeInTheDocument();
    expect(tipOf(icons(container)[0])).toBe('v1 (Local only)');
  });

  it("at another commit there: that remote's icon in orange, its tooltip naming the commit, and the laptop", () => {
    const { container } = render(<RefLabels labels={[tag([on('origin', 'other', 'b'.repeat(40))])]} color={0} />);
    const [laptop, other] = icons(container);
    expect(laptop.querySelector('[aria-label="local only"]')).not.toBeNull();
    expect(other).toHaveClass('ref-icon-other');
    expect(other.querySelector('[aria-label="remote origin"]')).not.toBeNull();
    expect(tipOf(other)).toBe("origin's v1 points at another commit (bbbbbb)");
  });

  it('the hover stack rows show them too, and the chip is measured with them', () => {
    const many = [tag([on('origin', 'same')]), { ...tag([on('origin', 'missing')]), name: 'v2' }];
    const { container } = render(<RefLabels labels={many} color={0} />);
    fireEvent.mouseEnter(container.querySelector('.ref-labels > .ref-label')!);
    const rows = [...container.querySelectorAll('.ref-stack > .ref-stack-row')];
    expect(rows.map((r) => [...r.querySelectorAll('.ref-icon [aria-label]')].map((i) => i.getAttribute('aria-label')))).toEqual([['remote origin'], ['local only']]);
    expect(chipWidth(tag([on('origin', 'same'), on('fork', 'other')]), '12px sans-serif')).toBeGreaterThan(chipWidth(tag(), '12px sans-serif'));
  });
});
