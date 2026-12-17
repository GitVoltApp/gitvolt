import { Globe } from 'lucide-react';
import { useEffect, useState, useSyncExternalStore } from 'react';
import { api, errorMessage } from '../../api/client';
import type { NetworkStatus } from '../../api/gen/NetworkStatus';
import type { ProxyMode } from '../../api/gen/ProxyMode';
import { examplePath } from '../../app/osPath';
import { useRuntime } from '../../app/runtime';
import { useAppState } from '../../app/state';
import { confirmAction } from '../../ui/ConfirmDialog';
import { profileField } from '../bindings';
import { selectControl, switchControl } from '../frame/controls';
import { TextField } from '../frame/fields';
import { registerSettings, registerSettingsPage, type SettingsCtx } from '../registry';

const PROXY_MODES: Array<[ProxyMode, string]> = [['environment', 'From the environment'], ['none', 'None'], ['manual', 'Manual']];

/** `http://ada:secret@host` → `http://ada@host` and `secret` (core's `network::split_password`): the user info
 * ends at the last `@`, so a password holding `/`, `?` or `#` still comes out whole. */
export function splitPassword(url: string): [string, string | null] {
  const m = /^([a-z][a-z0-9+.-]*:\/\/)(.*)$/i.exec(url);
  const at = m ? m[2]!.lastIndexOf('@') : -1;
  if (!m || at < 0) return [url, null];
  const userinfo = m[2]!.slice(0, at);
  const colon = userinfo.indexOf(':');
  if (colon < 0) return [url, null];
  const user = userinfo.slice(0, colon);
  return [`${m[1]}${user ? `${user}@` : ''}${m[2]!.slice(at + 1)}`, userinfo.slice(colon + 1)];
}

// --- the status, shared by the page's rows: read on show, when a network setting, the tab or the window focus changes ---
let status: NetworkStatus | null = null;
let statusKey = '';
const listeners = new Set<() => void>();
const subscribe = (cb: () => void) => { listeners.add(cb); return () => { listeners.delete(cb); }; };
const getStatus = () => status;

