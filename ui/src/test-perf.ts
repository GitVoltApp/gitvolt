/** Load-proof performance checks for tests. The dev machine is power-capped and often runs many
 * builds at once: wall time swings 10x, and even this process's CPU time (the pool is `forks`)
 * grows 3-5x as the clock drops and SMT siblings compete. Absolute budgets fail under load, so
 * these checks assert growth instead: the cost at `factor`·n against the cost at n, both measured
 * in the same conditions, interleaved, best of several runs. A linear operation stays near
 * `factor`; a quadratic one goes to `factor`². */

/** This process's CPU time (user + system) spent in `fn`, in ms. */
export function cpuMs(fn: () => void): number {
  const t0 = process.cpuUsage();
  fn();
  const d = process.cpuUsage(t0);
  return (d.user + d.system) / 1000;
}

function wallMs(fn: () => void): number {
  const t0 = performance.now();
  fn();
  return performance.now() - t0;
}

export interface Growth {
  /** Best CPU ms at n, and at factor·n. */
  small: number;
  large: number;
  /** large / small. */
  ratio: number;
}

/** The CPU clock's step, in ms: microseconds on Linux, but a 15.6 ms tick on Windows, where a
 * sub-millisecond job timed alone reads 0 (or a whole tick). Busy-waits one tick to measure it. */
function clockStepMs(): number {
  const used = (t0: NodeJS.CpuUsage) => { const d = process.cpuUsage(t0); return d.user + d.system; };
  let t0 = process.cpuUsage();
  while (used(t0) === 0); // to the next tick
  t0 = process.cpuUsage();
  let us = 0;
  while ((us = used(t0)) === 0);
  return us / 1000;
}
let step: number | undefined;

/** How a job's cost grows from size `n` to `factor`·n. `prepare(size)` builds the input (not
 * timed) and returns the timed work; it's called afresh for every run, so caches keyed on the
 * input don't carry over. One untimed warm-up run (the JIT, the regex engine), then `rounds`
 * interleaved samples, each size keeping its fastest. A sample's runs are timed together, as many
 * as it takes for a sample at n to last `minMs` (or 5 steps of a coarse CPU clock), so a
 * sub-millisecond job isn't all noise. Only the cheap size is run to find that number, on the wall
 * clock: the CPU clock's coarse step would overshoot it. A ratio half as much again as the `expect`ed one
 * (`factor`, a linear job's) gets up to four more rounds: a loaded machine's noise goes, a quadratic
 * job's 16 stays. */
export function growth(prepare: (size: number) => () => void, n: number, { factor = 4, rounds = 2, minMs = 10, expect = factor }: { factor?: number; rounds?: number; minMs?: number; expect?: number } = {}): Growth {
  step ??= clockStepMs();
  const floor = Math.max(minMs, 5 * step);
  const sample = (size: number, reps: number, clock = cpuMs) => {
    const jobs = Array.from({ length: reps }, () => prepare(size));
    return clock(() => { for (const job of jobs) job(); });
  };
  const more = (reps: number, ms: number) => Math.min(4096, reps * Math.max(2, Math.ceil(floor / Math.max(ms, 0.001))));
  prepare(n)();
  let reps = 1;
  for (let ms: number; reps < 4096 && (ms = sample(n, reps, wallMs)) < floor; ) reps = more(reps, ms);
  for (;;) {
    let small = Infinity;
    let large = Infinity;
    for (let r = 0; r < rounds || (r < rounds + 4 && large / Math.max(small, 0.001) > expect * 1.5); r++) {
      small = Math.min(small, sample(n, reps));
      large = Math.min(large, sample(n * factor, reps));
    }
    // The JIT may have sped the job up since the probe: then again, with more runs.
    if (small >= floor / 2 || reps >= 4096) return { small, large, ratio: large / Math.max(small, 0.001) };
    reps = more(reps, Math.max(small, step));
  }
}
