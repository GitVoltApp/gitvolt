// Branches and tags (write/branch.rs, write/branch_delete.rs, integrate.rs's FastForwardIntent,
// write/tags.rs): refs moved by CAS, `branch.<name>.*` edited as git edits it, journaled as the core
// journals them. The remote legs of a delete are a push (engine/remote/sync.ts).
import type { BulkDeleteOutcome } from '../../api/gen/BulkDeleteOutcome';
import type { BulkDeleteResult } from '../../api/gen/BulkDeleteResult';
import type { DeleteCheck } from '../../api/gen/DeleteCheck';
import type { DeleteOutcome } from '../../api/gen/DeleteOutcome';
import type { LocalBranchRef } from '../../api/gen/LocalBranchRef';
import type { IntegrateOutcome } from '../../api/gen/IntegrateOutcome';
import type { RemoteBranchRef } from '../../api/gen/RemoteBranchRef';
import { branchNameError } from '../../branches/branchName';
import type { HandlerTable } from '../transport';
import { asGbError } from '../engine/errors';
import { relation, revParse } from '../engine/read/revs';
import { demoOf, fail, readRepoOf, type ReadRepo } from '../engine/read/seam';
import { readRaw } from '../engine/read/trees';
import { listWorktrees, worktreeOf } from '../engine/read/worktrees';
import { deleteRemoteBranch, deleteRemoteTag } from '../engine/remote/sync';
import { remoteFor } from '../engine/remotes';
import type { DemoRepo } from '../engine/repo';
import { checkedOutElsewhere, displayWorktree } from '../engine/write/checkedOut';
import { branchConfig, configChanges, removeBranchSection, renameBranchSection, setConfigValues } from '../engine/write/config';
import { twoWayMove } from '../engine/write/move';
import { cleanupStrip, writeTagObject } from '../engine/write/objects';
import { readRef, refMoved, setHead, shortRef } from '../engine/write/refs';
import { runWrite, type WriteCx, type WriteIntent } from '../engine/write/run';
import { opHandle } from '../engine/writeSeam';
import { upstreamOf } from './commit';

export const heads = (name: string): string => `refs/heads/${name}`;
const tagRef = (name: string) => `refs/tags/${name}`;
/** The branch rules said of a tag (names::tag_name_error; the UI's tagName.ts reads the app's store). */
export const tagNameError = (name: string): string | null => branchNameError(name)?.replaceAll('branch', 'tag') ?? null;

/** A full commit id in this repository, as `create branch` and `create tag` take it. */
async function commitId(cx: { wt: { repo: Parameters<typeof readRaw>[0] } }, given: string): Promise<string> {
  if (!/^[0-9a-fA-F]{40}$/.test(given)) fail('InvalidInput', `not an object id: ${given}`);
  const oid = given.toLowerCase();
  if ((await readRaw(cx.wt.repo, oid))?.type !== 'commit') fail('InvalidInput', `${given} isn't a commit in this repository`);
  return oid;
}

export async function upstreamFor(demo: DemoRepo, startRef: string | null): Promise<string | null> {
  if (startRef === null) return null;
  const setting = ((await demo.config('branch.autoSetupMerge')) ?? '').trim().toLowerCase();
  const tracks = setting === 'false' ? false : setting === 'always' ? startRef.startsWith('refs/remotes/') || startRef.startsWith('refs/heads/') : startRef.startsWith('refs/remotes/');
  return tracks ? startRef : null;
}

/** `branch.<name>.remote` and `.merge` for an upstream; null when a remote-tracking ref belongs
 *  to no configured remote. */
export async function upstreamKeys(demo: DemoRepo, up: string): Promise<{ remote: string; merge: string } | null> {
  if (!up.startsWith('refs/remotes/')) return { remote: '.', merge: up };
  const rest = up.slice('refs/remotes/'.length);
  const r = remoteFor(rest, (await demo.remotes()).map((x) => x.name));
  return r === null ? null : { remote: r, merge: `refs/heads/${rest.slice(r.length + 1)}` };
}

