import { AtSign, Check, ChevronRight, CircleAlert, CircleDot, CircleX, GitCommitHorizontal, GitMerge, GitPullRequestDraft, MessageSquare, Pencil, Tag, Type, type LucideIcon } from 'lucide-react';
import { memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type FocusEvent, type ReactNode } from 'react';
import type { DiffPosition } from '../../api/gen/DiffPosition';
import type { ForgeDiscussion } from '../../api/gen/ForgeDiscussion';
import type { ForgeKind } from '../../api/gen/ForgeKind';
import type { ForgeMr } from '../../api/gen/ForgeMr';
import type { ForgeNote } from '../../api/gen/ForgeNote';
import type { ForgeReview } from '../../api/gen/ForgeReview';
import type { ForgeUser } from '../../api/gen/ForgeUser';
import { ForgeAvatar } from '../../avatars/Avatar';
import { EmojiText } from '../emoji';
import { useForge } from '../mrStore';
import { changeableThread, foldKey, notePermalink, setFold, useThreadFolds } from './noteActionsStore';
import { linkMenu, linkMenuAt, NoteActions, NoteEditor, ReactionPills, ResolveButton } from './NoteActions';
import { RelTime } from './RelTime';
import { signedAttachments } from '../../markdown/attachments';
import { Markdown } from '../../markdown/lazy';
import { MR_BODY_MAX_BYTES } from '../../markdown/limits';
import { whenIdle } from '../../markdown/idle';
import { PlainBody } from '../../markdown/PlainBody';
import { MdSuggestionApply, MdSuggestionBase, replacedLines, snippetBase } from '../../markdown/suggestion';
import { applyControl } from '../review/ApplySuggestionButton';
import { PendingMark } from '../../pending/PendingMark';
import { openInBrowser } from './MrHeader';
import { noteWhere } from './noteLine';
import { openNoteFile } from './openNote';
import { ThreadReply } from './ReplyBox';
import { commitRef, noteRuns, parseSystemNote, type NotePart, type SystemKind, type SystemNote } from './systemNote';
import { MdReference } from '../../markdown/MdReference';
import type { MarkdownContext } from '../../markdown/types';

type EventKind = SystemKind | 'review';

const KIND_ICONS: Record<EventKind, LucideIcon> = {
  commits: GitCommitHorizontal, edit: Pencil, title: Type, mention: AtSign, approved: Check, unapproved: CircleAlert, merged: GitMerge,
  closed: CircleX, reopened: CircleDot, draft: GitPullRequestDraft, label: Tag, other: CircleDot, review: MessageSquare,
};

function Node({ kind, icon }: { kind: string; icon?: LucideIcon }) {
  const Icon = icon ?? KIND_ICONS[kind as EventKind] ?? CircleDot;
  return <span className={`mr-node kind-${kind}`} aria-hidden><Icon size={12} /></span>;
}

/** A note's text, its references links as a comment's are (`MdReference`). */
function NoteText({ text, ctx, flavor }: { text: string; ctx: MarkdownContext; flavor: ForgeKind }) {
  const runs = useMemo(() => noteRuns(text, flavor), [text, flavor]);
  return <span>{runs.map((r, i) => (r.t === 'text' ? <EmojiText key={i} text={r.text} /> : <MdReference key={i} ctx={ctx} node={r.ref} />))}</span>;
}

/** A link whose text is a reference (`[!1204](…)`) goes where that reference does; any other opens the browser. */
function NoteLink({ text, url, ctx, flavor }: { text: string; url: string; ctx: MarkdownContext; flavor: ForgeKind }) {
  const runs = useMemo(() => noteRuns(text, flavor), [text, flavor]);
  const only = runs.length === 1 && runs[0]?.t === 'ref' ? runs[0].ref : null;
  if (only) return <MdReference ctx={ctx} node={only} />;
  return <button type="button" className="mr-link" onClick={() => openInBrowser(url)}>{text}</button>;
}

