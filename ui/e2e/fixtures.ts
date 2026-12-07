import type { APIRequestContext } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { HARNESS_BIN } from './harness-path';

/** The run's fixture root (global-setup.ts makes it and removes it after the run): the harness
 * builds and opens fixture repos only under it. */
export const fixtureRoot = (JSON.parse(readFileSync(join(import.meta.dirname, '.fixtures.json'), 'utf8')) as { root: string }).root;
export const openUrl = (path: string) => `/?repo=${encodeURIComponent(path)}`;
/** The harness's HTTP side (same port rule as playwright.config.ts): `POST /test/reset` (run
 * before every test by `./test`) forgets all state, `POST /test/next-pick` answers the next
 * folder picker, and `/test/forge/…` seeds and reads the fake forge. */
export const harnessHttp = `http://127.0.0.1:${process.env.GITVOLT_E2E_PORT_BASE ? Number(process.env.GITVOLT_E2E_PORT_BASE) : 7433}`;

type FixtureName = 'basic' | 'details' | 'sync';

/** Written last into a template's folder: the template is complete. Holds the repo's path,
 * relative to the template's folder. */
const TEMPLATE_READY = '.template-ready';

/** The run's one built copy of fixture `name` (`<fixture root>/templates/<name>/<name>`), made by
 * `gitvolt-harness fixture` the first time a test asks for it. */
function template(name: FixtureName): { dir: string; repo: string } {
  const dir = join(fixtureRoot, 'templates', name);
  const ready = join(dir, TEMPLATE_READY);
  if (!existsSync(ready)) {
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });
    const repo = execFileSync(HARNESS_BIN, ['fixture', name, join(dir, name)], { encoding: 'utf8' }).trim();
    writeFileSync(ready, relative(dir, repo));
  }
  return { dir, repo: readFileSync(ready, 'utf8') };
}

/** Rewrites `from` to `to` in a copied fixture's git metadata: the absolute paths git keeps (an
 * origin's URL, a linked worktree's `.git` file and its `gitdir`, FETCH_HEAD). Object stores and
 * indexes are skipped (no absolute paths in them). Returns the work trees (folders with a `.git`). */
function repoint(dir: string, from: string, to: string, workTrees: string[] = []): string[] {
  for (const entry of readdirSync(dir)) {
    const path = join(dir, entry);
    const st = lstatSync(path);
    if (entry === '.git') workTrees.push(dir);
    if (st.isDirectory()) {
      if (entry !== 'objects') repoint(path, from, to, workTrees);
    } else if (st.isFile() && st.size < 65_536 && entry !== 'index') {
      const text = readFileSync(path, 'latin1');
      if (text.includes(from)) writeFileSync(path, text.split(from).join(to), 'latin1');
    }
  }
  return workTrees;
}

/**
 * A brand-new copy of a fixture for one test: tests that change the repo (or its tabs) must not
 * share one. Made under the run's fixture root (`fixtureRoot`), which global setup removes.
 * Each fixture is built once per run (its template) and copied from there: `cp -a` (marker
 * included), its absolute paths repointed at the copy, and each work tree's index refreshed (a
 * copy has new inodes and ctimes, so git would see every file as stat-dirty). The same repo as a
 * fresh build, for a fraction of the cost.
 */
export function freshFixture(name: FixtureName): string {
  const { dir, repo } = template(name);
  const root = mkdtempSync(join(fixtureRoot, 'fresh-'));
  execFileSync('cp', ['-a', join(dir, name), root]);
  for (const wt of repoint(join(root, name), join(dir, name), join(root, name))) {
    try {
      git(wt, 'update-index', '-q', '--refresh');
    } catch {
      // Exit 1: a file really differs from the index (the fixture's own WIP). Nothing to do.
    }
  }
  return join(root, repo);
}

/** git against fixture repos only, isolated from the developer's config (no signing prompts).
 * GIT_OPTIONAL_LOCKS=0: a test's reads (a `status` polled while the app writes) never take the
 * index lock, which made the app's own write fail ("Repository is locked"). */
export function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', ['-c', 'commit.gpgsign=false', ...args], {
    cwd,
    encoding: 'utf8',
    env: { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1', GIT_OPTIONAL_LOCKS: '0', GIT_AUTHOR_NAME: 'E2E', GIT_AUTHOR_EMAIL: 'e2e@example.com', GIT_COMMITTER_NAME: 'E2E', GIT_COMMITTER_EMAIL: 'e2e@example.com' },
  }).trim();
}

/** The harness's fake forge (crates/gitvolt-harness/src/fake_forge): GitLab's token for Ada in its
 * default seed (`GITLAB_TOKEN`). Tests reach the fake only through the harness port. */
export const E2E_GITLAB_TOKEN = 'glpat-FAKE-e2e-ada';
export type ForgeSeed = { gitlab: { projects: Array<Record<string, unknown>> } & Record<string, unknown> } & Record<string, unknown>;
/** The fake forge's current seed (reset to the default before every test). */
export async function forgeSeed(request: APIRequestContext): Promise<ForgeSeed> {
  return (await (await request.get(`${harnessHttp}/test/forge/seed`)).json()) as ForgeSeed;
}
export async function setForgeSeed(request: APIRequestContext, seed: ForgeSeed): Promise<void> {
  const res = await request.post(`${harnessHttp}/test/forge/seed`, { data: seed });
  if (!res.ok()) throw new Error(`forge seed refused: ${res.status()} ${await res.text()}`);
}

/** The app's own addForgeAccount, through the harness. */
export async function addForgeAccount(request: APIRequestContext, host: string, kind: 'gitlab' | 'github' | 'forgejo', token: string): Promise<void> {
  const res = await request.post(`${harnessHttp}/test/forge/account`, { data: { host, kind, token } });
  const body = (await res.json()) as { ok?: unknown; err?: { message: string } };
  if (!res.ok() || body.err) throw new Error(`forge account refused: ${body.err?.message ?? res.status()}`);
}
/** The fake forge's request log (never a token). */
export async function forgeRequests(request: APIRequestContext): Promise<Array<{ forge: string; method: string; path: string; query: string; authorized: boolean }>> {
  return (await (await request.get(`${harnessHttp}/test/forge/requests`)).json()) as Array<{ forge: string; method: string; path: string; query: string; authorized: boolean }>;
}

/** The fake forge's GitHub token for octocat (`GITHUB_TOKEN` in the harness's default seed). */
export const E2E_GITHUB_TOKEN = 'ghp_FAKE-e2e-octocat';
