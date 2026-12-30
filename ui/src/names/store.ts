import { create } from 'zustand';
import type { GbError } from '../api/gen/GbError';
import { useRuntime } from '../app/runtime';
import { tabStore } from '../app/tabStores';
import { describeError } from '../errors/describe';
import { useColumnPrefs } from '../graph/columns';
import { centerViewOf } from '../repo/centerView';
import { currentOrigin } from '../ui/arm/origin';
import { closeFormPanel, NOWHERE, panelFrom, type PanelFrom } from '../ui/FormPanel';
import { useToast } from '../ui/toastStore';

/**
 * A single name typed where it goes: a branch's, a tag's or a file's, in place of a dialog. Create
 * branch here, the toolbar's Branch and Create tag here have it over the commit's chips, Rename on
 * the branch it was asked on (its sidebar row, or its commit's), and where there's no row to put it
 * in it's in a small panel (`float`). One at a time, app-wide: opening another replaces it.
 *
 * Enter keeps the name, Esc drops it. Left with nothing typed it goes; a typed name stays to come
 * back to, as leaving it isn't Enter and each of these is a write. What's typed is here, not in the
 * component: its row may scroll away, or move with a refresh.
 */
export type NamePlace =
  /** Over the chips of a commit's row in the graph. */
  | { kind: 'row'; rowId: string }
  /** In place of the name on a branch's sidebar row (`FlatRow.key`). */
  | { kind: 'side'; key: string }
  /** In a panel of its own (`ui/FormPanel.tsx`), at what it was asked from. */
  | { kind: 'float'; from: PanelFrom };

/** For the write a box sends: `runWrite`'s `handle` and `onSuccess`. */
export interface NameWrite { handle(err: GbError): boolean; kept(): void }

export interface NameSpec {
  /** What it names, over the panel. */
  title: string;
  label: string;
  placeholder: string;
  hint: string;
  initial?: string;
  /** Live: why the name can't be used, or `null`. */
  validate(name: string): string | null;
  /** An annotated tag's: its second step, under the name. */
  message?: { label: string; placeholder: string; hint: string };
  /** The write. `alt`: Ctrl/Cmd+Enter. */
  submit(name: string, how: { alt: boolean; message: string | null }, box: NameWrite): Promise<unknown>;
  /** The commit it's about now; `null`: what it renames is gone, and `gone` says so. */
  at?(): string | null;
  gone?: string;
  onClose?(): void;
}

export interface NameBox {
  id: number;
  tabId: string;
  spec: NameSpec;
  place: NamePlace;
  value: string;
  /** The message step's text; `null` before it. */
  message: string | null;
  /** Its write is running. */
  busy: boolean;
  /** Why its write failed, until something's typed. */
  failed: string | null;
  /** The field with the keyboard. */
  keys: 'name' | 'message' | null;
  /** What had the keyboard before it. */
  returnTo: HTMLElement | null;
}

let nextId = 0;
export const useNameBox = create<{ box: NameBox | null }>(() => ({ box: null }));

const current = (id: number): NameBox | null => {
  const { box } = useNameBox.getState();
  return box?.id === id ? box : null;
};

export function patchNameBox(id: number, patch: Partial<NameBox>): void {
  const box = current(id);
  if (box) useNameBox.setState({ box: { ...box, ...patch } });
}

/** Opens it with the keyboard, in place of the one that's open. Returns its id. */
export function openNameBox(tabId: string, place: NamePlace, spec: NameSpec): number {
  // One panel at a time, whichever form is in it.
  if (place.kind === 'float') closeFormPanel();
  const was = useNameBox.getState().box;
  const focused = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
  const id = ++nextId;
  useNameBox.setState({ box: { id, tabId, spec, place, value: spec.initial ?? '', message: null, busy: false, failed: null, keys: 'name', returnTo: was?.keys ? was.returnTo : focused } });
  was?.spec.onClose?.();
  return id;
}

/** Closes box `id`, if it's still the open one (a newer one stays). The keyboard goes back to what had it. */
export function closeNameBox(id: number): void {
  const box = current(id);
  if (!box) return;
  useNameBox.setState({ box: null });
  if (box.keys && box.returnTo?.isConnected) box.returnTo.focus({ preventScroll: true });
  box.spec.onClose?.();
}

/** Nothing typed, and nothing on its way: leaving it drops it. */
export const untouched = (box: NameBox): boolean =>
  box.message === null && !box.busy && box.failed === null && (box.value === '' || box.value === (box.spec.initial ?? ''));

/** Why what's typed can't be used; an empty box, or the name it opened with, says nothing. */
export const nameError = (box: NameBox): string | null =>
  box.value === '' || box.value === box.spec.initial ? null : box.spec.validate(box.value);