/** A system note's parts as React text and elements: nothing is ever parsed as HTML. */
function NoteParts({ parts, tabId, flavor }: { parts: NotePart[]; tabId: string; flavor: ForgeKind }) {
  const ctx = useMemo(() => ({ kind: 'forge', tabId }) as const, [tabId]);
  return (
    <>
      {parts.map((p, i) => {
        switch (p.t) {
          case 'text': return <NoteText key={i} text={p.text} ctx={ctx} flavor={flavor} />;
          case 'code': return <code key={i} className="mr-code"><EmojiText text={p.text} /></code>;
          case 'del': return <del key={i}>{p.text}</del>;
          case 'ins': return <ins key={i}>{p.text}</ins>;
          case 'link': return <NoteLink key={i} text={p.text} url={p.url} ctx={ctx} flavor={flavor} />;
          case 'commits': return (
            <ul key={i} className="mr-commits">
              {p.items.map((c, j) => {
                const ref = commitRef(c.sha);
                return <li key={j}>{c.sha && <span className="mr-sha">{ref ? <MdReference ctx={ctx} node={ref} /> : c.sha}</span>}<span>{c.subject}</span></li>;
              })}
              {p.more > 0 && <li className="mr-when">and {p.more} more commit{p.more === 1 ? '' : 's'}</li>}
            </ul>
          );
        }
      })}
    </>
  );
}

/** One forge-generated event on the timeline: the bold actor, what happened, a dim time. */
function SystemEvent({ n, kind, parts, tabId, flavor }: { n: { author: ForgeUser; createdAt: number }; kind: EventKind; parts: NotePart[]; tabId: string; flavor: ForgeKind }) {
  return (
    <div className="mr-ev mr-system" data-kind={kind}>
      <Node kind={kind} />
      <div className="mr-ev-line"><b className="mr-who">{n.author.name}</b> <NoteParts parts={parts} tabId={tabId} flavor={flavor} /><RelTime at={n.createdAt} /></div>
    </div>
  );
}

/** A thread's own system note ("changed this line in version 2 of the diff"), compact, among
 * the thread's comments: the forge's icon, the actor, what happened (its links open the browser),
 * a dim time. */
function ThreadEvent({ n, webUrl, tabId, flavor }: { n: ForgeNote; webUrl: string; tabId: string; flavor: ForgeKind }) {
  const p = parseOnce(n, webUrl);
  return (
    <div className="mr-thread-sys" data-kind={p.kind} data-note={n.id}>
      <Node kind={p.kind} />
      <div className="mr-ev-line"><b className="mr-who">{n.author.name}</b> <NoteParts parts={p.parts} tabId={tabId} flavor={flavor} /><RelTime at={n.createdAt} /></div>
    </div>
  );
}

/** Bodies rendered in the first paint; the rest follow, a few per idle callback, so opening a
 * long MR/PR isn't one long task. */
export const FIRST_BODIES = 20;
const BODIES_PER_IDLE = 5;

/** A comment, memoized on its data: a poll that changes nothing re-renders none. `deferred`: its
 * plain text holds the place until the timeline's idle rendering reaches it. The thread's first
 * comment has its author's avatar on the timeline, or in its header off the timeline (`avatar`: a
 * card at its line in the diff), and its Resolve, for a resolvable thread; a
 * reply has a small one in its header. Its actions (react, ⋮) sit at the header's right end. */