function useNetworkStatus(ctx: SettingsCtx): NetworkStatus | null {
  const repoId = useRuntime((r) => (ctx.tabId ? r.tabs[ctx.tabId]?.repo?.id ?? null : null));
  const worktree = useRuntime((r) => (ctx.tabId ? r.tabs[ctx.tabId]?.worktree ?? null : null));
  const p = useAppState((s) => s.profile);
  const [focusTick, setFocusTick] = useState(0);
  useEffect(() => {
    const onFocus = () => setFocusTick((n) => n + 1);
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, []);
  const key = JSON.stringify([repoId, worktree, p.id, p.extraGitconfig, p.extraCaFile, p.proxyMode, p.proxyUrl, p.proxyBypass, focusTick]);
  useEffect(() => {
    if (key === statusKey) return;
    statusKey = key;
    api.networkStatus(repoId, repoId === null ? null : worktree ?? ctx.repoPath).then((s) => {
      if (statusKey !== key) return;
      status = s;
      for (const l of [...listeners]) l();
    }, () => {});
  }, [key, repoId, worktree, ctx.repoPath]);
  return useSyncExternalStore(subscribe, getStatus);
}

const Note = ({ text, error }: { text: string; error?: boolean }) => <span className={error ? 'setting-error' : 'setting-desc'} role={error ? 'alert' : undefined}>{text}</span>;

function ExtraCaControl({ ctx }: { ctx: SettingsCtx }) {
  const file = useAppState((s) => s.profile.extraCaFile);
  const s = useNetworkStatus(ctx);
  const count = s?.extraCaCount;
  return (
    <div className="setting-stack">
      <TextField id="extraCaFile" value={file ?? ''} placeholder={examplePath('internal-ca.pem')} onCommit={(v) => useAppState.getState().updateProfile((p) => ({ ...p, extraCaFile: v || null }))} />
      {file && s?.extraCaError && <Note text={s.extraCaError} error />}
      {file && count != null && <Note text={count === 1 ? 'Read: 1 certificate.' : `Read: ${count} certificates.`} />}
    </div>
  );
}

const ProxyModeSelect = selectControl<ProxyMode>('proxyMode', PROXY_MODES);

function ProxyModeControl({ ctx }: { ctx: SettingsCtx }) {
  const mode = useAppState((s) => s.profile.proxyMode);
  const s = useNetworkStatus(ctx);
  return (
    <div className="setting-stack">
      <ProxyModeSelect ctx={ctx} />
      {mode === 'environment' && s && <Note text={s.environmentProxy ? `Now: ${s.environmentProxy}` : "None set in GitVolt's environment."} />}
    </div>
  );
}

const manualOnly = () => useAppState((s) => s.profile.proxyMode) === 'manual';

function ProxyUrlControl({ ctx }: { ctx: SettingsCtx }) {
  const url = useAppState((s) => s.profile.proxyUrl);
  const s = useNetworkStatus(ctx);
  const [error, setError] = useState<string | null>(null);
  const commit = async (typed: string) => {
    setError(null);
    const [bare, password] = splitPassword(typed);
    if (password !== null) {
      try {
        const where = await api.setProxyPassword(password);
        useAppState.getState().updateProfile((p) => ({ ...p, proxyPassword: where }));
      } catch (e) {
        setError(errorMessage(e));
        return;
      }
    }
    useAppState.getState().updateProfile((p) => ({ ...p, proxyUrl: bare || null }));
  };
  const shown = error ?? s?.proxyError ?? null;
  return (
    <div className="setting-stack">
      <TextField id="proxyUrl" value={url ?? ''} placeholder="http://proxy.example.com:3128" onCommit={(v) => void commit(v)} />
      {shown && <Note text={shown} error />}
    </div>
  );
}

/** The password goes to the token store on Enter or blur; the field never shows the saved one. */
function ProxyPasswordControl() {
  const saved = useAppState((s) => s.profile.proxyPassword);
  const [draft, setDraft] = useState('');
  const [error, setError] = useState<string | null>(null);
  const set = async (password: string | null) => {
    setError(null);
    try {
      const where = await api.setProxyPassword(password);
      useAppState.getState().updateProfile((p) => ({ ...p, proxyPassword: where }));
      setDraft('');
    } catch (e) {
      setError(errorMessage(e));
    }
  };
  const remove = async () => {
    const ok = await confirmAction({
      title: 'Remove the proxy password?',
      body: "It's deleted from the keyring. The proxy may then refuse GitVolt's requests.",
      confirmLabel: 'Remove password',
      arm: 'Click again to remove the password',
      danger: true,
    });
    if (ok) await set(null);
  };
  return (
    <div className="setting-stack">
      <form className="inline-form" noValidate onSubmit={(e) => { e.preventDefault(); if (draft) void set(draft); }}>
        <input id="input-proxyPassword" type="password" autoComplete="off" spellCheck={false} value={draft} placeholder={saved ? 'Saved: type a new one to replace it' : 'None'} onChange={(e) => setDraft(e.target.value)} onBlur={() => { if (draft) void set(draft); }} />
        {saved && <button type="button" className="ghost danger" onClick={() => void remove()}>Remove</button>}
      </form>
      {error && <Note text={error} error />}
    </div>
  );
}

function ProxyBypassControl({ ctx }: { ctx: SettingsCtx }) {
  const bypass = useAppState((s) => s.profile.proxyBypass);
  const error = useNetworkStatus(ctx)?.bypassError;
  return (
    <div className="setting-stack">
      <TextField id="proxyBypass" value={bypass ?? ''} placeholder="localhost, .internal.example.com" onCommit={(v) => useAppState.getState().updateProfile((p) => ({ ...p, proxyBypass: v || null }))} />
      {error && <Note text={error} error />}
    </div>
  );
}

/** git's own `http.*` settings, read-only. */
function GitNetworkControl({ ctx }: { ctx: SettingsCtx }) {
  const s = useNetworkStatus(ctx);
  const from = ctx.repoName ? `From ${ctx.repoName}'s git config` : 'From your global git config';
  return (
    <div className="git-identity" data-testid="git-network">
      {s?.git.map((g) => (
        <span key={g.key} className="setting-desc"><code>{g.key}</code>: {g.value ?? 'not set'}</span>
      ))}
      <span className="setting-desc">{from}, with this profile's extra config applied. Change it there, not here.</span>
    </div>
  );
}

const offs = [
  registerSettingsPage({ id: 'network', label: 'Network', scope: 'profile', order: 50, icon: Globe, summary: "The certificates and proxy GitVolt's own requests use. git keeps its own config." }),
  registerSettings([
    {
      id: 'systemCertificates', label: "Use the system's trusted certificates", page: 'network', group: 'Certificates',
      keywords: 'tls https certificate ca trust store root keychain windows certificate store linux bundle internal self-signed',
      description: "• On: GitVolt's own HTTPS (forge APIs, images, update checks) trusts what your system trusts: the Windows certificate store, the macOS Keychain, the Linux CA bundle, plus any extra CA below.\n• Off: only Mozilla's root store, bundled with GitVolt (webpki-roots 1.0.9 of July 2026, 121 certificates), plus any extra CA below.",
      Control: switchControl('systemCertificates'), binding: profileField('systemCertificates', true),
    },
    {
      id: 'extraCaFile', label: 'Extra CA certificates', page: 'network', group: 'Certificates',
      keywords: 'tls ca certificate pem file internal self-signed root custom trust',
      description: "A PEM file with one or more CA certificates to trust as well, either way: your internal CA's.",
      Control: ExtraCaControl, binding: profileField('extraCaFile', null),
    },
    {
      id: 'proxyMode', label: 'Proxy', page: 'network', group: 'Proxy', labelFor: 'group',
      keywords: 'proxy http https socks socks5 environment https_proxy http_proxy all_proxy no_proxy corporate firewall',
      description: "For GitVolt's own requests. From the environment: HTTPS_PROXY, HTTP_PROXY, ALL_PROXY and NO_PROXY, as GitVolt was started with.",
      Control: ProxyModeControl, binding: profileField('proxyMode', 'environment'),
    },
    {
      id: 'proxyUrl', label: 'Proxy URL', page: 'network', group: 'Proxy',
      keywords: 'proxy url host port http https socks4 socks5',
      description: 'http, https, socks4, socks5 or socks5h. A password in it goes to the keyring.',
      Control: ProxyUrlControl, binding: profileField('proxyUrl', null), useShown: manualOnly,
    },
    {
      id: 'proxyPassword', label: 'Proxy password', page: 'network', group: 'Proxy',
      keywords: 'proxy password authentication credentials keyring basic',
      description: "Kept in the system keyring, never in GitVolt's settings files.",
      Control: ProxyPasswordControl, useShown: manualOnly,
    },
    {
      id: 'proxyBypass', label: 'No proxy for', page: 'network', group: 'Proxy',
      keywords: 'no_proxy bypass exceptions direct hosts',
      description: 'Hosts reached directly, comma-separated: a host or IP address (git.example.com, 10.0.0.5), .example.com for its subdomains, or * for all.',
      Control: ProxyBypassControl, binding: profileField('proxyBypass', null), useShown: manualOnly,
    },
    {
      id: 'gitNetwork', label: "git's own network settings", page: 'network', group: 'Git', labelFor: 'group',
      keywords: 'git http.proxy http.sslcainfo http.sslbackend schannel openssl push pull fetch clone certificate',
      description: 'Read-only. Push, pull, fetch and clone run git, which uses its own config, not the settings above.',
      Control: GitNetworkControl,
    },
  ]),
];
import.meta.hot?.dispose(() => offs.forEach((off) => off()));
