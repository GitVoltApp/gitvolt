import { describe, expect, it } from 'vitest';
import type { GraphPayload } from '../api/gen/GraphPayload';
import type { RowPayload } from '../api/gen/RowPayload';
import { createRepoViewStore, inCommitSelection, selectedCommits, selectedIndex } from './store';
import { recordingServices as fakeServices } from './testServices';

const A = 'a'.repeat(40), B = 'b'.repeat(40), H = 'd'.repeat(40);
const row = (id: string): RowPayload => ({
  id, kind: 'commit', lane: 0, color: 0, segments: [], summary: id.slice(0, 1), bodyFirstLine: '', authorName: 'Ada', authorEmail: 'ada@example.com', authorTime: 0, committerTime: 0, parents: [], mrRefs: [], wip: null,
});
const all: GraphPayload = {
  rows: [row(A), row(B)], labels: [], maxLanes: 1, pinnedRefs: [], head: { branch: 'refs/heads/main', target: A, detached: false, unborn: false }, truncated: false, worktrees: [],
};
// Under a branch preset: some loaded commits aren't rows.
const viewed: GraphPayload = { ...all, view: { branches: [], trunk: ['main'] } };

describe('a commit a branch preset hides', () => {
  it('clicking a panel row shows it in the details panel', () => {
    const { services, calls } = fakeServices();
    const s = createRepoViewStore(1, '/r', viewed, services);
    s.getState().selectRevealed(H);
    expect(s.getState().selection).toEqual({ kind: 'commit', index: -1, id: H });
    expect(selectedIndex(s.getState())).toBe(-1);
    expect(calls).toContain(`details ${H}`);
    expect(calls).toContain(`files {"kind":"commit","id":"${H}","parent":0}`);
    // A commit that is a row is selected as one.
    s.getState().selectRevealed(B);
    expect(s.getState().selection).toEqual({ kind: 'commit', index: 1, id: B });
  });

  it('stays selected across graphs while a preset is on, and takes its row once it has one', () => {
    const { services } = fakeServices();
    const s = createRepoViewStore(1, '/r', viewed, services);
    s.getState().selectRevealed(H);
    s.getState().setGraph({ ...viewed, rows: [...viewed.rows] });
    expect(s.getState().selection).toEqual({ kind: 'commit', index: -1, id: H });
    // Expanded in the graph: its row.
    s.getState().setGraph({ ...viewed, rows: [...viewed.rows, row(H)] });
    expect(s.getState().selection).toEqual({ kind: 'commit', index: 2, id: H });
    // Under All every loaded commit is a row: not one, not loaded.
    s.getState().selectRevealed('e'.repeat(40));
    s.getState().setGraph({ ...all, rows: [...all.rows] });
    expect(s.getState().selection).toEqual({ kind: 'none' });
  });

  it('a Shift click from it selects the clicked row alone', () => {
    const { services } = fakeServices();
    const s = createRepoViewStore(1, '/r', viewed, services);
    s.getState().selectRevealed(H);
    s.getState().selectRow(1, { shift: true });
    expect(s.getState().selection).toEqual({ kind: 'commit', index: 1, id: B });
  });
});

