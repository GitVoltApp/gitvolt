// Ubuntu Sans, the UI font's bundled fallback (tokens.css's `--font-ui`, after the system's fonts) and a choice in
// Settings › Appearance › Fonts. Canonical's own web font subsets, unchanged (vendor/ubuntu-sans: Ubuntu-font-1.0, whose
// renaming clause a subset or conversion of ours would trip; docs/licensing.md). Regular, italic, medium, semibold, bold
// and bold italic, the weights the UI draws, in each subset upstream publishes, each a face for its own characters
// (unicode-range), so a face is only fetched once text needs it. The files are the app's own assets (font-src is
// 'self'; vite.config.ts never inlines a font).

export const UI_FONT_NAME = 'Ubuntu Sans';

const FILES = import.meta.glob<string>('../../vendor/ubuntu-sans/files/*.woff2', { eager: true, query: '?url', import: 'default' });

/** Each subset's characters, as upstream cuts them (scripts/makeWebfonts.py at v1.006). `latin-minimal` is `latin`
 * plus a few characters: only those are its own here, so the two never both load for one character. */
const RANGES = {
  latin: 'U+0000-00FF, U+0131, U+0152-0153, U+02C6, U+02DA, U+02DC, U+2000-206F, U+2074, U+20AC, U+2212, U+2215',
  'latin-minimal': 'U+02BB-02BC, U+2122, U+2191, U+2193, U+FEFF, U+FFFD',
  'latin-extended': 'U+0100-024F, U+1E00-1EFF, U+20A0-20AB, U+20AD-20CF, U+2C60-2C7F, U+A720-A7FF',
  cyrillic: 'U+0400-045F, U+0490-0491, U+04B0-04B1, U+2116',
  'cyrillic-extended': 'U+0460-052F, U+20B4, U+2DE0-2DFF, U+A640-A69F',
  greek: 'U+0370-03FF',
  'greek-extended': 'U+1F00-1FFF',
} as const;
const STYLES = [['Regular', '400', 'normal'], ['Italic', '400', 'italic'], ['Medium', '500', 'normal'], ['SemiBold', '600', 'normal'], ['Bold', '700', 'normal'], ['BoldItalic', '700', 'italic']] as const;

/** The faces' descriptors and sources, as `@font-face` would declare them. */
export function uiFontFaces(): { url: string; weight: string; style: string; unicodeRange: string }[] {
  return (Object.keys(RANGES) as (keyof typeof RANGES)[]).flatMap((subset) => STYLES.map(([face, weight, style]) => {
    const url = FILES[`../../vendor/ubuntu-sans/files/UbuntuSans-${face}-${subset}.woff2`];
    if (!url) throw new Error(`Ubuntu Sans: no ${face} ${subset} file in vendor/ubuntu-sans/files`);
    return { url, weight, style, unicodeRange: RANGES[subset] };
  }));
}

/** Adds the faces to the document's fonts (unloaded: each loads when text first uses it). Call once, before the first
 * render. */
export function registerUiFont(fonts: FontFaceSet | undefined = globalThis.document?.fonts): void {
  if (!fonts || typeof FontFace === 'undefined') return;
  for (const f of uiFontFaces()) {
    fonts.add(new FontFace(UI_FONT_NAME, `url(${JSON.stringify(f.url)}) format('woff2')`, { weight: f.weight, style: f.style, unicodeRange: f.unicodeRange, display: 'swap' }));
  }
}