/** `upstreamKeys`, refused as git refuses an upstream it can't name. */
export async function upstreamKeysOrFail(demo: DemoRepo, up: string): Promise<{ remote: string; merge: string }> {
  return (await upstreamKeys(demo, up)) ?? fail('InvalidInput', `the requested upstream branch '${shortRef(up)}' does not exist`);
}

export function writeUpstreamKeys(demo: DemoRepo, branch: string, keys: { remote: string; merge: string }): void {
  setConfigValues(demo, `branch.${branch}.remote`, [keys.remote]);
  setConfigValues(demo, `branch.${branch}.merge`, [keys.merge]);
}

export async function writeUpstream(demo: DemoRepo, branch: string, up: string): Promise<void> {
  writeUpstreamKeys(demo, branch, await upstreamKeysOrFail(demo, up));
}

function createBranch(name: string, start: string, startRef: string | null, checkout: boolean, confirmAutostash: boolean): WriteIntent<null> {
  return {
    kind: 'branch',
    label: () => `create branch ${name}`,
    undo: () => (checkout ? 'switch' : 'moveRefs'),
    refs: () => (branchNameError(name) ? [] : [heads(name)]),
    confirm: { autostash: confirmAutostash },
    plan: async (pre) => {
      const why = branchNameError(name);
      if (why) fail('InvalidInput', why);
      if (pre.before.refs.get(heads(name))) fail('InvalidInput', `A branch named ${name} already exists`);
      await commitId(pre, start);
      // A checkout that moves the worktree autostashes on overlap.
      const moves = checkout && pre.before.head.oid !== start.toLowerCase();
      return moves ? { autostash: { rule: { kind: 'overlap' }, target: start.toLowerCase(), op: `checkout ${name}`, targetName: name } } : {};
    },
    run: async (cx) => {
      const oid = start.toLowerCase();
      const demo = cx.wt.demo;
      // The move first: it checks the whole tree before writing, so a refusal leaves no branch behind.
      if (checkout && cx.before.head.oid !== oid) await twoWayMove(cx.wt, cx.before.head.oid, oid, 'checkout');
      cx.cas([{ name: heads(name), old: null, new: oid }]);
      cx.touch('refs');
      const up = await upstreamFor(demo, startRef);
      if (up !== null) {
        const before = branchConfig(demo, name);
        await writeUpstream(demo, name, up);
        cx.recordConfig(configChanges(before, branchConfig(demo, name)));
        cx.command('branch', `--set-upstream-to=${up}`, name);
      }
      if (checkout) {
        for (const k of ['head', 'index', 'worktree'] as const) cx.touch(k);
        setHead(cx.wt, { branch: name });
        cx.command('switch', '--no-guess', name);
      }
      return null;
    },
  };
}

export async function renameBranchRefs(cx: WriteCx, from: string, to: string): Promise<void> {
  const demo = cx.wt.demo;
  const oid = readRef(demo, heads(from));
  if (oid === null) fail('NotFound', `No branch ${from}`);
  // Delete first: `feature` → `feature/x` is a rename git allows.
  cx.cas([{ name: heads(from), old: oid, new: null }]);
  cx.cas([{ name: heads(to), old: null, new: oid }]);
  renameBranchSection(demo, from, to);
  for (const w of await listWorktrees(cx.wt.repo)) if (w.branch === heads(from)) demo.fs.writeFileSync(`${w.gitdir}/HEAD`, `ref: refs/heads/${to}\n`);
  const log = `${demo.gitdir}/logs/refs/heads/${from}`;
  if (demo.fs.existsSync(log, false)) {
    const target = `${demo.gitdir}/logs/refs/heads/${to}`;
    demo.fs.mkdirpSync(target.slice(0, target.lastIndexOf('/')));
    demo.fs.writeFileSync(target, demo.fs.readFileSync(log) as Uint8Array);
    demo.fs.unlinkSync(log);
  }
  for (const k of ['refs', 'config', 'head'] as const) cx.touch(k);
  cx.command('branch', '-m', from, to);
}