const Note = memo(function Note({ tabId, kind, mr, d, n, first, deferred, where, lead, avatar = false }: { tabId: string; kind: ForgeKind; mr: ForgeMr; d: ForgeDiscussion; n: ForgeNote; first: boolean; deferred: boolean; where?: ReactNode; lead?: ReactNode; avatar?: boolean }) {
  const text = useMemo(() => signedAttachments(n.body, n.bodyHtml ?? null), [n.body, n.bodyHtml]);
  const context = useMemo(() => ({ kind: 'forge', tabId }) as const, [tabId]);
  const me = useForge((s) => s.byTab[tabId]?.me ?? null);
  const [editing, setEditing] = useState(false);
  const link = notePermalink(kind, mr, n);
  const reactable = changeableThread(kind, d);
  // What a suggestion in it replaces: the lines its card in the diff knows (the diff's), else the
  // thread's snippet's.
  const outer = useContext(MdSuggestionBase);
  const base = useMemo(() => outer ?? snippetBase(kind, d.notes.find((x) => x.position)?.position), [outer, kind, d]);
  // Where its suggestion's Apply writes: the tab's working copy, against this MR.
  const position = d.notes.find((x) => x.position)?.position ?? null;
  const apply = useMemo(() => applyControl({ tabId, kind, mr, position }), [tabId, kind, mr, position]);
  return (
    <div className={`mr-note${first ? '' : ' mr-reply-note'}`} data-note={n.id}>
      <div className="mr-note-head">
        {lead}
        {(!first || avatar) && <ForgeAvatar user={n.author} size={18} />}
        <b>{n.author.name}</b>
        <RelTime at={n.createdAt} onContextMenu={link ? (e) => linkMenu(e, link) : undefined} onOpenMenu={link ? (el) => linkMenuAt(el, link) : undefined} />
        <span className="mr-spacer" />
        <NoteActions tabId={tabId} kind={kind} number={mr.number} d={d} n={n} link={link} mine={me !== null && n.author.username === me} reactable={reactable} onEdit={() => setEditing(true)} />
        {first && d.resolvable && <ResolveButton tabId={tabId} number={mr.number} d={d} />}
      </div>
      {where}
      <MdSuggestionBase value={base}>
        {editing
          ? <NoteEditor tabId={tabId} kind={kind} number={mr.number} d={d} n={n} onDone={() => setEditing(false)} />
          : (
            // --- rendered Markdown (every comment) ---
            <div className="mr-note-body">
              <MdSuggestionApply value={apply}>
                {deferred ? <PlainBody text={text} className="md" /> : <Markdown text={text} flavor={kind} context={context} maxBytes={MR_BODY_MAX_BYTES} />}
              </MdSuggestionApply>
            </div>
          )}
      </MdSuggestionBase>
      <ReactionPills tabId={tabId} kind={kind} number={mr.number} d={d} n={n} />
    </div>
  );
});

/** A thread's replies: unfolded, just "Collapse replies"; folded, a toggle with the repliers'
 * avatars (up to 3), how many, and who replied last, when. */
function RepliesRow({ replies, open, toggle }: { replies: ForgeNote[]; open: boolean; toggle: () => void }) {
  const people = [...new Map(replies.map((n) => [n.author.username, n.author])).values()].slice(0, 3);
  const last = replies[replies.length - 1]!;
  return (
    <div className="mr-replies-row" onClick={toggle}>
      <button type="button" className="mr-replies-toggle" aria-expanded={open} aria-label={open ? 'Collapse replies' : `${replies.length} ${replies.length === 1 ? 'reply' : 'replies'}`} onClick={(e) => { e.stopPropagation(); toggle(); }}>
        <ChevronRight size={14} className="mr-replies-chevron" aria-hidden />
        {open
          ? <span aria-hidden>Collapse replies</span>
          : (
            <>
              <span className="mr-replies-faces" aria-hidden>{people.map((u) => <ForgeAvatar key={u.username} user={u} size={18} />)}</span>
              <span className="mr-replies-count" aria-hidden>{replies.length} {replies.length === 1 ? 'reply' : 'replies'}</span>
            </>
          )}
      </button>
      {!open && <span className="mr-replies-last">Last reply by {last.author.name}<RelTime at={last.createdAt} /></span>}
    </div>
  );
}

/** Whether the note's first suggestion shows the lines it replaces from the snippet (as a diff):
 * then the snippet itself would show the same lines twice, so the thread leaves it out. */
