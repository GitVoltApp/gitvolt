import { readdirSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { registerUiFont, UI_FONT_NAME, uiFontFaces } from './uiFont';

describe('the bundled UI font', () => {
  it("Ubuntu Sans: the UI's six weights and styles, in every subset upstream publishes, each for its own characters", () => {
    const faces = uiFontFaces();
    expect(UI_FONT_NAME).toBe('Ubuntu Sans');
    expect(faces).toHaveLength(42);
    expect(new Set(faces.map((f) => `${f.weight} ${f.style}`))).toEqual(new Set(['400 normal', '400 italic', '500 normal', '600 normal', '700 normal', '700 italic']));
    for (const f of faces) expect(f.url).toMatch(/UbuntuSans-(Regular|Italic|Medium|SemiBold|Bold|BoldItalic)-(latin|latin-minimal|latin-extended|cyrillic|cyrillic-extended|greek|greek-extended)\.woff2/);
    // Every vendored file is declared, and nothing else is vendored.
    const files = readdirSync(new URL('../../vendor/ubuntu-sans/files/', import.meta.url)).sort();
    expect(faces.map((f) => f.url.split('/').pop()).sort()).toEqual(files);
    const range = (file: string) => faces.find((f) => f.url.endsWith(`/${file}`))?.unicodeRange;
    expect(range('UbuntuSans-Regular-latin.woff2')).toContain('U+0000-00FF');
    expect(range('UbuntuSans-Regular-cyrillic.woff2')).toContain('U+0400-045F');
    expect(range('UbuntuSans-Regular-greek.woff2')).toBe('U+0370-03FF');
    // Vietnamese's precomposed letters are in latin-extended.
    expect(range('UbuntuSans-Regular-latin-extended.woff2')).toContain('U+1E00-1EFF');
    // latin-minimal repeats latin: only what latin lacks (™, ↑, ↓) is its own.
    expect(range('UbuntuSans-Regular-latin-minimal.woff2')).not.toContain('U+0000');
    expect(range('UbuntuSans-Regular-latin-minimal.woff2')).toContain('U+2122');
  });

  it('registers each face with the document, unloaded until text uses it', () => {
    const added: FontFace[] = [];
    const calls: unknown[][] = [];
    globalThis.FontFace = class { constructor(...a: unknown[]) { calls.push(a); } } as unknown as typeof FontFace;
    try {
      registerUiFont({ add: (f: FontFace) => added.push(f) } as unknown as FontFaceSet);
    } finally {
      delete (globalThis as { FontFace?: unknown }).FontFace;
    }
    expect(added).toHaveLength(42);
    expect(calls[0]).toEqual(['Ubuntu Sans', expect.stringMatching(/^url\(".+\.woff2"\) format\('woff2'\)$/), expect.objectContaining({ weight: '400', style: 'normal', display: 'swap', unicodeRange: expect.any(String) })]);
    expect(() => registerUiFont(undefined)).not.toThrow();
  });
});