function renameBranch(from: string, to: string): WriteIntent<null> {
  return {
    kind: 'branch',
    label: () => `rename branch ${from} to ${to}`,
    undo: () => 'rename',
    refs: () => (branchNameError(to) || branchNameError(from) ? [] : [heads(from), heads(to)]),
    plan: async (pre) => {
      const why = branchNameError(to);
      if (why) fail('InvalidInput', why);
      if (!pre.before.refs.get(heads(from))) fail('NotFound', `No branch ${from}`);
      if (pre.before.refs.get(heads(to))) fail('InvalidInput', `A branch named ${to} already exists`);
      return {};
    },
    run: async (cx) => {
      await renameBranchRefs(cx, from, to);
      return null;
    },
  };
}

function setUpstream(branch: string, upstream: { remote: string; branch: string } | null): WriteIntent<null> {
  return {
    kind: 'branch',
    label: () => `set upstream of ${branch}`,
    undo: () => null,
    plan: async (pre) => {
      const why = branchNameError(branch);
      if (why) fail('InvalidInput', why);
      if (readRef(pre.wt.demo, heads(branch)) === null) fail('NotFound', `No branch ${branch}`);
      if (upstream) {
        const bad = branchNameError(upstream.branch);
        if (bad) fail('InvalidInput', bad);
        const names = (await pre.wt.demo.remotes()).map((r) => r.name);
        if (upstream.remote.startsWith('-') || !names.includes(upstream.remote)) fail('NotFound', `No remote ${upstream.remote}`);
      }
      return {};
    },
    run: async (cx) => {
      const demo = cx.wt.demo;
      cx.touch('config');
      if (upstream === null) {
        setConfigValues(demo, `branch.${branch}.remote`, []);
        setConfigValues(demo, `branch.${branch}.merge`, []);
        cx.command('branch', '--unset-upstream', '--', branch);
        return null;
      }
      // An existing tracking ref, or a branch the next push creates: the same two keys.
      setConfigValues(demo, `branch.${branch}.remote`, [upstream.remote]);
      setConfigValues(demo, `branch.${branch}.merge`, [`refs/heads/${upstream.branch}`]);
      cx.command('branch', `--set-upstream-to=refs/remotes/${upstream.remote}/${upstream.branch}`, '--', branch);
      return null;
    },
  };
}

/** A failure of the local part after the remote one went: it says what's already gone. */
function afterRemote(e: unknown, gone: string | null, what: string): never {
  const err = asGbError(e);
  throw gone === null ? err : { ...err, message: `Deleted ${gone}; deleting the ${what} failed: ${err.message}` };
}

/** Local, remote or both (branch_delete.rs): the remote first, its lease the tracking oid the UI
 *  showed, outside the write lock; a Both puts the push's Barrier below its own entry. */
