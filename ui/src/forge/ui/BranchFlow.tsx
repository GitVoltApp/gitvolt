import { ArrowRight, ChevronDown, ChevronUp, GitCompareArrows, LoaderCircle, TriangleAlert } from 'lucide-react';
import { useId, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { HoverTooltip } from '../../ui/HoverTooltip';
import type { ForgeKind } from '../../api/gen/ForgeKind';
import { mrLongNoun } from '../labels';
import type { CommitJump } from './commitJump';
import type { RangeState } from './rangeStats';
import './forgeUi.css';

export interface FlowEnd {
  /** The branch's name, in mono with an ellipsis; the tooltip says it whole. */
  branch: string;
  /** Under the branch: the remote (Create's quiet dropdown) or the project (plain text). */
  sub: ReactNode;
  /** The branch is a button (Create's target branch picker), named by this. */
  pick?: { label: string; onPick(anchor: DOMRect): void };
}

/**
 * Where an MR/PR goes (the Create flyout, the MR/PR view): From → Into side by side, a footer
 * with what it brings (commits, files, +/−) and its expandable commit list, and an optional
 * status strip at the bottom (Create's "isn't on origin yet" with Push). The footer keeps its
 * height while the counts load.
 */
export function BranchFlow({ from, into, stats, count = null, none, recheck, strip, jump, compare }: {
  from: FlowEnd;
  into: FlowEnd;
  stats: RangeState;
  /** The commit rows select their commit in the graph (`useCommitJump`). */
  jump?: CommitJump;
  /** The commit count when the graph can't list them (Create's first-commit count). */
  count?: number | null;
  /** The footer when the repository lacks the commits. */
  none?: ReactNode;
  /** Makes the `none` footer a button that asks again (the commits may have been fetched since). */
  recheck?: () => Promise<RangeState>;
  strip?: ReactNode;
  /** The MR view's "Compare and review", the bar's right part (`busy`: fetching its head). */
  compare?: { run(): void; busy: boolean; kind: ForgeKind };
}) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  const bar = useRef<HTMLDivElement>(null);
  const fit = useFlowFit(bar, !!compare);
  const [checking, setChecking] = useState(false);
  const [missed, setMissed] = useState(false);
  const ask = () => {
    if (checking || !recheck) return;
    setChecking(true);
    void recheck().then((s) => setMissed(s.status === 'none')).finally(() => setChecking(false));
  };
  const ready = stats.status === 'ready' ? stats.stats : null;
  const commits = ready?.commits ?? null;
  const shownCount = commits?.length ?? count;
  // Past the read's bound, the count says so: "1000+ commits".
  const countText = shownCount === null ? '' : `${shownCount}${ready?.more ? '+' : ''}`;
  const counts = (
    <>
      {stats.status === 'loading' && <span className="flow-wait">Counting…</span>}
      {stats.status === 'none' && (count !== null
        ? <span><b>{count}</b> {count === 1 ? 'commit' : 'commits'}</span>
        : recheck
          ? (
            <HoverTooltip content={missed ? 'Still not in this repository. Fetching the source branch brings them in.' : 'Check again'}>
              <button type="button" className="flow-wait flow-recheck" aria-busy={checking} onClick={ask}>
                <span>{none ?? "The commits aren't in this repository yet"}</span>
                <span className="flow-recheck-spin" aria-hidden>{checking && <LoaderCircle className="spin" size={12} />}</span>
              </button>
            </HoverTooltip>
          )
          : <span className="flow-wait">{none ?? "The commits aren't in this repository yet"}</span>)}
      {ready && (
        <>
          {shownCount !== null && <span><b>{countText}</b> {shownCount === 1 && !ready.more ? 'commit' : 'commits'}</span>}
          <span className={fit.files ? 'flow-files' : 'flow-files flow-gone'}><b>{ready.files}</b> {ready.files === 1 ? 'file' : 'files'}</span>
          <span className="flow-add">+{ready.added}</span>
          <span className="flow-del">−{ready.deleted}</span>
        </>
      )}
    </>
  );
  return (
    <section className="flow" aria-label="Branches">
      <div className="flow-row">
        <End caption="From" end={from} />
        <span className="flow-arrow" aria-hidden><ArrowRight size={16} /></span>
        <End caption="Into" end={into} />
      </div>
      {/* With commits to list, the bar's left part is the toggle; in the MR view, Compare and review is the other half. */}
      <div className={compare ? (fit.labelled ? 'flow-bar split' : 'flow-bar split tight') : 'flow-bar'} ref={bar}>
        {ready && commits && commits.length > 0 ? (
          <button type="button" className="flow-meta flow-toggle" aria-expanded={open} aria-controls={listId} onClick={() => setOpen((o) => !o)}>
            {counts}
            <span className="flow-more"><span className="flow-more-text" data-other={open ? 'Show commits' : 'Hide commits'}><span>{open ? 'Hide commits' : 'Show commits'}</span></span> {open ? <ChevronUp size={12} aria-hidden /> : <ChevronDown size={12} aria-hidden />}</span>
          </button>
        ) : (
          <div className="flow-meta">{counts}</div>
        )}
        {compare && (
          <>
            <span className="flow-divider" aria-hidden />
            <HoverTooltip content={compareTip(compare.kind)}>
              <button type="button" className="flow-compare" aria-label={COMPARE} aria-busy={compare.busy} onClick={() => { if (!compare.busy) compare.run(); }}>
                {compare.busy ? <LoaderCircle className="spin" size={14} aria-hidden /> : <GitCompareArrows size={14} aria-hidden />}
                <span className={fit.labelled ? 'flow-compare-label' : 'flow-compare-label flow-gone'}>{COMPARE}</span>
              </button>
            </HoverTooltip>
          </>
        )}
      </div>
      {open && commits && (
        <ol className="flow-commits" id={listId} aria-label="Commits">
          {commits.map((c) => <li key={c.sha}><CommitRow sha={c.sha} summary={c.summary} jump={jump} /></li>)}
          {ready?.more && <li className="flow-commits-more">Only the newest {commits.length} are listed</li>}
        </ol>
      )}
      {strip}
    </section>
  );
}