describe("a reveal panel's rows take a graph row's clicks", () => {
  // A ⋮ row between the branch's tip T and oldest O: its panel (open below) holds H1..H3, then O
  // (a graph row) and O's parent P, hidden in another run.
  const [T, O, Z, H1, H2, H3, P] = ['1', '2', '3', '4', '5', '6', '7'].map((c) => c.repeat(40));
  const dots: RowPayload = { ...row(`collapsed:feature@${T}`), kind: 'collapsed', collapsed: { key: `branch:feature@${T}`, branch: 'feature', count: 3, authors: 1 } };
  // Rows: 0 A, 1 T, 2 ⋮, 3 O, 4 Z.
  const g: GraphPayload = { ...viewed, rows: [row(A), row(T), dots, row(O), row(Z)] };
  const panel = { rows: [row(H1), row(H2), row(H3), row(O), row(P)], at: 2 };
  const setup = () => {
    const s = createRepoViewStore(1, '/r', g, fakeServices().services);
    const st = () => s.getState();
    const press = (id: string, mods: { ctrl?: boolean; shift?: boolean } = {}) => st().selectRevealed(id, mods, panel);
    return { s, st, press };
  };

  it('Ctrl+click adds a hidden commit to the selection and takes it out again, as a graph row', () => {
    const { st, press } = setup();
    st().selectRow(0);
    press(H2, { ctrl: true });
    expect(st().selection).toEqual({ kind: 'compare', from: A, to: H2 });
    expect(st().picks).toEqual({ rows: [0, H2], anchor: H2, cursor: H2 });
    // The graph has no keyboard row; the panel has it.
    expect(selectedIndex(st())).toBe(-1);
    press(H1, { ctrl: true });
    st().selectRow(4, { ctrl: true });
    // Newest first, the hidden ones where the graph's order has them.
    expect(st().selection).toEqual({ kind: 'multi', ids: [A, H1, H2, Z], anchor: Z });
    expect(selectedCommits(st()).map((c) => c.oid)).toEqual([A, H1, H2, Z]);
    // A right-click on any of them is the selection's.
    expect(inCommitSelection(st(), H1)).toBe(true);
    expect(inCommitSelection(st(), H3)).toBe(false);
    press(H2, { ctrl: true });
    expect(st().selection).toEqual({ kind: 'multi', ids: [A, H1, Z], anchor: Z });
    press(H1, { ctrl: true });
    expect(st().selection).toEqual({ kind: 'compare', from: A, to: Z });
  });

  it('Ctrl+click from a hidden commit selected alone compares it, FROM first', () => {
    const { st, press } = setup();
    press(H3);
    expect(st().selection).toEqual({ kind: 'commit', index: -1, id: H3 });
    st().selectRow(1, { ctrl: true });
    expect(st().selection).toEqual({ kind: 'compare', from: H3, to: T });
  });

  it('Shift+click selects the range in graph order, hidden commits and graph rows alike', () => {
    const { st, press } = setup();
    st().selectRow(0);
    press(H2, { shift: true });
    // The ⋮ row is no commit: the range goes around it.
    expect(st().picks).toEqual({ rows: [0, 1, H1, H2], anchor: 0, cursor: H2 });
    expect(st().selection).toEqual({ kind: 'multi', ids: [A, T, H1, H2], anchor: A });
    // From a hidden anchor down to a graph row, the panel's commits in between too.
    press(H1);
    st().selectRow(4, { shift: true });
    expect(st().picks.rows).toEqual([H1, H2, H3, 3, P, 4]);
    // Upwards, from the anchor out; the panel's own graph row (O) is the graph's.
    press(O, { shift: true });
    expect(st().picks.rows).toEqual([H1, H2, H3, 3]);
    press(H3);
    press(T, { shift: true });
    expect(st().picks.rows).toEqual([H3, H2, H1, 1]);
  });

  it('hidden picks follow a new graph: kept while a preset is on, a row once they have one', () => {
    const { st, s, press } = setup();
    st().selectRow(0);
    press(H1, { ctrl: true });
    press(H2, { ctrl: true });
    s.getState().setGraph({ ...g, rows: [...g.rows] });
    expect(st().selection).toEqual({ kind: 'multi', ids: [A, H1, H2], anchor: H2 });
    // Expanded: H1 is a row now.
    s.getState().setGraph({ ...g, rows: [row(A), row(T), row(H1), dots, row(O), row(Z)] });
    expect(st().picks.rows).toEqual([0, 2, H2]);
    expect(st().selection).toEqual({ kind: 'multi', ids: [A, H1, H2], anchor: H2 });
  });
});
