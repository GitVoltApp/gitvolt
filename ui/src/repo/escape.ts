import { useEffect, type RefObject } from 'react';
import { registerKeys } from '../ui/keyRouter';
import { isEditableTarget, markEditorKey } from '../ui/keys';
import { centerViewOf, centerViewOnTop } from './centerView';
import type { RepoViewStore } from './store';
import { registerKeyHints } from '../shortcuts/hints';
import { clearPicks } from '../sidebar/picks';

/** Whether `e` (an Esc) belongs to something before the app: an editor overlay (Monaco's find
 * widget, its context menu, a hover, …) that the key was pressed in or for. */
export type EscapeOwner = (e: KeyboardEvent) => boolean;

const owners = new Set<EscapeOwner>();

/**
 * Lets `owns` claim Esc while the calling component is mounted (the diff panel's editor
 * overlays). An owner claims only a key pressed in its own area (the diff panel, or the overlay
 * itself): from anywhere else, Esc closes the file, and the overlay goes with it. While it claims
 * the key (the key router's `overlay` layer, asked by `useAppEscape` while a file is open), the
 * app's Esc leaves it alone and the key is marked (`markEditorKey`), so the overlay closes first.
 * Pass a stable function.
 */
export function useEscapeOwner(owns: EscapeOwner) {
  useEffect(() => {
    owners.add(owns);
    return () => void owners.delete(owns);
  }, [owns]);
}

const isPlainEscape = (e: KeyboardEvent) => e.key === 'Escape' && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey && !e.isComposing;
const within = (t: Element | null, selector: string) => t?.closest(selector) != null;

/** A text box of the app's own (the search box, …, or any editable text:
 * `isContentEditable`), whose Esc is its own. Monaco's input textarea isn't one: its Esc goes
 * through the editor's owner. */
const isTextInput = (t: Element | null) => isEditableTarget(t) && !within(t, '.monaco-editor, .monaco-host');
/** An area whose Esc is its own (`data-owns-escape`: review mode's cards, a comment box with its
 * Preview), as a text box's: it handles the key itself. */
const ownsEscape = (t: Element | null) => isTextInput(t) || within(t, '[data-owns-escape]');

/**
 * The view's Esc, from wherever the focus is: the file list, the diff,
 * the details header, the message, the graph, or nothing (`<body>`, after a click on a blank
 * area). With a file open it closes it, back to the graph with the selection kept; in the file
 * list it returns to the graph; otherwise it leaves a compare or multi-selection.
 *
 * Ctrl+W isn't here: it's the app's one binding (`app/coreActions.ts`, through the
 * same router's `app` layer), which closes the open file if there is one, else the tab (never both on one press). Like Esc it works from anywhere, and an open editor overlay never
 * claims it (the `overlay` layer below only asks the owners for a *plain* Esc).
 *
 * It goes through the key router (`ui/keyRouter.ts`), ahead of every handler in the page
 * (Monaco's included), and after the layers above it:
 * - `menu`: an open menu (the context menu, or any shown `[role="menu"]`) takes Esc and closes.
 *   This is the seam for every menu: render the popup with `role="menu"` and handle Esc there;
 * - `tooltip`: a shown tooltip takes this Esc (WCAG 1.4.13); the next one closes the file;
 * - `overlay`, registered here: the Esc owners (`useEscapeOwner`, the editor overlays) are asked,
 *   only while the store has a file open. A claim marks the key (`markEditorKey`) and leaves it
 *   to Monaco;
 * - `app`, registered here: the action. It leaves alone a key typed in one of the app's own text
 *   boxes (not Monaco's) or in an area that owns its Esc (`data-owns-escape`), and a key
 *   `defaultPrevented` before it got here — the router runs in
 *   the window's capture phase, ahead of the page's own handlers, so only a higher router layer
 *   (menu, tooltip, overlay) could have claimed it first.
 * Neither acts while `root` (the view) isn't shown: the app keeps hidden tabs' views mounted in
 * `<Activity>`. When the action runs, the key goes no further, from wherever the keydown's target
 * is — including `<body>`, after a click on non-focusable content. While a center view is
 * on top in the tab (`centerViewOnTop`, so also over the file it was opened over), Esc
 * is the view's: neither handler acts. A file opened over the view closes as it does over the
 * graph, back to the view.
 */
export function useAppEscape(store: RepoViewStore, root?: RefObject<HTMLElement | null>, tabId?: string) {
  useEffect(() => {
    const visible = (e: KeyboardEvent) => !e.defaultPrevented && root?.current?.checkVisibility?.() !== false;
    const mine = (e: KeyboardEvent) => isPlainEscape(e) && visible(e);
    // Whether a file is open is the store's `diff`, never the DOM: a closed diff panel may stay
    // mounted, hidden (its editor too). Owners are asked only while one is open.
    const viewOwnsEscape = () => tabId !== undefined && centerViewOnTop(centerViewOf(tabId), store.getState().diff);
    const offOverlay = registerKeys('overlay', (e) => {
      if (viewOwnsEscape()) return;
      if (!mine(e) || store.getState().diff === null || ![...owners].some((owns) => owns(e))) return;
      markEditorKey(e);
      return 'native';
    });
    const offApp = registerKeys('app', (e) => {
      if (viewOwnsEscape()) return;
      if (!mine(e)) return;
      const target = e.target instanceof Element ? e.target : null;
      if (ownsEscape(target)) return;
      const s = store.getState();
      // The sidebar's branch selection goes first: it's on screen, and Esc is how it's cleared.
      if (tabId !== undefined && clearPicks(tabId)) {
        e.preventDefault();
        return 'handled';
      }
      if (s.diff || within(target, '[data-focus-zone="files"]')) s.closeDiff();
      else if (s.selection.kind === 'compare' || s.selection.kind === 'compareWorktree' || s.selection.kind === 'multi') {
        s.exitCompare();
        // From the compare header (its ×, which unmounts), focus would drop to <body>.
        if (!within(target, '[data-focus-zone="graph"]')) s.setFocus('graph');
      } else return;
      e.preventDefault();
      return 'handled';
    });
    return () => {
      offOverlay();
      offApp();
    };
  }, [store, root, tabId]);
}

// Shown in the Keyboard Shortcuts panel (Ctrl+/); metadata only.
registerKeyHints([
  { id: 'key.esc.file', section: 'Navigation', label: 'Close the open file or leave compare', keys: ['Esc'], context: '(when not typing)', source: 'repo/escape.ts' },
]);
