import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const networkStatus = vi.fn();
const setProxyPassword = vi.fn();
vi.mock('../../api/client', () => ({
  api: {
    saveSettings: vi.fn(async () => null), saveProfile: vi.fn(async () => null),
    networkStatus: (...a: unknown[]) => networkStatus(...a), setProxyPassword: (...a: unknown[]) => setProxyPassword(...a),
  },
  errorMessage: (e: unknown) => (e instanceof Error ? e.message : String(e)),
}));

const { splitPassword } = await import('./network');
const { EMPTY_PROFILE, useAppState } = await import('../../app/state');
const { useRuntime } = await import('../../app/runtime');
const { settingDef, settingsPage } = await import('../registry');

const CTX = { repoPath: '/r/orbital', repoName: 'orbital', tabId: 't1' };
const STATUS = {
  extraCaError: null, extraCaCount: 2, proxyError: null, bypassError: null, environmentProxy: 'HTTPS_PROXY: http://***@proxy.example.com:3128',
  git: [{ key: 'http.proxy', value: null }, { key: 'http.sslCAInfo', value: '/etc/ssl/internal-ca.pem' }],
};

function renderRow(id: string) {
  const Control = settingDef(id)!.Control!;
  return render(<Control ctx={CTX} />);
}

beforeEach(() => {
  networkStatus.mockReset().mockResolvedValue(STATUS);
  setProxyPassword.mockReset();
  useAppState.setState({ profile: { ...EMPTY_PROFILE, id: 'work', name: 'Work' } });
  useRuntime.setState({ tabs: { t1: { status: 'ready', error: null, repo: { id: 7, name: 'orbital', path: '/r/orbital' } as never, graph: null, info: null, lastFetchAt: 0, fetchSkipped: null, limit: null, worktree: '/r/orbital', sidebar: null } as never } });
});

