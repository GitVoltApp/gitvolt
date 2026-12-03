/** Window state the background-fetch scheduler needs: the page's
 * visibility and focus. */
export interface Platform {
  isMinimized(): Promise<boolean>;
  /** The window has the focus now (the forge poller polls only then). */
  isFocused(): Promise<boolean>;
  onFocusChanged(cb: (focused: boolean) => void): () => void;
}

declare global {
  /** e2e: pretend the window is minimized. */
  interface Window { __gbTestMinimized?: boolean }
}

export const platform: Platform = {
  isMinimized: async () => ((import.meta.env.DEV || import.meta.env.MODE === 'e2e') && window.__gbTestMinimized === true) || document.visibilityState === 'hidden',
  // A headless browser (e2e) may never give the page the focus: it counts as focused there.
  isFocused: async () => import.meta.env.MODE === 'e2e' || document.hasFocus(),
  onFocusChanged(cb) {
    const on = () => cb(true);
    const offFocus = () => cb(false);
    window.addEventListener('focus', on);
    window.addEventListener('blur', offFocus);
    return () => { window.removeEventListener('focus', on); window.removeEventListener('blur', offFocus); };
  },
};
