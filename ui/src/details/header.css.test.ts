import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

// jsdom doesn't load CSS (see graph.css.test.ts): this pins the rules.
const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), 'header.css'), 'utf8');
const rule = (selector: string) => css.match(new RegExp(`(?:^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\{([^}]*)\\}`))?.[1] ?? '';

describe('header.css motion', () => {
  it('the Open-in-forge message button fades its hover background at the fast token', () => {
    expect(rule('.mr-button')).toMatch(/transition:\s*background-color var\(--motion-fast\)/);
  });
});

describe('header.css signature card', () => {
  it("wraps its lines, so git's long detail reads without a sideways scroll", () => {
    expect(rule('.sig-card')).toMatch(/white-space:\s*normal/);
  });
});

describe('header.css edit pencil', () => {
  it('keeps clear of the summary only, so the description has the box’s whole width', () => {
    expect(rule('.commit-message:has(> .message-edit) > .details-summary')).toMatch(/padding-right:\s*20px/);
    expect(rule('.commit-message:has(> .message-edit)')).toBe('');
  });
});