const PLAIN: ReadonlySet<GbError['kind']> = new Set(['InvalidInput', 'NotFound', 'RefMoved', 'Io', 'Other']);
/** A failed write, said in the box: its message, after what went wrong where that doesn't say it. */
function nameFailure(err: GbError): string | null {
  const said = describeError(err);
  return said && (PLAIN.has(err.kind) ? said.message : `${said.title}: ${said.message}`);
}

/** Enter: the write, the box staying until it's done; an annotated tag's message first. */
export async function submitNameBox(id: number, { alt = false, inMessage = false } = {}): Promise<void> {
  const box = current(id);
  if (!box || box.busy || !box.value || nameError(box)) return;
  if (box.value === box.spec.initial) return closeNameBox(id);
  if (box.spec.message && !(inMessage && box.message?.trim())) return patchNameBox(id, { message: box.message ?? '', keys: 'message' });
  patchNameBox(id, { busy: true, failed: null });
  await box.spec.submit(box.value, { alt, message: box.message }, {
    handle: (err) => {
      if (!current(id)) return false;
      patchNameBox(id, { busy: false, failed: nameFailure(err) });
      // A held index lock's way out (Remove stale lock) is the toast's.
      return err.kind !== 'IndexLocked';
    },
    kept: () => closeNameBox(id),
  });
  // A question it asked was declined: the name's still there.
  patchNameBox(id, { busy: false });
}

/** A new read of the repository: where the commit or the branch is now. What's typed stays; a branch
 * being renamed that's gone takes the box with it, and says so. */
export function recheckNameBox(): void {
  const { box } = useNameBox.getState();
  if (!box) return;
  const store = tabStore(box.tabId);
  if (!store) return closeNameBox(box.id);
  const at = box.spec.at?.();
  if (at === undefined) return;
  // While its write runs, the old name going is its own doing.
  if (at === null) {
    if (box.busy) return;
    closeNameBox(box.id);
    if (box.spec.gone) useToast.getState().show(box.spec.gone);
    return;
  }
  if (box.place.kind !== 'row' || box.place.rowId === at) {
    if (box.place.kind === 'row' && !store.getState().indexById.has(at)) patchNameBox(box.id, { place: { kind: 'float', from: NOWHERE } });
    return;
  }
  patchNameBox(box.id, { place: store.getState().indexById.has(at) ? { kind: 'row', rowId: at } : { kind: 'float', from: NOWHERE } });
}

/** The panel asked for from a menu goes in the menu's place, from a button under it, from the keyboard near the top. */
export function askedFrom(): PanelFrom {
  const o = currentOrigin();
  if (o?.menu) return panelFrom('');
  // The palette's rows are the keyboard's too: it's gone by the time the panel is there.
  return o?.control && o.el.isConnected && !o.el.closest('[role="dialog"]') ? { el: o.el, rect: o.el.getBoundingClientRect() } : NOWHERE;
}

/** Whether the graph can show a box on commit `sha`'s row. An open file isn't closed for it. */
export function rowShows(tabId: string, sha: string): boolean {
  const s = tabStore(tabId)?.getState();
  return !!s && s.indexById.has(sha) && s.diff === null && !centerViewOf(tabId) && !useColumnPrefs.getState().hidden.has('labels');
}

const nextFrame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));
/** How long its row may take to render before it's in a panel. */
const ROW_WAIT_MS = 500;

/**
 * Opens it on commit `sha`'s row, which the caller brought into view, or in a panel where
 * there's none to put it in: the commit isn't loaded, a file is open over the graph, Branch/Tag is
 * hidden, or the row didn't render. Resolves once it's there.
 */
export async function openNameBoxOnRow(tabId: string, sha: string, spec: NameSpec): Promise<void> {
  const from = askedFrom();
  if (!rowShows(tabId, sha)) return void openNameBox(tabId, { kind: 'float', from }, spec);
  const id = openNameBox(tabId, { kind: 'row', rowId: sha }, spec);
  // Rendered once the row is in the virtual window: usually within two frames, a few more on a
  // loaded machine (a selection re-renders the graph).
  const there = () => !!document.querySelector('.name-box-input');
  const until = performance.now() + ROW_WAIT_MS;
  do await nextFrame();
  while (!there() && performance.now() < until);
  if (!there()) patchNameBox(id, { place: { kind: 'float', from } });
}

/** The tab's local branches, from the loaded sidebar. */
export const localsOf = (tabId: string) => useRuntime.getState().tabs[tabId]?.sidebar?.locals ?? [];
