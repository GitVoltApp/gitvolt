import { useEffect, useState } from 'react';

/** From this width the screen's boxes take three columns (Recent, Open/Clone/Remote, Your repos); under it two (Recent
 *  over Your repos, beside the rest), so Tab still goes down a column, then the next. The desktop app's `columns_at`. */
export const THREE_COLUMNS_FROM = 1200;

const query = `(min-width: ${THREE_COLUMNS_FROM}px)`;
const wide = () => typeof window.matchMedia !== 'function' || window.matchMedia(query).matches;

export function useOpenColumns(): 2 | 3 {
  const [three, setThree] = useState(wide);
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const mql = window.matchMedia(query);
    const changed = () => setThree(mql.matches);
    mql.addEventListener('change', changed);
    changed();
    return () => mql.removeEventListener('change', changed);
  }, []);
  return three ? 3 : 2;
}