const COMPARE = 'Compare and review';
export const compareTip = (kind: ForgeKind) => `Open the ${mrLongNoun(kind)}'s changes in the diff view, where you can add inline comments on any line and send them together as a review`;

/** Compare and review's segment alone: its 14px icon between 10px paddings (`button.flow-compare`). */
const ICON_SEGMENT = 34;

/**
 * What the MR view's bar shows at `bar` px (native: `flow_fit`): the left part's whole content (`left`, the toggle
 * with its counts and "Show commits") always; Compare and review labelled when its label (`label`, with its gap)
 * fits beside it, else its icon alone; and only when even that doesn't fit, the counts without their files.
 */
export function flowFit(bar: number, left: number, label: number): { labelled: boolean; files: boolean } {
  const icon = left + 1 + ICON_SEGMENT;
  return { labelled: bar >= icon + label, files: bar >= icon };
}

/** An element's content laid out on one line: its padding, its children's whole widths (a `.flow-gone` one's
 * included, measured out of the flow) and the gaps between them. */
function natural(el: HTMLElement): number {
  const css = getComputedStyle(el);
  const kids = [...el.children] as HTMLElement[];
  const px = (v: string) => parseFloat(v) || 0;
  return px(css.paddingLeft) + px(css.paddingRight) + kids.reduce((w, k) => w + k.scrollWidth, 0) + px(css.columnGap) * Math.max(0, kids.length - 1);
}

/** `flowFit` for the bar, measured whenever it renders or resizes; everything shows until it's laid out. */
function useFlowFit(bar: RefObject<HTMLDivElement | null>, split: boolean) {
  const [fit, setFit] = useState({ labelled: true, files: true });
  const measure = useRef(() => {});
  useLayoutEffect(() => {
    measure.current = () => {
      const el = bar.current;
      const left = el?.firstElementChild as HTMLElement | null;
      if (!el || !left || !el.clientWidth) return;
      const label = el.querySelector<HTMLElement>('.flow-compare-label');
      const next = flowFit(el.clientWidth, natural(left), label ? label.scrollWidth + (parseFloat(getComputedStyle(label.parentElement!).columnGap) || 0) : 0);
      setFit((f) => (f.labelled === next.labelled && f.files === next.files ? f : next));
    };
    if (split) measure.current();
  });
  useLayoutEffect(() => {
    const el = bar.current;
    if (!split || !el || typeof ResizeObserver !== 'function') return;
    const ro = new ResizeObserver(() => measure.current());
    ro.observe(el);
    return () => ro.disconnect();
  }, [bar, split]);
  return split ? fit : { labelled: true, files: true };
}

/** A commit of the list: with `jump`, a button that selects it in the graph, what hides it there
 * unfolded first (the list may come from the repository when the graph doesn't show the branch). */
function CommitRow({ sha, summary, jump }: { sha: string; summary: string; jump?: CommitJump }) {
  const body = <><code>{sha.slice(0, 7)}</code><span className="flow-commit-msg">{summary}</span></>;
  if (!jump) return <span className="flow-commit">{body}</span>;
  return (
    <HoverTooltip content={`Show ${sha.slice(0, 7)} in the graph`}>
      <button type="button" className="flow-commit" onClick={() => jump.open(sha)}>{body}</button>
    </HoverTooltip>
  );
}

function End({ caption, end }: { caption: string; end: FlowEnd }) {
  const name = end.pick
    ? (
      <button type="button" className="flow-branch flow-pick" aria-label={end.pick.label} onClick={(e) => end.pick!.onPick(e.currentTarget.getBoundingClientRect())}>
        <span className="flow-name">{end.branch}</span><ChevronDown size={12} aria-hidden />
      </button>
    )
    : <span className="flow-branch"><span className="flow-name">{end.branch}</span></span>;
  return (
    <div className="flow-end">
      <span className="flow-cap">{caption}</span>
      <HoverTooltip content={end.branch}>{name}</HoverTooltip>
      <span className="flow-sub">{end.sub}</span>
    </div>
  );
}

/** BranchFlow's orange strip: a message and an optional action (Push). */
export function FlowStrip({ children, action, tone = 'warn' }: { children: ReactNode; action?: ReactNode; tone?: 'warn' | 'bad' }) {
  return (
    <div className="flow-strip" data-tone={tone} role="status">
      <TriangleAlert size={14} aria-hidden className="flow-strip-icon" />
      <span className="flow-strip-msg">{children}</span>
      {action}
    </div>
  );
}