function deleteBranch(branch: string, local: boolean, remote: RemoteBranchRef | null, force: boolean): WriteIntent<DeleteOutcome> {
  const full = heads(branch);
  const shown = remote && `${remote.remote}/${remote.branch}`;
  let unmerged: { into: string; commits: number } | null = null;
  return {
    kind: local ? 'branch' : 'push',
    label: () => (shown === null ? `delete branch ${branch}` : local ? `delete branch ${branch} and ${shown}` : `delete ${shown}`),
    undo: () => (local ? 'moveRefs' : 'barrier'),
    refs: () => (local ? [full] : []),
    plan: async (pre) => {
      if (!local && remote === null) fail('InvalidInput', 'Nothing to delete');
      if (remote !== null) {
        const tracking = `refs/remotes/${remote.remote}/${remote.branch}`;
        if (readRef(pre.wt.demo, tracking) !== remote.lease) throw refMoved(tracking);
      }
      if (!local) return {};
      const tip = pre.before.refs.get(full) ?? null;
      if (tip === null) fail('NotFound', 'No local branch');
      const all = await listWorktrees(pre.wt.repo);
      const w = all.find((x) => x.branch === full);
      if (w) {
        if (w.path === pre.wt.root) fail('InvalidInput', `${branch} is checked out`);
        throw checkedOutElsewhere(branch, displayWorktree(all.find((m) => m.isMain)?.path ?? pre.wt.repo.dir, w.path));
      }
      if (!force) {
        // Its upstream, unless that's being deleted too; else HEAD.
        const up = remote !== null ? null : await upstreamOf(pre.wt.demo, branch);
        const upOid = up === null ? null : readRef(pre.wt.demo, up);
        const intoOid = upOid ?? pre.before.head.oid;
        if (intoOid === null) fail('NotFound', `bad revision '${up ?? 'HEAD'}..${full}'`); // rev-list on an unborn HEAD
        const commits = (await relation(pre.wt.repo, tip, intoOid))[0];
        if (commits > 0) {
          const head = pre.before.head;
          unmerged = { into: upOid !== null ? shortRef(up!) : (head.branch ?? head.oid?.slice(0, 7) ?? 'HEAD'), commits };
        }
      }
      return {};
    },
    run: async (cx) => {
      if (unmerged) return { status: 'unmerged', branch, into: unmerged.into, commits: unmerged.commits };
      const demo = cx.wt.demo;
      if (remote !== null) {
        await cx.network(() => deleteRemoteBranch(cx.ctx, demo, remote.remote, remote.branch, { lease: remote.lease, op: opHandle(cx.ctx, cx.op) }));
        cx.touch('refs');
        if (local) {
          cx.barrierBelow(`delete ${shown}`, 'push');
          cx.setNote(`${shown} stays deleted`);
        }
      }
      if (!local) return { status: 'deleted' };
      try {
        const before = branchConfig(demo, branch);
        cx.cas([{ name: full, old: cx.before.refs.get(full) ?? null, new: null }]);
        cx.touch('refs');
        if (before.size > 0) {
          removeBranchSection(demo, branch);
          cx.recordConfig(configChanges(before, new Map()));
          cx.command('config', '--local', '--remove-section', `branch.${branch}`);
        }
      } catch (e) {
        afterRemote(e, shown, 'local branch');
      }
      return { status: 'deleted' };
    },
  };
}

// --- bulk delete (branch_delete/bulk.rs) ---
/** The trunk names, never deleted in bulk, with or without a remote that says so. */
const TRUNKS = ['main', 'master', 'trunk'];

/** What `refs/remotes/<remote>/HEAD` names. */
function remoteDefault(demo: DemoRepo, remote: string): string | null {
  try {
    const text = String(demo.fs.readFileSync(`${demo.gitdir}/refs/remotes/${remote}/HEAD`, 'utf8')).trim();
    const prefix = `ref: refs/remotes/${remote}/`;
    return text.startsWith(prefix) ? text.slice(prefix.length) : null;
  } catch {
    return null;
  }
}

/** A trunk name, or what a remote's HEAD names (`remote`'s, else any remote's). */
async function isDefault(demo: DemoRepo, remote: string | null, branch: string): Promise<boolean> {
  if (TRUNKS.includes(branch)) return true;
  const names = remote !== null ? [remote] : (await demo.remotes()).map((r) => r.name);
  return names.some((r) => remoteDefault(demo, r) === branch);
}

const skipped = (why: string): DeleteCheck => ({ status: 'skipped', why });

