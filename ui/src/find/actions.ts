import { Search } from 'lucide-react';
import { activeStore, activeTab, registerActions } from '../app/actions';
import { registerTabSlot } from '../app/slots';
import { loadMonacoHost } from '../diff/monaco/load';
import { FindBox } from './FindBox';
import { openFind } from './findStore';

/**
 * Find's registrations (its own module, imported from `app/features.ts`): the
 * `edit.find` action (Ctrl+F, the hamburger's Edit menu, the toolbar's Search button) and the
 * FindBox in the graph panel's overlay slot.
 *
 * Ctrl+F: while a file is open (the graph is hidden under it) it opens
 * Monaco's own find in that file's editor; otherwise the graph's find box. In the merge tool
 * it's left to the editor it's pressed in (`inMergeEditor`): each of its three has its own.
 */
const offActions = registerActions([
  {
    id: 'edit.find', label: 'Find in graph', group: 'Edit', icon: Search, tooltip: 'Find commits by message, SHA or path', shortcuts: ['Mod+F'],
    yieldsTo: inMergeEditor,
    // A repo tab showing a graph (an unborn repo's "No commits yet" has none to search).
    when: () => (activeStore()?.getState().graph.rows.length ?? 0) > 0,
    run: () => {
      const t = activeTab();
      const store = activeStore();
      if (!t || !store) return;
      if (store.getState().diff) void loadMonacoHost().then((host) => host.openFind());
      else openFind(t.id);
    },
  },
]);
/** A key pressed in one of the merge tool's editors (Current, Incoming, the output), which the
 * diff host's `openFind` can't reach: Monaco's Ctrl+F there opens that editor's own find widget. */
export function inMergeEditor(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest('.merge-panel .monaco-editor') !== null;
}

const offSlot = registerTabSlot('graphOverlay', 'find.box', FindBox);
// A dev-server hot update re-runs this module: release the old registrations first.
import.meta.hot?.dispose(() => {
  offActions();
  offSlot();
});
