// The web UI's Content Security Policy. Its one source is ui/csp.json. The e2e build (served by
// `vite preview --mode e2e`, vite.config.ts) gets it as a header, with the hash of each inline
// <script> in index.html added to `script-src` and the test harness's WebSocket to `connect-src`,
// so the suite runs under it; the website demo gets it as a <meta>. Node-side only
// (vite.config.ts and its test).
import { createHash } from 'node:crypto';

/** Directive → its sources, as csp.json writes them (a string or a list). */
export type CspConf = Record<string, string | string[]>;

const sources = (v: string | string[]) => (Array.isArray(v) ? v : v.split(/\s+/)).filter(Boolean);

/** The policy string from csp.json. */
export function appCsp(conf: CspConf): string {
  return Object.entries(conf).map(([d, v]) => [d, ...sources(v)].join(' ')).join('; ');
}

/** A policy string as directive → sources. */
export function parseCsp(policy: string): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const part of policy.split(';')) {
    const [name, ...rest] = part.trim().split(/\s+/);
    if (name) out[name] = rest;
  }
  return out;
}

/** `'sha256-…'` of each inline classic <script> in `html`, as a browser hashes its text. */
export function inlineScriptHashes(html: string): string[] {
  return [...html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g)].map((m) => `'sha256-${createHash('sha256').update(m[1]).digest('base64')}'`);
}

/** The e2e build's policy: csp.json's, plus `index.html`'s inline script hashes and the harness's
 * WebSocket origin (`harnessWs`, e.g. `ws://127.0.0.1:7433/ws`). */
export function e2eCsp(conf: CspConf, html: string, harnessWs: string): string {
  const policy = parseCsp(appCsp(conf));
  policy['script-src'] = [...(policy['script-src'] ?? ["'self'"]), ...inlineScriptHashes(html)];
  policy['connect-src'] = [...(policy['connect-src'] ?? ["'self'"]), new URL(harnessWs).origin];
  return Object.entries(policy).map(([d, v]) => [d, ...v].join(' ')).join('; ');
}

/** The website demo's policy, a <meta> in demo.html (GitHub Pages sends no headers): csp.json's,
 * plus demo.html's inline script hashes, without
 * `frame-ancestors`, which a <meta> can't carry (the site's page frames the demo). */
export function demoCsp(conf: CspConf, html: string): string {
  const policy = parseCsp(appCsp(conf));
  policy['script-src'] = [...(policy['script-src'] ?? ["'self'"]), ...inlineScriptHashes(html)];
  delete policy['frame-ancestors'];
  return Object.entries(policy).map(([d, v]) => [d, ...v].join(' ')).join('; ');
}
