import { createContext, useContext } from 'react';
import { useStore } from 'zustand';
import { createStore } from 'zustand/vanilla';
import { errorMessage } from '../api/client';
import type { CommitDetailsPayload } from '../api/gen/CommitDetailsPayload';
import type { DiffSpec } from '../api/gen/DiffSpec';
import type { FileListPayload } from '../api/gen/FileListPayload';
import type { GraphPayload } from '../api/gen/GraphPayload';
import { keepEditorPlace } from '../diff/editorRelease';
import { reuseUnchanged } from '../graph/reuse';
import { worthPrefetching } from '../files/prefetch';
import { perf } from '../perf';
import { contentKey, filesKey, isMutableKey, type RepoServices } from './services';
import { wipKey } from './wipLists';
import { contentsRequest, sameFile, targetFor } from './diffTargets';
import { openWip, panelFor, sectionSpecs, sourceFor, type Source } from './panelContent';
import { anchorOf, commitAfterWip, hiddenOf, inGraphOrder, pickedRows, rowOf, spanOf, spotId } from './selection';
import type { DiffTarget, FileOrder, FocusZone, HiddenPick, Loadable, Picks, RepoViewState, RepoViewStore, Selection, SelectMods, Spot } from './storeTypes';

export type { DiffTarget, FileOrder, FileSection, FocusZone, Loadable, PanelContent, Picks, RepoViewState, RepoViewStore, Selection, SelectionSnapshot, SelectMods, StickyHistory } from './storeTypes';
export { contentsRequest, fileViewTarget, sameFile, targetFor, worktreeViewTarget } from './diffTargets';
export { inCommitSelection, openWipIndex, openWorktree, selectedCommits, selectedIndex, type CommitRef } from './selection';

/** What a file opened while a tab is sticky does (`history/feature.ts` registers it): it runs
 * after `openFile` has made `target` the tab's open file. */
type StickyOpener = (store: RepoViewStore, target: DiffTarget) => void;
let stickyOpener: StickyOpener | null = null;

/** Registers what `openFile` does while the tab's `stickyHistory` is set; returns its removal. */
export function registerStickyOpener(fn: StickyOpener): () => void {
  stickyOpener = fn;
  return () => { if (stickyOpener === fn) stickyOpener = null; };
}

const backendOrder: FileOrder = (files, spec) => files.map((f) => targetFor(f, spec));

const NO_PICKS: Picks = { rows: [], anchor: null, cursor: null };
const NO_HIDDEN: ReadonlyMap<string, HiddenPick> = new Map();
const IDLE = { status: 'idle' } as const;
const indexGraph = (g: GraphPayload) => new Map(g.rows.map((r, i) => [r.id, i] as const));