describe('Settings › Network', () => {
  it('is a profile page with its settings in their groups, defaulting to the system store and the environment', () => {
    expect(settingsPage('network')).toMatchObject({ label: 'Network', scope: 'profile' });
    expect(['systemCertificates', 'extraCaFile'].map((id) => settingDef(id)?.group)).toEqual(['Certificates', 'Certificates']);
    expect(['proxyMode', 'proxyUrl', 'proxyPassword', 'proxyBypass'].map((id) => settingDef(id)?.group)).toEqual(['Proxy', 'Proxy', 'Proxy', 'Proxy']);
    expect(settingDef('systemCertificates')!.binding!(CTX)!.defaultValue).toBe(true);
    expect(settingDef('proxyMode')!.binding!(CTX)!.defaultValue).toBe('environment');
  });

  it('a password comes out of a proxy URL', () => {
    expect(splitPassword('http://ada:s3cret@proxy.example.com:3128')).toEqual(['http://ada@proxy.example.com:3128', 's3cret']);
    expect(splitPassword('socks5://:pw@proxy.example.com')).toEqual(['socks5://proxy.example.com', 'pw']);
    expect(splitPassword('http://ada@proxy.example.com')).toEqual(['http://ada@proxy.example.com', null]);
    for (const pw of ['pa/ss', 'pa?ss', 'pa#ss', 'p@ss/w?rd#']) expect(splitPassword(`http://ada:${pw}@proxy.example.com:3128`)).toEqual(['http://ada@proxy.example.com:3128', pw]);
  });

  it('the manual proxy rows show only with the manual proxy', () => {
    const shown = () => ['proxyUrl', 'proxyPassword', 'proxyBypass'].filter((id) => settingDef(id)!.useShown!(CTX));
    const { result } = { result: { current: [] as string[] } };
    function Probe() { result.current = shown(); return null; }
    const { rerender } = render(<Probe />);
    expect(result.current).toEqual([]);
    act(() => useAppState.getState().updateProfile((p) => ({ ...p, proxyMode: 'manual' })));
    rerender(<Probe />);
    expect(result.current).toEqual(['proxyUrl', 'proxyPassword', 'proxyBypass']);
  });

  it("shows the extra CA file's count or its error, the environment's proxy, and git's own values", async () => {
    useAppState.getState().updateProfile((p) => ({ ...p, extraCaFile: '/etc/internal-ca.pem' }));
    renderRow('extraCaFile');
    expect(await screen.findByText('Read: 2 certificates.')).toBeInTheDocument();
    renderRow('proxyMode');
    expect(await screen.findByText('Now: HTTPS_PROXY: http://***@proxy.example.com:3128')).toBeInTheDocument();
    renderRow('gitNetwork');
    expect(screen.getByTestId('git-network')).toHaveTextContent('http.proxy: not set');
    expect(screen.getByTestId('git-network')).toHaveTextContent('http.sslCAInfo: /etc/ssl/internal-ca.pem');
    expect(screen.getByText(/From orbital's git config, with this profile's extra config applied/)).toBeInTheDocument();
    expect(networkStatus).toHaveBeenCalledWith(7, '/r/orbital');
  });

  it('a bad extra CA file shows its error', async () => {
    networkStatus.mockResolvedValue({ ...STATUS, extraCaCount: null, extraCaError: "/ca.pem isn't a valid PEM file: a certificate isn't base64" });
    useAppState.getState().updateProfile((p) => ({ ...p, extraCaFile: '/ca.pem' }));
    renderRow('extraCaFile');
    expect(await screen.findByRole('alert')).toHaveTextContent("/ca.pem isn't a valid PEM file: a certificate isn't base64");
  });

  it('a bypass entry the core refuses shows its error', async () => {
    const error = 'GitVolt can\'t use "10." in No proxy for: use a host or IP address (git.example.com, 10.0.0.5), .example.com for its subdomains, or * for all';
    networkStatus.mockResolvedValue({ ...STATUS, bypassError: error });
    useAppState.getState().updateProfile((p) => ({ ...p, proxyMode: 'manual', proxyBypass: '10.' }));
    renderRow('proxyBypass');
    expect(await screen.findByRole('alert')).toHaveTextContent(error);
  });

  it('a password typed into the proxy URL goes to the keyring, and only the rest is kept', async () => {
    setProxyPassword.mockResolvedValue('keyring');
    useAppState.getState().updateProfile((p) => ({ ...p, proxyMode: 'manual' }));
    renderRow('proxyUrl');
    const box = screen.getByPlaceholderText('http://proxy.example.com:3128');
    fireEvent.change(box, { target: { value: 'http://ada:FAKE-pw@proxy.example.com:3128' } });
    fireEvent.submit(box.closest('form')!);
    await waitFor(() => expect(useAppState.getState().profile.proxyUrl).toBe('http://ada@proxy.example.com:3128'));
    expect(setProxyPassword).toHaveBeenCalledWith('FAKE-pw');
    expect(useAppState.getState().profile.proxyPassword).toBe('keyring');
    expect(JSON.stringify(useAppState.getState().profile)).not.toContain('FAKE-pw');
  });

  it('the password field never shows the saved password, and shows what the core refused', async () => {
    useAppState.getState().updateProfile((p) => ({ ...p, proxyMode: 'manual', proxyPassword: 'keyring' }));
    renderRow('proxyPassword');
    const field = screen.getByPlaceholderText('Saved: type a new one to replace it') as HTMLInputElement;
    expect(field.value).toBe('');
    expect(field.type).toBe('password');
    setProxyPassword.mockRejectedValue(new Error("GitVolt can't send a proxy password with @, /, ?, #, % or a space in it"));
    fireEvent.change(field, { target: { value: 'a@b' } });
    fireEvent.submit(field.closest('form')!);
    expect(await screen.findByRole('alert')).toHaveTextContent("GitVolt can't send a proxy password");
    setProxyPassword.mockResolvedValue('keyring');
    fireEvent.change(field, { target: { value: 'FAKE-new-pw' } });
    fireEvent.submit(field.closest('form')!);
    await waitFor(() => expect(field.value).toBe(''));
    expect(setProxyPassword).toHaveBeenLastCalledWith('FAKE-new-pw');
  });
});

describe('Settings › Network, the bundled roots', () => {
  it('says On and Off as two bullets, with the bundled store named and versioned as in Cargo.lock', () => {
    const lines = settingDef('systemCertificates')!.description!.split('\n');
    expect(lines).toHaveLength(2);
    expect(lines[0]).toMatch(/^• On: /);
    expect(lines[1]).toMatch(/^• Off: only Mozilla's root store, bundled with GitVolt \(webpki-roots \d+\.\d+\.\d+ of [A-Z][a-z]+ \d{4}, \d+ certificates\)/);
    const lock = readFileSync(resolve(__dirname, '../../../../Cargo.lock'), 'utf8');
    const version = /name = "webpki-roots"\nversion = "(1\.[^"]+)"/.exec(lock)![1];
    expect(lines[1]).toContain(`webpki-roots ${version} of `);
  });
});
