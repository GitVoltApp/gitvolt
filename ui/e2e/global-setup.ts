import { mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

export default function globalSetup() {
  // The real path: macOS's temp dir /var/… is a symlink to /private/var/…, and the app shows and
  // passes on the resolved path, so a test that compares it with one built from `root` would differ.
  // The fixtures are built under it as the tests ask for them (fixtures.ts, `freshFixture`).
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'gitvolt-e2e-')));
  writeFileSync(join(import.meta.dirname, '.fixtures.json'), JSON.stringify({ root }));
  return () => rmSync(root, { recursive: true, force: true });
}