/** Each local branch's check (bulk.rs `check_locals`): merged into its upstream, unless that goes too, else into HEAD. */
async function checkLocals(repo: ReadRepo, demo: DemoRepo, here: string, head: { branch: string | null; oid: string | null }, names: string[], gone: Set<string>): Promise<{ branch: string; oid: string | null; check: DeleteCheck }[]> {
  const all = await listWorktrees(repo);
  const main = all.find((m) => m.isMain)?.path ?? repo.dir;
  const out = [];
  for (const name of names) {
    const full = heads(name);
    const tip = readRef(demo, full);
    const w = all.find((x) => x.branch === full);
    let check: DeleteCheck;
    if (tip === null) check = skipped('not found');
    else if (w) check = skipped(w.path === here ? 'checked out' : `checked out in ${displayWorktree(main, w.path)}`);
    else if (await isDefault(demo, null, name)) check = skipped('default branch');
    else {
      const up = await upstreamOf(demo, name);
      const into = up !== null && !gone.has(up) ? up : null;
      const intoOid = into !== null ? readRef(demo, into) : head.oid;
      const commits = intoOid === null ? 0 : (await relation(repo, tip, intoOid))[0];
      check = commits === 0 ? { status: 'ok' } : { status: 'unmerged', into: into !== null ? shortRef(into) : head.branch ?? head.oid?.slice(0, 7) ?? 'HEAD', commits };
    }
    out.push({ branch: name, oid: tip, check });
  }
  return out;
}

const branchesWord = (n: number) => `${n} ${n === 1 ? 'branch' : 'branches'}`;
const remoteWord = (n: number) => `${n} remote ${n === 1 ? 'branch' : 'branches'}`;

/** Several branches at once (bulk.rs `DeleteBranches`): the remote ones first (a Barrier), then each local one's CAS; one entry. */
function deleteBranches(locals: LocalBranchRef[], remotes: RemoteBranchRef[], unmerged: boolean): WriteIntent<BulkDeleteOutcome> {
  const left = new Map<string, string>();
  return {
    kind: locals.length ? 'branch' : 'push',
    label: () => (remotes.length === 0 ? `delete ${branchesWord(locals.length)}` : locals.length === 0 ? `delete ${remoteWord(remotes.length)}` : `delete ${branchesWord(locals.length)} and ${remoteWord(remotes.length)}`),
    undo: () => (locals.length ? 'moveRefs' : 'barrier'),
    refs: () => locals.map((l) => heads(l.branch)),
    plan: async (pre) => {
      if (locals.length === 0 && remotes.length === 0) fail('InvalidInput', 'Nothing to delete');
      const gone = new Set(remotes.map((r) => `refs/remotes/${r.remote}/${r.branch}`));
      const head = pre.before.head;
      for (const c of await checkLocals(pre.wt.repo, pre.wt.demo, pre.wt.root, { branch: head.branch, oid: head.oid }, locals.map((l) => l.branch), gone)) {
        if (c.check.status === 'skipped') left.set(c.branch, c.check.why);
        else if (c.check.status === 'unmerged' && !unmerged) left.set(c.branch, `not merged: ${c.check.commits} ${c.check.commits === 1 ? 'commit' : 'commits'} not in ${c.check.into}`);
      }
      return {};
    },
    run: async (cx) => {
      const demo = cx.wt.demo;
      const results: BulkDeleteResult[] = [];
      let pushed = 0;
      for (const r of remotes) {
        if (await isDefault(demo, r.remote, r.branch)) {
          results.push({ branch: r.branch, remote: r.remote, status: 'skipped', message: 'default branch' });
          continue;
        }
        try {
          await cx.network(() => deleteRemoteBranch(cx.ctx, demo, r.remote, r.branch, { lease: r.lease, op: opHandle(cx.ctx, cx.op) }));
          pushed += 1;
          results.push({ branch: r.branch, remote: r.remote, status: 'deleted', message: null });
        } catch (e) {
          results.push({ branch: r.branch, remote: r.remote, status: 'failed', message: asGbError(e).message });
        }
        cx.touch('refs');
      }
      if (pushed > 0 && locals.length > 0) {
        cx.barrierBelow(`delete ${remoteWord(pushed)}`, 'push');
        cx.setNote(`${remoteWord(pushed)} ${pushed === 1 ? 'stays' : 'stay'} deleted`);
      }
      for (const l of locals) {
        const why = left.get(l.branch);
        if (why !== undefined) {
          results.push({ branch: l.branch, remote: null, status: 'skipped', message: why });
          continue;
        }
        try {
          const before = branchConfig(demo, l.branch);
          cx.cas([{ name: heads(l.branch), old: l.oid, new: null }]);
          cx.touch('refs');
          if (before.size > 0) {
            removeBranchSection(demo, l.branch);
            cx.recordConfig(configChanges(before, new Map()));
            cx.command('config', '--local', '--remove-section', `branch.${l.branch}`);
          }
          results.push({ branch: l.branch, remote: null, status: 'deleted', message: null });
        } catch (e) {
          results.push({ branch: l.branch, remote: null, status: 'failed', message: asGbError(e).message });
        }
      }
      return { results };
    },
  };
}

