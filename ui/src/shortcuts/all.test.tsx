import { render } from '@testing-library/react';
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import '../app/features';
import { shortcutSections } from './catalog';
import { keyHints } from './hints';
import { ShortcutsList } from './ShortcutsList';

const SRC = join(__dirname, '..');
const ALL_JSON = join(__dirname, 'all.json');

const ids = () => shortcutSections().flatMap((s) => s.rows.map((r) => r.id));

function sourcesWithHints(dir: string, out: string[] = []): string[] {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) sourcesWithHints(p, out);
    else if (/\.tsx?$/.test(e.name) && !/\.test\.|\.d\.ts$/.test(e.name) && readFileSync(p, 'utf8').includes('registerKeyHints(')) out.push(p);
  }
  return out;
}

describe('every shortcut is listed from the start', () => {
  // Taken before anything below loads a feature module.
  const fresh = shortcutSections();

  it('the panel lists every shortcut on a fresh app, nothing opened', () => {
    const { container } = render(<ShortcutsList />);
    expect(container.querySelectorAll('li.sc-row')).toHaveLength(fresh.flatMap((s) => s.rows).length);
  });

  it('loading every module that declares a key hint adds nothing', async () => {
    const before = ids();
    for (const f of sourcesWithHints(SRC)) await import(/* @vite-ignore */ f);
    expect(ids().sort()).toEqual(before.sort());
    expect(shortcutSections()).toEqual(fresh);
    expect(keyHints().length).toBeGreaterThan(50);
  });

  it('matches all.json, the list the GPUI port mirrors (UPDATE_SHORTCUTS_JSON=1 rewrites it)', () => {
    const json = `${JSON.stringify(fresh.map((s) => ({ section: s.title, rows: s.rows.map(({ id, label, keys, context }) => ({ id, label, keys, ...(context ? { context } : {}) })) })), null, 2)}\n`;
    if (process.env.UPDATE_SHORTCUTS_JSON) writeFileSync(ALL_JSON, json);
    expect(readFileSync(ALL_JSON, 'utf8')).toBe(json);
  });
});
