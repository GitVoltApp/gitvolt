/** Where a picker or a box chained off the open menu goes: the menu's own top-left, so it replaces the menu (RefPicker opens 4px under its anchor's bottom). */
export const anchorNow = (): DOMRect => { const r = document.querySelector('.ctx-menu')?.getBoundingClientRect(); return r ? new DOMRect(r.left, r.top - 4, 0, 0) : new DOMRect(200, 200, 0, 0); };