function fastForward(branch: string, to: string): WriteIntent<IntegrateOutcome> {
  const name = heads(branch);
  return {
    kind: 'branch',
    label: () => `fast-forward ${branch} to ${shortRef(to)}`,
    undo: () => 'moveRefs',
    refs: () => [name],
    run: async (cx) => {
      const w = (await listWorktrees(cx.wt.repo)).find((x) => x.branch === name);
      if (w) fail('InvalidInput', `${branch} is checked out in ${w.path}`);
      const target = await revParse(cx.wt.repo, to, cx.wt.root);
      const old = cx.before.refs.get(name) ?? null;
      if (old === null) fail('NotFound', `${branch} doesn't exist`);
      if (old === target) return { status: 'upToDate' };
      const [commits, missing] = await relation(cx.wt.repo, target, old);
      if (missing > 0) fail('NonFastForward', `${branch} has commits ${shortRef(to)} doesn't have`);
      cx.cas([{ name, old, new: target }]);
      cx.touch('refs');
      return { status: 'done', commits, fastForward: true };
    },
  };
}

function createTag(name: string, target: string, message: string | null): WriteIntent<null> {
  return {
    kind: 'branch',
    label: () => `create tag ${name}`,
    undo: () => 'moveRefs',
    staging: 'keep',
    refs: () => (tagNameError(name) ? [] : [tagRef(name)]),
    plan: async (pre) => {
      const why = tagNameError(name);
      if (why) fail('InvalidInput', why);
      if (pre.before.refs.get(tagRef(name))) fail('InvalidInput', `A tag named ${name} already exists`);
      if (message !== null && message.trim() === '') fail('InvalidInput', 'Enter a tag message');
      await commitId(pre, target);
      return {};
    },
    run: async (cx) => {
      const oid = target.toLowerCase();
      if (message === null) cx.cas([{ name: tagRef(name), old: null, new: oid }]);
      else {
        const tag = await writeTagObject(cx.wt.repo, { object: oid, name, tagger: cx.ident(), message: cleanupStrip(`${message.trimEnd()}\n`) });
        cx.cas([{ name: tagRef(name), old: null, new: tag }]);
        cx.command('tag', '-a', '-F', '-', '--', name, oid);
      }
      cx.touch('refs');
      return null;
    },
  };
}

/** Local, remote (`git push <remote> :refs/tags/<t>`, outside the write lock) or both, the remote
 *  first (tags.rs `DeleteTag`). */