export function suggestsOver(kind: ForgeKind, body: string, pos: DiffPosition): boolean {
  const lang = /^```(suggestion(?::-\d+\+\d+)?)\s*$/m.exec(body)?.[1];
  return lang !== undefined && replacedLines(lang, snippetBase(kind, pos)) !== null;
}

/** One discussion as a card: the diff note's `file:line` (which opens the file) and snippet, its
 * first comment, its replies (a resolved thread's folded by default; the user's choice kept for
 * the session), and Reply at the bottom while unfolded. `rendered`: how many of its comment bodies
 * render yet (the timeline's count, clamped to this thread's, so the memo holds while the others
 * render in). `showWhere` (default true): its
 * `file:line` and snippet; a card at its line in the diff (review mode) leaves them out.
 * `rollResolved` (the timeline's): a resolved thread rolls up whole, as GitLab's, to who started
 * it where, who resolved it when, and its replies' row; its chevron (or a click on the header)
 * unrolls it all, and rolls it back up (one fold state per thread, as the replies'). */
export const Discussion = memo(function Discussion({ tabId, kind, mr, d, rendered = Infinity, showWhere = true, rollResolved = false }: {
  tabId: string; kind: ForgeKind; mr: ForgeMr; d: ForgeDiscussion; rendered?: number; showWhere?: boolean; rollResolved?: boolean;
}) {
  const key = foldKey(tabId, mr.number, d.id);
  const chosen = useThreadFolds((s) => s.open[key]);
  const rolls = rollResolved && d.resolved;
  const rolled = rolls && !(chosen ?? false);
  // Rolled up or out under the keyboard (its chevron, or Resolve pressed): the keyboard goes to
  // the chevron, which is a new one.
  const card = useRef<HTMLElement>(null);
  const hadFocus = useRef(false);
  useLayoutEffect(() => {
    if (rolls && hadFocus.current && (document.activeElement === document.body || document.activeElement === null)) card.current?.querySelector<HTMLElement>('.mr-roll')?.focus();
  }, [rolled]); // eslint-disable-line react-hooks/exhaustive-deps
  const notes = d.notes.filter((n) => !n.system);
  if (notes.length === 0) return null;
  const replies = notes.slice(1);
  // After the first comment: the replies and the thread's own system notes, in the forge's order.
  const rest = d.notes.filter((n) => n !== notes[0]);
  const open = replies.length === 0 || (rolls ? !rolled : (chosen ?? !d.resolved));
  const pos = d.notes.find((n) => n.position)?.position ?? null;
  const focusIn = { onFocus: () => { hadFocus.current = true; }, onBlur: (e: FocusEvent<HTMLElement>) => { if (!(e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget))) hadFocus.current = false; } };
  const label = `Thread by ${notes[0]!.author.name}`;
  const roll = (unroll: boolean) => (
    <button type="button" className="icon-button mr-note-btn mr-roll" aria-expanded={!unroll} aria-label={unroll ? 'Show the resolved thread' : 'Roll up the resolved thread'} onClick={(e) => { e.stopPropagation(); setFold(key, unroll); }}>
      <ChevronRight size={14} className="mr-roll-chevron" aria-hidden />
    </button>
  );
  if (rolled) {
    const first = notes[0]!;
    return (
      <article ref={card} className="mr-discussion" aria-label={label} data-resolved data-rolled {...focusIn}>
        <div className="mr-note mr-rolled" onClick={() => setFold(key, true)}>
          <div className="mr-note-head">
            {roll(true)}
            <span className="mr-rolled-line">
              <b>{first.author.name}</b> started a thread{showWhere && pos && <> on <button type="button" className="mr-link mr-where" onClick={(e) => { e.stopPropagation(); void openNoteFile(tabId, kind, mr, pos); }}>{noteWhere(pos)}</button></>}
              <RelTime at={first.createdAt} />
            </span>
          </div>
          <div className="mr-rolled-resolved">
            Resolved{d.resolvedAt !== undefined && <> <RelTime at={d.resolvedAt} /></>}{d.resolvedBy && <> by <span className="mr-author">{d.resolvedBy}</span></>}
          </div>
        </div>
        {replies.length > 0 && <RepliesRow replies={replies} open={false} toggle={() => setFold(key, true)} />}
      </article>
    );
  }
  return (
    <article ref={card} className="mr-discussion" aria-label={label} data-resolved={d.resolved || undefined} {...focusIn}>
      <Note tabId={tabId} kind={kind} mr={mr} d={d} n={notes[0]!} first avatar={!showWhere} deferred={rendered <= 0} lead={rolls ? roll(false) : undefined} where={
        showWhere && pos ? (
                <div className="mr-pos">
                  <button type="button" className="mr-link mr-where" onClick={() => void openNoteFile(tabId, kind, mr, pos)}>{noteWhere(pos)}</button>
                  {pos.snippet && !suggestsOver(kind, notes[0]!.body, pos) && <pre className="mr-snippet">{pos.snippet}</pre>}
                </div>
              ) : undefined
      } />
      {replies.length > 0 && <RepliesRow replies={replies} open={open} toggle={() => setFold(key, !open)} />}
      {open && rest.map((n) => (n.system
        ? <ThreadEvent key={n.id} n={n} webUrl={mr.webUrl} tabId={tabId} flavor={kind} />
        : <Note key={n.id} tabId={tabId} kind={kind} mr={mr} d={d} n={n} first={false} deferred={replies.indexOf(n) + 1 >= rendered} />))}
      {/* --- reply in this thread --- */}
      {open && <ThreadReply tabId={tabId} kind={kind} number={mr.number} d={d} />}
    </article>
  );
});

const bodiesOf = (d: ForgeDiscussion) => d.notes.reduce((c, n) => c + (n.system ? 0 : 1), 0);

type Entry =
  | { at: number; key: string; t: 'system'; note: ForgeNote }
  | { at: number; key: string; t: 'thread'; d: ForgeDiscussion }
  | { at: number; key: string; t: 'review'; r: ForgeReview };

const REVIEW_WORDS: Record<string, { kind: EventKind; text: string }> = {
  approved: { kind: 'approved', text: 'approved these changes' },
  changesRequested: { kind: 'unapproved', text: 'requested changes' },
  commented: { kind: 'review', text: 'reviewed' },
};

/** The timeline's entries by time; a thread sits at its first note's time. GitHub's and Forgejo's
 * reviews are events too (neither has system notes). */
export function entriesOf(discussions: ForgeDiscussion[], reviews: ForgeReview[]): Entry[] {
  const out: Entry[] = [];
  for (const d of discussions) {
    if (d.notes.length > 0 && d.notes.every((n) => n.system)) d.notes.forEach((n) => out.push({ at: n.createdAt, key: `s${d.id}-${n.id}`, t: 'system', note: n }));
    // A thread's own system notes ("changed this line…") show inside it, not on the timeline.
    else if (d.notes.some((n) => !n.system)) out.push({ at: d.notes.find((n) => !n.system)!.createdAt, key: `d${d.id}`, t: 'thread', d });
  }
  for (const r of reviews) if (r.submittedAt !== null && REVIEW_WORDS[r.state]) out.push({ at: r.submittedAt, key: `r${r.user.username}-${r.submittedAt}-${r.state}`, t: 'review', r });
  return out.map((e, i) => [e, i] as const).sort(([a, i], [b, j]) => a.at - b.at || i - j).map(([e]) => e);
}

/** A note's parse, kept per note: a poll re-renders the timeline, the parse is not redone. */
const parsed = new WeakMap<ForgeNote, { url: string; body: string; note: SystemNote }>();
function parseOnce(n: ForgeNote, url: string): SystemNote {
  const hit = parsed.get(n);
  if (hit && hit.url === url && hit.body === n.body) return hit.note;
  const note = parseSystemNote(n.body, url);
  parsed.set(n, { url, body: n.body, note });
  return note;
}

type Tab = 'activity' | 'comments' | 'diff';

/** The activity area: tabs Activity / Comments / Diff notes over a vertical timeline
 * of forge events and comment-thread cards. */
export function Thread({ tabId, kind, mr, discussions, reviews = [] }: { tabId: string; kind: ForgeKind; mr: ForgeMr; discussions: ForgeDiscussion[] | null; reviews?: ForgeReview[] }) {
  const [tab, setTab] = useState<Tab>('activity');
  const entries = useMemo(() => entriesOf(discussions ?? [], kind === 'gitlab' ? [] : reviews), [discussions, reviews, kind]);
  const loading = discussions === null;
  const threads = entries.filter((e): e is Extract<Entry, { t: 'thread' }> => e.t === 'thread');
  const diffs = threads.filter((e) => e.d.notes.some((n) => n.position));
  const shown = tab === 'activity' ? entries : tab === 'comments' ? threads : diffs;
  const tabs: Array<[Tab, string, number | null]> = [['activity', 'Activity', null], ['comments', 'Comments', threads.length], ['diff', 'Diff notes', diffs.length]];
  // How many comment bodies render as Markdown yet: the first FIRST_BODIES, then more per idle callback.
  const bodies = shown.reduce((c, e) => c + (e.t === 'thread' ? bodiesOf(e.d) : 0), 0);
  const [rendered, setRendered] = useState(FIRST_BODIES);
  useEffect(() => {
    if (rendered >= bodies) return;
    return whenIdle(() => setRendered((r) => r + BODIES_PER_IDLE));
  }, [rendered, bodies]);
  let body = 0;
  return (
    <section className="mr-activity" aria-label="Activity">
      <div className="mr-tabs" role="tablist" aria-label="Activity views">
        {tabs.map(([id, label, count]) => (
          <button key={id} type="button" role="tab" aria-selected={tab === id} className={`mr-tab${tab === id ? ' on' : ''}`} onClick={() => setTab(id)}>
            {label}{count !== null && <span className="mr-count">{count}</span>}
          </button>
        ))}
      </div>
      <div className="mr-timeline" role="tabpanel">
        {loading && <p className="mr-dim mr-loading"><PendingMark action="fetch" size={14} label="Loading the discussion" /></p>}
        {!loading && shown.length === 0 && <p className="mr-dim">{tab === 'activity' ? 'No comments yet' : tab === 'comments' ? 'No comments yet' : 'No diff notes'}</p>}
        {shown.map((e) => {
          if (e.t === 'system') {
            const p = parseOnce(e.note, mr.webUrl);
            return <SystemEvent key={e.key} n={e.note} kind={p.kind} parts={p.parts} tabId={tabId} flavor={kind} />;
          }
          if (e.t === 'review') {
            const w = REVIEW_WORDS[e.r.state]!;
            return <SystemEvent key={e.key} n={{ author: e.r.user, createdAt: e.at }} kind={w.kind} parts={[{ t: 'text', text: w.text }]} tabId={tabId} flavor={kind} />;
          }
          const firstBody = body;
          body += bodiesOf(e.d);
          const author = e.d.notes.find((n) => !n.system)!.author;
          return (
            <div key={e.key} className="mr-ev mr-thread-ev" data-diff={e.d.notes.some((n) => n.position) || undefined}>
              {/* The thread's first comment's author, on the timeline. */}
              <span className="mr-node mr-node-avatar" aria-hidden><ForgeAvatar user={author} size={22} /></span>
              <Discussion tabId={tabId} kind={kind} mr={mr} d={e.d} rendered={Math.max(0, Math.min(body, rendered) - firstBody)} rollResolved />
            </div>
          );
        })}
      </div>
    </section>
  );
}
