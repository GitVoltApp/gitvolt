import { useMemo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import type { ForgeMr } from '../../api/gen/ForgeMr';
import { useRuntime } from '../../app/runtime';
import { writeCtx } from '../../write/ctx';
import { mainWorktreeOf } from '../../worktrees/active';
import { worktreeDisplay } from '../../worktrees/paths';
import { HoverTooltip } from '../../ui/HoverTooltip';
import { EmojiText } from '../emoji';
import { mrRef } from '../labels';
import { MrRowMarks, MrStateIcon } from '../MrIcons';
import { afterMerge, MR_STATE_WORDS } from './chain';
import { openMrView } from './deps';
import { inProgressOf, stackEnvOf } from './env';
import { afterMergeBlocked, afterMergeLabel, retargetAndRebase } from './retarget';
import { useMrChain, useStackInputs } from './StackLine';
import './stack.css';

/**
 * The MR/PR view's Stack section: the chain bottom to top as the sidebar draws an MR/PR (its state's
 * icon, the word in its tooltip, its reference and title, its pipeline and auto-merge marks), a line
 * joining the icons; this one the selected row, the others buttons opening their own view. After the
 * bottom merged, its footer: the one-click retarget and rebase (its Rebase stack confirm arms this
 * button in place).
 */
export function StackPanel({ tabId, mr }: { tabId: string; mr: ForgeMr }) {
  const { chain, target } = useMrChain(tabId, mr);
  const { sb, graph, repo } = useRuntime(useShallow((s) => ({ sb: s.tabs[tabId]?.sidebar, graph: s.tabs[tabId]?.graph, repo: s.tabs[tabId]?.repo })));
  const inputs = useStackInputs(tabId);
  const headBranch = graph?.head.branch?.replace(/^refs\/heads\//, '') ?? null;
  const a = useMemo(
    () => {
      const env = stackEnvOf(tabId);
      return env ? afterMerge(mr.sourceBranch, env) : null;
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [tabId, mr, ...inputs],
  );
  // After a forge retarget (native GitLab, GitHub) the merged one is no longer below: the after-merge part still shows.
  if (!target || (!chain && !a)) return null;
  const kind = target.kind;
  // The same worktree naming the menu env uses (worktreeDisplay against the main worktree).
  const main = mainWorktreeOf(tabId) ?? repo?.path ?? '';
  const blocked = a && sb ? afterMergeBlocked(a, { headBranch, inProgress: inProgressOf(tabId), locals: sb.locals, worktreeShown: (p) => worktreeDisplay(main, p) }) : undefined;
  return (
    <section className="mr-stack" aria-label="Stack">
      <h3 className="mr-stack-head">Stack</h3>
      {chain && <ol className="mr-stack-list">
        {chain.mrs.map((m, i) => {
          const row = (
            <>
              <HoverTooltip content={MR_STATE_WORDS[m.state]}>
                <span className="mr-stack-state" role="img" aria-label={MR_STATE_WORDS[m.state]}><MrStateIcon state={m.state} size={13} /></span>
              </HoverTooltip>
              <span className="mr-stack-name">{mrRef(kind, m.number)} <EmojiText text={m.title} /></span>
              <MrRowMarks kind={kind} mr={m} />
            </>
          );
          return (
            <li key={m.number} aria-current={i === chain.index ? 'true' : undefined}>
              {i === chain.index
                ? <div className="mr-stack-row">{row}</div>
                : <button type="button" className="mr-stack-row" onClick={() => openMrView(tabId, m.number)}>{row}</button>}
            </li>
          );
        })}
      </ol>}
      {a && (
        <div className="mr-stack-after">
          <button type="button" className="mr-button" disabled={!!blocked} onClick={() => { const ctx = writeCtx(tabId); if (ctx) void retargetAndRebase(ctx, a, target); }}>{afterMergeLabel(a, kind)}</button>
          {blocked && <span className="mr-stack-caption">{blocked}</span>}
        </div>
      )}
    </section>
  );
}
