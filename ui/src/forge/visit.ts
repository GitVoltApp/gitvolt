import { GitPullRequest, Globe } from 'lucide-react';
import { api, errorMessage } from '../api/client';
import type { ForgeMr } from '../api/gen/ForgeMr';
import type { ForgeKind } from '../api/gen/ForgeKind';
import type { RemotePayload } from '../api/gen/RemotePayload';
import { useRuntime } from '../app/runtime';
import { useAppState } from '../app/state';
import { useToast } from '../ui/toastStore';
import type { PickAction } from '../ui/RefPicker';
import type { PaletteEntry } from '../palette/search';
import { forgeName, mrName, mrNoun, mrRef } from './labels';
import { forgeOf, mrForUpstream } from './mrStore';
import { openMrView } from './poll';
import { branchUrl, projectRemote, repoUrl } from './urls';

// "Open in GitLab" (the forge's name): a remote's project page and the current branch's page, the URLs the Forge
// link rows build (no request: the core's openUrl opens them), and the branch's MR/PR.

/** A remote's project page on its forge. */
export interface RemotePage { remote: string; url: string; forge: string }

/** Each remote with a project page (a known forge), in the repository's order (origin first). */
export function remotePages(tabId: string): RemotePage[] {
  const remotes = useRuntime.getState().tabs[tabId]?.info?.remotes ?? [];
  const overrides = useAppState.getState().profile.hostOverrides;
  return remotes.flatMap((r) => {
    const p = projectRemote([r as RemotePayload], overrides);
    const url = p ? repoUrl(p) : null;
    return p && url ? [{ remote: r.name, url, forge: forgeName(p.hostKind as ForgeKind) }] : [];
  });
}

/** Why the current branch has no page to open, when it has no known upstream (the Forge link's hint). */
export const NO_UPSTREAM = 'The branch has no known upstream';
/** …or its upstream's remote isn't on a known forge. */
export const NO_FORGE = "The branch's upstream remote has no web page";

/** The checked-out branch's page on its upstream's forge, or why there's none; `null` off a branch. */
export function branchPage(tabId: string): { url: string; tooltip: string; forge: string } | { reason: string } | null {
  const rt = useRuntime.getState().tabs[tabId];
  const head = rt?.sidebar?.locals.find((l) => l.isHead);
  if (!head) return null;
  if (!head.upstream || head.gone) return { reason: NO_UPSTREAM };
  // The longest remote name the upstream starts with: a remote's name may hold a `/`.
  const remote = (rt?.info?.remotes ?? [])
    .filter((r) => head.upstream!.startsWith(`refs/remotes/${r.name}/`))
    .sort((a, b) => b.name.length - a.name.length)[0];
  if (!remote) return { reason: NO_UPSTREAM };
  const branch = head.upstream.slice(`refs/remotes/${remote.name}/`.length);
  const p = projectRemote([remote as RemotePayload], useAppState.getState().profile.hostOverrides);
  const url = p ? branchUrl(p, branch) : null;
  const forge = p ? forgeName(p.hostKind as ForgeKind) : '';
  return p && url ? { url, forge, tooltip: `Open the branch's page on ${forge} in the browser (${remote.name}/${branch})` } : { reason: NO_FORGE };
}

/** The checked-out branch's MR/PR the app knows of (by its upstream), with its forge's kind. */
export function branchMr(tabId: string): { mr: ForgeMr; kind: ForgeKind } | null {
  const head = useRuntime.getState().tabs[tabId]?.sidebar?.locals.find((l) => l.isHead);
  const f = forgeOf(tabId);
  const mr = head && f.kind ? mrForUpstream(f, head.upstream) : null;
  return mr && f.kind ? { mr, kind: f.kind } : null;
}

/** Opens `url` in the browser (the core's openUrl); a failure shows as a toast. */
export function visit(url: string): void {
  api.openUrl(url).catch((e: unknown) => useToast.getState().show(errorMessage(e)));
}

/** The branch picker's rows under its list: Open branch in GitLab (greyed, saying why, without
 * a page), and Open MR !N when the branch has one. Nothing off a branch. */
export function branchActions(tabId: string): PickAction[] {
  const page = branchPage(tabId);
  if (!page) return [];
  const out: PickAction[] = ['url' in page
    ? { id: 'branch.visit', label: `Open branch in ${page.forge}`, icon: Globe, tooltip: page.tooltip, run: () => visit(page.url) }
    : { id: 'branch.visit', label: 'Open branch in browser', icon: Globe, tooltip: page.reason, run: () => {}, disabledReason: page.reason }];
  const m = branchMr(tabId);
  if (m) {
    const ref = mrRef(m.kind, m.mr.number);
    out.push({ id: 'branch.openMr', label: `Open ${mrNoun(m.kind)} ${ref}`, icon: GitPullRequest, tooltip: `Show ${mrName(m.kind).toLowerCase()} ${ref} (${m.mr.title}) in GitVolt`, run: () => openMrView(tabId, m.mr.number) });
  }
  return out;
}

/** A remote's open row's label: `Open in GitLab`, or with several remotes `Open 'origin' in GitLab`. */
export const openRemoteLabel = (remote: string, forge: string, several: boolean) => (several ? `Open '${remote}' in ${forge}` : `Open in ${forge}`);

/** The palette's choices for "Open repository on its forge…": one per remote with a page. */
export function remotePageEntries(tabId: string): PaletteEntry[] {
  return remotePages(tabId).map((p) => ({ id: `remote:${p.remote}`, group: 'choice', label: openRemoteLabel(p.remote, p.forge, true), detail: p.url, run: () => visit(p.url) }));
}