export function createRepoViewStore(repo: number, repoPath: string, graph: GraphPayload, services: RepoServices): RepoViewStore {
  // Bumped on every selection change; results for an older selection are dropped.
  let seq = 0;
  // Bumped by every section load: a superseded one (an older refresh) is dropped too.
  let sectionsSeq = 0;
  let leaveGuard: ((go: () => void) => boolean) | null = null;
  const guarded = <A extends unknown[]>(fn: (...a: A) => void, skip?: (...a: A) => boolean) => (...a: A): void => {
    if (!skip?.(...a) && leaveGuard?.(() => fn(...a))) return;
    fn(...a);
  };

  return createStore<RepoViewState>((rawSet, get, storeApi) => {
    /** Every update also settles what the panel shows (`panelFor`), in the same update. */
    const set = (patch: Partial<RepoViewState> | ((s: RepoViewState) => Partial<RepoViewState>)) =>
      rawSet((st) => {
        const p = typeof patch === 'function' ? patch(st) : patch;
        return { ...p, ...panelFor({ ...st, ...p }) };
      });

    /** `quiet`: no `loading` state first (a refresh keeps what's shown until its result). */
    function load<T>(source: Source<T>, key: string, apply: (l: Loadable<T>) => void, mySeq: number, quiet = false) {
      const hit = source.peek(key);
      if (hit !== undefined) {
        apply({ status: 'ready', data: hit });
        return;
      }
      if (!quiet) apply({ status: 'loading' });
      source.get(key).then(
        (data) => { if (mySeq === seq) apply({ status: 'ready', data }); },
        (e: unknown) => { if (mySeq === seq) apply({ status: 'error', message: errorMessage(e) }); },
      );
    }

    /** Loads the selection's file lists; `refresh` (the selected WIP's lists changed)
     * keeps the lists shown until the new ones arrive. */
    function loadSections(specs: { title: string | null; spec: DiffSpec }[], mySeq: number, refresh = false) {
      const myLoad = ++sectionsSeq;
      if (!refresh) set({ sections: specs.map((s) => ({ ...s, list: { status: 'loading' } })) });
      specs.forEach((s, i) => load(sourceFor(services, s.spec), filesKey(s.spec), (list) => {
        if (mySeq === seq && myLoad === sectionsSeq) set((st) => ({ sections: st.sections.map((sec, j) => (j === i ? { ...sec, list } : sec)) }));
      }, mySeq, refresh));
    }

    // A watched worktree's WIP lists changed: the open worktree's load again ahead, and
    // the panel refreshes if it's that WIP row's.
    services.wip.subscribe((worktrees) => {
      services.wip.prefetch(openWip(get().graph, repoPath).filter((w) => worktrees.has(w)));
      const { selection } = get();
      if (selection.kind === 'wip' && worktrees.has(selection.worktree)) loadSections(sectionSpecs(selection, 0), seq, true);
    });

    function loadCommit(id: string, mySeq: number) {
      load(services.details, id, (details) => set({ details }), mySeq);
      load(services.messages, id, (message) => set({ message }), mySeq);
    }

    /** Leaves every selection: late results for the old one are dropped. */
    function clearSelection(extra: Partial<RepoViewState> = {}) {
      ++seq;
      set({ selection: { kind: 'none' }, picks: NO_PICKS, details: IDLE, message: IDLE, sections: [], diff: null, ...extra });
    }

    function requestFocus(zone: FocusZone, extra: Partial<RepoViewState> = {}) {
      set((st) => ({ ...extra, focus: zone, focusRequest: st.focusRequest + 1 }));
    }

    /** `extra` goes in the same update: a refresh's new graph (whose row `index` is), an open file kept. */
    function selectCommit(index: number, extra: Partial<RepoViewState> = {}) {
      const rows = (extra.graph ?? get().graph).rows;
      const row = rows[index];
      showCommit(index, row.id, extra);
      // The neighbours' details, file lists and messages: Up/Down then swaps the panel at once.
      // Two away for the details, signatures and avatars (cheap); one for the rest.
      const commitsAt = (offsets: number[]) => offsets.map((d) => index + d).filter((i) => i >= 0 && i < rows.length && rows[i].kind !== 'wip' && rows[i].kind !== 'collapsed').map((i) => rows[i].id);
      const near = commitsAt([-1, 1]);
      const near2 = commitsAt([-1, 1, -2, 2]);
      services.details.prefetch(near2);
      services.signature.prefetch(near2);
      for (const id of near2) askPeople(id, false);
      services.files.prefetch(near.map((id) => filesKey({ kind: 'commit', id, parent: 0 })));
      for (const id of near) if (!services.messages.peek(id)) services.messages.get(id).catch(() => {});
    }

    /** Selects commit `id` at row `index` (-1: a commit a preset hides) and loads its panel. */
    function showCommit(index: number, id: string, extra: Partial<RepoViewState> = {}) {
      const mySeq = ++seq;
      perf.start('details');
      const selection: Selection = { kind: 'commit', index, id };
      set({ selection, picks: NO_PICKS, parent: 0, diff: null, details: IDLE, message: IDLE, ...extra });
      loadCommit(id, mySeq);
      loadSections(sectionSpecs(selection, 0), mySeq);
      // The signature check starts with the details, not after them (the badge asks for the same
      // load); an unsigned commit answers without running anything.
      services.signature.get(id).catch(() => {});
      askPeople(id, true);
    }

    /** Asks for the avatars of commit `id`'s people once its details are in (a prefetched
     * neighbour's too): the author, a different committer and the co-authors. The graph draws
     * only authors, so the others would otherwise be asked for only when the panel renders them. */
    function askPeople(id: string, selected: boolean) {
      const ask = (d: CommitDetailsPayload | undefined) => {
        // Partial payloads (test doubles) ask for whatever they carry.
        if (!d) return;
        // Each email once, with its first person's name (the backend's last look: by name).
        const people = new Map<string, string | undefined>();
        for (const p of [d.author, d.committer, ...(d.coAuthors ?? [])]) {
          if (p?.email && !people.has(p.email)) people.set(p.email, p.name);
        }
        for (const [email, name] of people) {
          if (selected) services.avatars.request(email, name);
          else services.avatars.prefetchOne(email, name);
        }
      };
      const hit = services.details.peek(id);
      if (hit) ask(hit);
      else services.details.get(id, 'prefetch').then(ask, () => {});
    }

    /** Selects `spot` alone: a graph row, or a hidden commit (no row: `index: -1`). */
    function selectOne(spot: Spot) {
      if (typeof spot === 'string') {
        const i = get().indexById.get(spot);
        if (i !== undefined) return selectOne(i);
        const sel = get().selection;
        if (sel.kind === 'commit' && sel.id === spot && get().picks.rows.length === 0) return;
        return showCommit(-1, spot);
      }
      const index = spot;
      const row = get().graph.rows[index];
      if (row.kind === 'wip' && row.wip) {
        const w = row.wip;
        const mySeq = ++seq;
        const wip: Selection = { kind: 'wip', index, worktree: w.worktreePath, name: w.worktreeName };
        set({ selection: wip, picks: NO_PICKS, diff: null, details: IDLE, message: IDLE });
        loadSections(sectionSpecs(wip, 0), mySeq);
      } else if (row.kind === 'collapsed') {
        ++seq;
        set({ selection: { kind: 'collapsed', index, id: row.id }, picks: NO_PICKS, parent: 0, diff: null, details: IDLE, message: IDLE, sections: [] });
      } else {
        selectCommit(index);
      }
    }

    /**
     * A WIP's open file `open`, kept open while the commit that took the WIP row's place (selected
     * now) lists its files: then it moves to the same file there (by either path of a rename), in
     * the same view and at the same place, or closes if the commit doesn't change it. Unsaved
     * edits in it ask first (the leave guard); cancelled, the WIP's file stays open.
     */
    function carryToCommit(open: DiffTarget, id: string) {
      const mySeq = seq;
      const spec: DiffSpec = { kind: 'commit', id, parent: 0 };
      const stillOpen = () => mySeq === seq && get().diff === open;
      const settle = (list: FileListPayload | null) => {
        if (!stillOpen()) return;
        get().leaveThen(() => {
          if (!stillOpen()) return;
          const files = list?.files ?? [];
          const targets = files.map((f) => targetFor(f, spec));
          const i = targets.findIndex((t) => sameFile(t, open));
          if (i < 0) return set({ diff: null });
          keepEditorPlace();
          state.openFile({ ...targets[i], view: open.view }, targets.slice(i + 1, i + 2).filter((t) => worthPrefetching(t, files[i + 1])));
        });
      };
      services.files.get(filesKey(spec)).then(settle, () => settle(null));
    }

    /** Selects `picks` (all shown as selected) and compares `selection`'s endpoints. Like any
     * selection change, it closes the open diff, except `reopen`: the diff open before a swap.
     * It stays open while the reversed list loads, then moves to the same file in that list (a
     * rename under its old path), or closes. */
    function startCompare(selection: Extract<Selection, { kind: 'compare' | 'compareWorktree' }>, picks: Picks, reopen: DiffTarget | null = null) {
      const mySeq = ++seq;
      set({ selection, picks, diff: reopen, details: IDLE, message: IDLE });
      const specs = sectionSpecs(selection, 0);
      loadSections(specs, mySeq);
      if (!reopen) return;
      const spec = specs[0].spec;
      const stillOpen = () => mySeq === seq && get().diff === reopen;
      services.files.get(filesKey(spec)).then((list) => {
        if (!stillOpen()) return;
        const i = list.files.findIndex((f) => f.path === reopen.path || (reopen.oldPath !== null && f.path === reopen.oldPath && f.oldPath === reopen.path));
        if (i < 0) set({ diff: null });
        else get().openFile({ ...targetFor(list.files[i], spec), view: reopen.view }, list.files.slice(i + 1, i + 2).map((f) => targetFor(f, spec)).filter((t) => worthPrefetching(t, list.files[i + 1])));
      }, () => { if (stillOpen()) set({ diff: null }); });
    }

    /**
     * Selects `rows` (pick order) with `anchor` and `cursor`. One row is a single
     * selection. Two are a compare, the first as FROM: a commit with a WIP row compares it with
     * that working tree; two WIP rows can't be compared, so the cursor's is selected alone.
     * Three or more are a multi-selection, with nothing to load. Hidden commits (string spots)
     * join as any commit does.
     */
    function pick(picked: readonly Spot[], anchor: Spot | null, cursor: Spot) {
      const s = get();
      // A ⋮ row is never picked (it's no commit); a range across it, or ending on it with the
      // cursor there, picks the commits around it.
      const rows = picked.filter((p) => rowOf(s, p)?.kind !== 'collapsed');
      if (rows.length === 0) return selectOne(cursor);
      if (rows.length === 1) return selectOne(rows[0]);
      const picks: Picks = { rows, anchor, cursor };
      if (rows.length === 2) {
        // A hidden commit is a commit (its row may be unknown: no panel placed it).
        const [from, to] = rows.map((p) => ({ id: spotId(s, p)!, wip: rowOf(s, p)?.wip ?? null }));
        if (!from.wip && !to.wip) startCompare({ kind: 'compare', from: from.id, to: to.id }, picks);
        else if (!from.wip || !to.wip) {
          const [commit, wip] = from.wip ? [to, from] : [from, to];
          startCompare({ kind: 'compareWorktree', from: commit.id, worktree: wip.wip!.worktreePath }, picks);
        } else selectOne(cursor);
        return;
      }
      ++seq;
      const ids = inGraphOrder(s, rows).map((p) => spotId(s, p)!);
      const anchorId = spotId(s, anchor ?? cursor) ?? ids[0];
      set({ selection: { kind: 'multi', ids, anchor: anchorId }, picks, parent: 0, diff: null, details: IDLE, message: IDLE, sections: [] });
    }

    /** A press on `spot` with `mods` (`selectRow`, `selectRevealed`). */
    function press(spot: Spot, mods: SelectMods) {
      const s = get();
      const here = rowOf(s, spot);
      if (typeof spot === 'number' && !here) return;
      // A ⋮ row alone takes a click or Ctrl+click (it can't join a selection of commits).
      if (here?.kind === 'collapsed' && !mods.shift) return selectOne(spot);
      const current = pickedRows(s);
      if (mods.shift) {
        const anchor = anchorOf(s);
        const span = anchor === null ? null : spanOf(s, anchor, spot);
        if (anchor === null || span === null) return selectOne(spot);
        // With Ctrl, the range joins what's selected (after it, in range order).
        const have = new Set(current);
        pick(mods.ctrl ? [...current, ...span.filter((p) => !have.has(p))] : span, anchor, spot);
      } else if (mods.ctrl && current.includes(spot)) {
        // Remove it, never the only one. The anchor and cursor, if it was either, move to the
        // row picked last of those left.
        if (current.length === 1) return;
        const rows = current.filter((p) => p !== spot);
        const last = rows[rows.length - 1];
        const anchor = anchorOf(s);
        pick(rows, anchor === spot ? last : anchor, s.picks.cursor === spot || s.picks.cursor === null ? last : s.picks.cursor);
      } else if (mods.ctrl && current.length > 0) {
        pick([...current, spot], spot, spot);
      } else {
        selectOne(spot);
      }
    }

    /** The payload `setGraph` last took (the store keeps a copy holding the old rows it reuses). */
    let lastGiven = graph;
    /** Set while a user-started write runs; see `watchHeadMove`. */
    let headWatch: { from: string | null; done: boolean; left: number } | null = null;

    const state: RepoViewState = {
      repo,
      repoPath,
      services,
      graph,
      indexById: indexGraph(graph),
      selection: { kind: 'none' },
      picks: NO_PICKS,
      hidden: NO_HIDDEN,
      parent: 0,
      details: IDLE,
      message: IDLE,
      sections: [],
      panel: null,
      panelPending: false,
      diff: null,
      focus: 'graph',
      focusRequest: 0,
      fileListCursor: null,
      filterKeep: null,
      stickyHistory: null,
      revealHead: null,

      watchHeadMove() {
        headWatch = { from: get().graph.head.target, done: false, left: 2 };
      },

      headWriteDone() {
        if (headWatch) headWatch.done = true;
      },

      endHeadWatch() {
        headWatch = null;
      },

      setStickyHistory(mode) {
        const cur = get().stickyHistory;
        if (cur === mode || (cur && mode && cur.blame === mode.blame)) return;
        rawSet({ stickyHistory: mode });
      },

      setFileListCursor(key) {
        if (get().fileListCursor !== key) set({ fileListCursor: key });
      },

      setFilterKeep(keep) {
        if (get().filterKeep !== keep) rawSet({ filterKeep: keep });
      },

      setGraph(given) {
        const prev = get();
        if (given === prev.graph || given === lastGiven) return;
        lastGiven = given;
        // What didn't change keeps its objects: the memoized rows and the indexes skip it.
        const next = reuseUnchanged(prev.graph, given);
        const tip = next.head.target;
        const moved = headWatch !== null && headWatch.done && tip !== null && tip !== headWatch.from;
        if (moved || (headWatch?.done && --headWatch.left <= 0)) headWatch = null;
        const reveal: Partial<RepoViewState> = moved ? { revealHead: { id: tip } } : {};
        const indexById = next.rows === prev.graph.rows ? prev.indexById : indexGraph(next);
        // A hidden commit takes its row once it has one; without a preset (All, every loaded
        // commit a row) one without is gone.
        const remap = (p: Spot | null): Spot | null => {
          if (p === null) return null;
          const id = typeof p === 'number' ? prev.graph.rows[p]?.id ?? '' : p;
          return indexById.get(id) ?? (typeof p === 'string' && next.view != null ? p : null);
        };
        const hidden = next.view == null ? NO_HIDDEN : prev.hidden;
        let selection: Selection = prev.selection;
        if (selection.kind === 'commit' || selection.kind === 'collapsed') {
          const i = indexById.get(selection.id);
          // A hidden commit picked in a reveal panel stays selected while a preset is on.
          const revealed = selection.kind === 'commit' && selection.index < 0 && next.view != null;
          selection = i !== undefined ? { ...selection, index: i } : revealed ? selection : { kind: 'none' };
        } else if (selection.kind === 'wip') {
          const worktree = selection.worktree;
          const i = next.rows.findIndex((r) => r.wip?.worktreePath === worktree);
          selection = i < 0 ? { kind: 'none' } : { ...selection, index: i };
        } else if (selection.kind === 'multi') {
          // The rows still there (hidden commits kept as `remap` keeps them), by commit id, in
          // their new order.
          const spots = selection.ids.map((id) => indexById.get(id) ?? (next.view != null && hidden.has(id) ? id : null)).filter((p) => p !== null);
          const ids = inGraphOrder({ indexById, hidden }, spots).map((p) => (typeof p === 'number' ? next.rows[p].id : p));
          selection = ids.length === 0 ? { kind: 'none' } : { kind: 'multi', ids, anchor: ids.includes(selection.anchor) ? selection.anchor : ids[0] };
        }
        const p = prev.picks;
        const picks = p === NO_PICKS ? NO_PICKS : { rows: p.rows.map(remap).filter((i) => i !== null), anchor: remap(p.anchor), cursor: remap(p.cursor) };
        if (selection.kind === 'none' && prev.selection.kind === 'wip') {
          // A commit took the WIP row's place (or amended it): select it instead, with the WIP's
          // open file, if it was one of the WIP's.
          const worktree = prev.selection.worktree;
          const took = commitAfterWip(prev.graph, next, indexById, worktree, repoPath);
          if (took !== null) {
            const d = prev.diff;
            const open = d && [false, true].some((staged) => d.key.startsWith(`${wipKey(worktree, staged)}|`)) ? d : null;
            selectCommit(took, { graph: next, indexById, diff: open, ...reveal });
            services.wip.prefetch(openWip(next, repoPath));
            if (open) carryToCommit(open, next.rows[took].id);
            return;
          }
        }
        // The selected commit or worktree is gone: clear what was shown for it.
        if (selection.kind === 'none' && prev.selection.kind !== 'none') return clearSelection({ graph: next, indexById, ...reveal });
        set({ graph: next, indexById, selection, picks, hidden, ...reveal });
        services.wip.prefetch(openWip(next, repoPath));
        // Picked rows gone: select those left anew, so two left are a compare and one a
        // single selection. The anchor and cursor, if gone, move to the row picked last.
        if (picks.rows.length < p.rows.length) {
          const last = picks.rows[picks.rows.length - 1];
          if (last === undefined) clearSelection();
          else pick(picks.rows, picks.anchor ?? last, picks.cursor ?? last);
        }
      },

      setWatched(on) {
        services.wip.setWatched(on);
        if (on) services.wip.prefetch(openWip(get().graph, repoPath));
      },

      selectRow(index, mods = {}) {
        press(index, mods);
      },

      selectCommitById(id) {
        const i = get().indexById.get(id);
        if (i === undefined) return false;
        get().selectRow(i);
        return true;
      },

      selectRevealed(id, mods = {}, panel) {
        const s = get();
        const known = panel ? hiddenOf(s, panel) : new Map<string, HiddenPick>();
        if (known.size > 0) set({ hidden: new Map([...s.hidden, ...known]) });
        press(s.indexById.get(id) ?? id, mods);
      },

      snapshotSelection() {
        const s = get();
        const id = (p: Spot | null) => (p === null ? null : spotId(s, p) ?? null);
        const cursor = s.selection.kind === 'commit' || s.selection.kind === 'wip' ? pickedRows(s)[0] : s.picks.cursor;
        return { rows: pickedRows(s).map((p) => spotId(s, p)!), anchor: id(anchorOf(s)), cursor: id(cursor), parent: s.parent, diff: s.diff };
      },

      restoreSelection(snap) {
        const { indexById, graph: g } = get();
        // A hidden commit comes back as one while a preset is on.
        const at = (id: string | null): Spot | undefined => (id === null ? undefined : indexById.get(id) ?? (g.view != null ? id : undefined));
        const rows = snap.rows.map(at).filter((i) => i !== undefined);
        // Rows rewritten later (a rebase's refresh after its editor closed) go then: `setGraph`
        // re-resolves the selection by id.
        if (rows.length === 0) return clearSelection();
        const last = rows[rows.length - 1];
        pick(rows, at(snap.anchor) ?? last, at(snap.cursor) ?? last);
        // Whatever file is open now (one opened from the details panel meanwhile) closes; the
        // snapshot's own comes back only with every row.
        const complete = rows.length === snap.rows.length;
        if (complete && snap.parent > 0) get().setParent(snap.parent);
        set({ diff: complete ? snap.diff : null });
      },

      compareCommits(from, to) {
        const { indexById } = get();
        const i = indexById.get(from), j = indexById.get(to);
        if (i === undefined || j === undefined) return false;
        pick([i, j], i, i);
        return true;
      },

      swapCompare() {
        const { selection, picks, diff } = get();
        if (selection.kind !== 'compare') return;
        startCompare({ kind: 'compare', from: selection.to, to: selection.from }, { ...picks, rows: [...picks.rows].reverse() }, diff);
      },

      exitCompare() {
        const { selection, picks } = get();
        if (selection.kind !== 'compare' && selection.kind !== 'compareWorktree' && selection.kind !== 'multi') return;
        const target = picks.anchor ?? picks.rows[picks.rows.length - 1] ?? null;
        // Both clear the picks, in the same update as the new selection.
        if (target !== null) selectOne(target);
        else clearSelection();
      },

      compareWithWorktree(from, worktree) {
        const { indexById, graph: g } = get();
        const commitRow = indexById.get(from) ?? null;
        const wipRow = g.rows.findIndex((r) => r.wip?.worktreePath === worktree);
        const rows = [commitRow, wipRow < 0 ? null : wipRow].filter((i) => i !== null);
        startCompare({ kind: 'compareWorktree', from, worktree }, { rows, anchor: commitRow, cursor: commitRow });
      },

      setParent(parent) {
        const { selection } = get();
        if (selection.kind !== 'commit') return;
        const mySeq = ++seq;
        set({ parent, diff: null });
        // The new seq drops any pending details/message callback, so re-attach them: these
        // loads dedupe to the in-flight request or hit the cache.
        loadCommit(selection.id, mySeq);
        loadSections(sectionSpecs(selection, parent), mySeq);
      },

      openFile(target, neighbours = []) {
        perf.start('diff');
        set({ diff: target });
        // Worktree-side contents are never cached: prefetching one would
        // be a read whose result is thrown away.
        services.contents.prefetch(neighbours.filter((n) => worthPrefetching(n)).map((n) => contentKey(contentsRequest(n))).filter((k) => !isMutableKey(k)));
        if (get().stickyHistory) stickyOpener?.(storeApi, target);
      },

      /** Opens the first file of the first non-empty section (a WIP row may have only staged
       * changes). Synchronous when the lists are already loaded. */
      openFirstFile(order = backendOrder) {
        const mySeq = seq;
        const step = (i: number): void => {
          // The sections as they are now (same selection: `mySeq`): a list may have arrived, or
          // been refreshed, since the previous step.
          const section = get().sections[i];
          if (mySeq !== seq || !section) return;
          const use = (list: FileListPayload) => {
            if (mySeq !== seq) return;
            if (list.files.length === 0) return step(i + 1);
            const targets = order(list.files, section.spec);
            get().openFile(targets[0], targets.slice(1, 2).filter((t) => worthPrefetching(t, list.files.find((f) => f.path === t.path))));
            requestFocus('files');
          };
          if (section.list.status === 'ready') use(section.list.data);
          else sourceFor(services, section.spec).get(filesKey(section.spec)).then(use, () => step(i + 1));
        };
        step(0);
      },

      setView(view) {
        const diff = get().diff;
        if (diff) set({ diff: { ...diff, view } });
      },

      closeDiff() {
        requestFocus('graph', { diff: null });
      },

      closeDiffTo(zone) {
        requestFocus(zone, { diff: null });
      },

      setFocus(zone) {
        requestFocus(zone);
      },

      setLeaveGuard(guard) {
        leaveGuard = guard;
      },

      leaveThen(go) {
        if (!leaveGuard?.(go)) go();
      },
    };
    // Leaving the open file asks the guard first.
    return {
      ...state,
      // Opening the file already open (a re-click) leaves nothing behind.
      openFile: guarded(state.openFile, (t) => t.key === get().diff?.key && t.view === get().diff?.view),
      setView: guarded(state.setView, (v) => v === get().diff?.view),
      closeDiff: guarded(state.closeDiff),
      closeDiffTo: guarded(state.closeDiffTo),
      selectRow: guarded(state.selectRow),
      selectRevealed: guarded(state.selectRevealed),
    };
  });
}

export const RepoViewContext = createContext<RepoViewStore | null>(null);

export function useRepoViewStore(): RepoViewStore {
  const store = useContext(RepoViewContext);
  if (!store) throw new Error('useRepoView must be used inside <RepoView>');
  return store;
}

export function useRepoView<T>(selector: (s: RepoViewState) => T): T {
  return useStore(useRepoViewStore(), selector);
}
