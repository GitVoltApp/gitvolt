import { useEffect } from 'react';
import { api } from '../api/client';
import { platform } from './platform';

/** How long the window keeps the focus before the check: alt-tabbing past it checks nothing. */
export const FOCUS_RECHECK_MS = 300;

/**
 * When the window gets the focus back, the shown repository's watcher checks for changes it may
 * have missed (a commit made in a terminal while its file events lagged): the core compares file
 * stats and small reads with what it last saw, runs git only for what moved, and reports that as
 * a `repoChanged`, which refreshes the tab as usual. Nothing runs while the window keeps the
 * focus, or until it has kept it `FOCUS_RECHECK_MS` (a blur first cancels), and one check runs
 * at a time: a focus during one asks for one more after it.
 */
export class FocusRecheck {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private running = false;
  private again = false;
  private stopped = false;
  private readonly recheck: () => Promise<unknown>;
  private readonly delayMs: number;

  constructor(recheck: () => Promise<unknown>, delayMs = FOCUS_RECHECK_MS) {
    this.recheck = recheck;
    this.delayMs = delayMs;
  }

  onFocus(focused: boolean): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    if (!focused || this.stopped) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.run();
    }, this.delayMs);
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }

  private async run(): Promise<void> {
    if (this.running) {
      this.again = true;
      return;
    }
    this.running = true;
    try {
      await this.recheck();
    } catch {
      // A failed check misses only what the next file event or fetch brings anyway.
    } finally {
      this.running = false;
    }
    if (this.again && !this.stopped) {
      this.again = false;
      void this.run();
    }
  }
}

/** The shown tab's focus check (`FocusRecheck`): live only while the tab is, like its fetch timer. */
export function useFocusRecheck(repoId: number | undefined): void {
  useEffect(() => {
    if (repoId === undefined) return;
    const check = new FocusRecheck(() => api.recheckRepo(repoId));
    const off = platform.onFocusChanged((f) => check.onFocus(f));
    return () => {
      check.stop();
      off();
    };
  }, [repoId]);
}