function deleteTag(name: string, local: boolean, remote: string | null): WriteIntent<null> {
  return {
    kind: local ? 'branch' : 'push',
    label: () => (remote === null ? `delete tag ${name}` : local ? `delete tag ${name} here and from ${remote}` : `delete tag ${name} from ${remote}`),
    undo: () => (local ? 'moveRefs' : 'barrier'),
    staging: 'keep',
    refs: () => (local ? [tagRef(name)] : []),
    plan: async (pre) => {
      if (!local && remote === null) fail('InvalidInput', 'Nothing to delete');
      if (local && !pre.before.refs.get(tagRef(name))) fail('NotFound', `No tag ${name}`);
      return {};
    },
    run: async (cx) => {
      if (remote !== null) {
        await cx.network(() => deleteRemoteTag(cx.ctx, cx.wt.demo, remote, name, { op: opHandle(cx.ctx, cx.op) }));
        cx.touch('refs');
        if (local) {
          cx.barrierBelow(`delete tag ${name} from ${remote}`, 'push');
          cx.setNote(`${name} stays deleted from ${remote}`);
        }
      }
      if (!local) return null;
      try {
        cx.cas([{ name: tagRef(name), old: cx.before.refs.get(tagRef(name)) ?? null, new: null }]);
      } catch (e) {
        afterRemote(e, remote === null ? null : `${name} from ${remote}`, 'local tag');
      }
      cx.touch('refs');
      return null;
    },
  };
}

export const branchHandlers: Pick<HandlerTable, 'createBranch' | 'renameBranch' | 'setUpstream' | 'deleteBranch' | 'branchDeletePlan' | 'deleteBranches' | 'fastForward' | 'createTag' | 'deleteTag'> = {
  createBranch: async ({ repo, worktree, name, start, startRef, checkout, expect, confirmAutostash }, ctx) =>
    runWrite(ctx, repo, worktree, expect, createBranch(name, start, startRef ?? null, checkout, confirmAutostash ?? false)),
  renameBranch: async ({ repo, worktree, from, to, expect }, ctx) => runWrite(ctx, repo, worktree, expect, renameBranch(from, to)),
  setUpstream: async ({ repo, worktree, branch, upstream }, ctx) => runWrite(ctx, repo, worktree, { head: null, refs: {} }, setUpstream(branch, upstream)),
  deleteBranch: async ({ repo, worktree, branch, local, remote, force, expect }, ctx) => runWrite(ctx, repo, worktree, expect, deleteBranch(branch, local, remote, force)),
  // bulk.rs `plan`: nothing changes.
  branchDeletePlan: async ({ repo: id, worktree, locals, remotes }, ctx) => {
    const repo = readRepoOf(ctx, id);
    const demo = demoOf(repo);
    const here = await worktreeOf(repo, worktree);
    const head = { branch: here.branch?.startsWith('refs/heads/') ? here.branch.slice('refs/heads/'.length) : null, oid: here.head };
    const gone = new Set(remotes.map((r) => `refs/remotes/${r.remote}/${r.branch}`));
    const planned = await checkLocals(repo, demo, here.path, head, locals, gone);
    const out = [];
    for (const r of remotes) {
      const lease = readRef(demo, `refs/remotes/${r.remote}/${r.branch}`);
      const check: DeleteCheck = lease === null ? skipped('not found') : (await isDefault(demo, r.remote, r.branch)) ? skipped('default branch') : { status: 'ok' };
      out.push({ remote: r.remote, branch: r.branch, lease, check });
    }
    return { locals: planned, remotes: out };
  },
  deleteBranches: async ({ repo, worktree, locals, remotes, unmerged }, ctx) => runWrite(ctx, repo, worktree, { head: null, refs: {} }, deleteBranches(locals, remotes, unmerged ?? false)),
  fastForward: async ({ repo, worktree, branch, to, expect }, ctx) => runWrite(ctx, repo, worktree, expect, fastForward(branch, to)),
  createTag: async ({ repo, worktree, name, target, message }, ctx) => runWrite(ctx, repo, worktree, { head: null, refs: {} }, createTag(name, target, message ?? null)),
  deleteTag: async ({ repo, worktree, name, local, remote }, ctx) => runWrite(ctx, repo, worktree, { head: null, refs: {} }, deleteTag(name, local, remote ?? null)),
};
