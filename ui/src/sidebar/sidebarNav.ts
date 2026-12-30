/** One tab's registered sidebar filter focuser (`Sidebar.tsx`), keyed by tab id so the
 * `edit.filterSidebar` action (Ctrl+Alt+F) reaches whichever tab is active. */
const focusers = new Map<string, () => void>();

export function registerSidebarFilter(tabId: string, focus: () => void): () => void {
  focusers.set(tabId, focus);
  return () => { if (focusers.get(tabId) === focus) focusers.delete(tabId); };
}

export function focusSidebarFilter(tabId: string): boolean {
  const f = focusers.get(tabId);
  f?.();
  return !!f;
}

/** Each tab's sidebar rows while it shows them (not narrowed to its strip): the key of a local
 * branch's row by its full name (row `key` first), `null` where a folded panel or folder, or the
 * filter, leaves it out. */
const branchRows = new Map<string, (fullName: string, key?: string) => string | null>();

export function registerSidebarRows(tabId: string, find: (fullName: string, key?: string) => string | null): () => void {
  branchRows.set(tabId, find);
  return () => { if (branchRows.get(tabId) === find) branchRows.delete(tabId); };
}

export const sidebarBranchRow = (tabId: string, fullName: string, key?: string): string | null => branchRows.get(tabId)?.(fullName, key) ?? null;
