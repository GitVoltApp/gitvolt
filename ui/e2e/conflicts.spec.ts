import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { freshFixture, git, openUrl } from './fixtures';
import { expect, test, confirmArmed, armedOverlay } from './test';
import { fileRow, section } from './wip';

const stop = (repo: string, ...args: string[]) => {
  try {
    git(repo, ...args);
  } catch {
    /* a conflict stops it: the point */
  }
};

// The commit box's own rules at a stop (what each button says and when it waits, Abort's arming,
// Skip's gate) are CommitBox.op.test.tsx; here, git's real stops.
test.describe('conflicts', () => {
  // One repo and page for both (each was a test of its own, paying for a page load and a fixture).
  test('a rebase stopped by git: its message in the box, Continue waits, Skip; Continue rebase commits the stopped pick with the message as edited', async ({ page }) => {
    const repo = freshFixture('conflicts');
    git(repo, 'switch', '-q', 'feature/x');
    stop(repo, 'rebase', 'main');
    await page.goto(openUrl(repo));
    const status = page.getByRole('region', { name: 'Rebase in progress' });
    await expect(status).toContainText('Rebasing feature/x onto main (step 1 of 1)');
    await expect(status).toContainText(/Stopped at [0-9a-f]{7} Feature edits/);
    const box = page.getByTestId('commit-box');
    await expect(box.getByRole('textbox', { name: 'Commit summary' })).toHaveValue('Feature edits');
    await expect(box.getByRole('button', { name: 'Continue rebase' })).toHaveAttribute('aria-disabled', 'true');
    await expect(box.getByRole('button', { name: 'Skip' })).toBeEnabled();
    git(repo, 'add', '-A');
    await expect(status).toContainText('No conflicted files left: it is paused. Continue to go on.');
    await box.getByRole('textbox', { name: 'Commit summary' }).fill('Feature edits, resolved');
    await box.getByRole('button', { name: 'Continue rebase' }).click();
    await expect(status).toBeHidden();
    expect(git(repo, 'log', '-1', '--format=%s')).toBe('Feature edits, resolved');
  });

  // One repo and page (the merge stop was a test of its own, paying for a page load and a
  // fixture): the stop, the merge tool, then Abort, which ends the merge even once resolved.
  test('a stopped merge shows in the commit panel, Commit and merge waits for its conflicts; the merge tool resolves a text conflict by ticks and a hand edit, non-text ones by buttons; Abort ends it', async ({ page }) => {
    const repo = freshFixture('conflicts');
    stop(repo, 'merge', '--no-edit', 'feature/x');
    await page.goto(openUrl(repo));
    // No window-wide bar; the WIP is selected and its commit panel holds the merge.
    const status = page.getByRole('region', { name: 'Merge in progress' });
    await expect(status).toContainText('Merging feature/x into main');
    await expect(status).toContainText('Resolve 3 conflicted files first');
    const box = page.getByTestId('commit-box');
    await expect(box.getByRole('button', { name: 'Commit and merge' })).toHaveAttribute('aria-disabled', 'true');
    expect(git(repo, 'diff', '--name-only', '--diff-filter=U').split('\n')).toEqual(['a.txt', 'gone.txt', 'logo.bin']);
    // A new stop selects the WIP and opens no file (H.1); open a.txt.
    const tool = page.getByRole('region', { name: 'Merge tool' });
    await expect(page.getByTestId('wip-header')).toBeVisible({ timeout: 15_000 });
    await expect(tool).toBeHidden();
    await fileRow(page, 'conflicted', 'a.txt').click();
    await expect(fileRow(page, 'conflicted', 'a.txt')).toHaveAttribute('aria-selected', 'true', { timeout: 15_000 });
    // The first open loads Monaco's chunk, which a cold dev server can take over 5 s to serve.
    await expect(tool.getByText('Current: main')).toBeVisible({ timeout: 15_000 });
    await expect(tool.getByText('Incoming: feature/x')).toBeVisible();
    const current = tool.getByRole('region', { name: 'Current' });
    const incoming = tool.getByRole('region', { name: 'Incoming' });
    // It opens at the first conflict: the output's cursor is in it.
    await expect(tool.locator('.merge-count')).toHaveText('Conflict 1 of 2');
    // Another file and back: the tool opens where the reader was (conflict 2), not at the first
    // conflict. Shift+F7 goes back to conflict 1.
    await page.keyboard.press('F7');
    await expect(tool.locator('.merge-count')).toHaveText('Conflict 2 of 2');
    await fileRow(page, 'conflicted', 'gone.txt').click();
    await expect(tool.getByText('Deleted in main (current), modified in feature/x (incoming)')).toBeVisible();
    await fileRow(page, 'conflicted', 'a.txt').click();
    await expect(tool.locator('.merge-count')).toHaveText('Conflict 2 of 2');
    await page.keyboard.press('Shift+F7');
    await expect(tool.locator('.merge-count')).toHaveText('Conflict 1 of 2');
    // The output's rendered lines in line order (Monaco reuses line nodes out of DOM order, and
    // paints spaces as no-break spaces).
    const outputText = () => tool.getByRole('region', { name: 'Output' }).locator('.view-lines').evaluate((el) =>
      [...el.querySelectorAll<HTMLElement>('.view-line')]
        .sort((a, b) => parseFloat(a.style.top) - parseFloat(b.style.top))
        .map((l) => (l.textContent ?? '').replace(/\u00a0/g, ' '))
        .join('\n'));
    // A hunk checkbox (a glyph-margin widget, real Monaco): conflict 1 from Incoming.
    await incoming.getByRole('checkbox', { name: 'Take conflict 1 from Incoming' }).click();
    await expect.poll(outputText).toContain('incoming three');
    // Conflict 2 has nothing picked: the save asks first.
    await page.keyboard.press('Control+S');
    const ask = page.getByRole('alertdialog');
    await expect(ask).toContainText('1 conflict is still unresolved (nothing picked or typed): it will be saved empty.');
    await expect(ask.getByRole('button', { name: 'Mark resolved anyway' })).toBeVisible();
    await ask.getByRole('button', { name: 'Cancel' }).click();
    await expect(ask).toBeHidden();
    // A line's green + in the gutter: conflict 1's Current line joins it, after Incoming's, ticked
    // first.
    await current.locator('.merge-line-btn.take').first().click();
    await expect.poll(outputText).toMatch(/incoming three\s+current three/);
    // The region is rebuilt: unticking Incoming's hunk leaves Current's line alone.
    await incoming.getByRole('checkbox', { name: 'Take conflict 1 from Incoming' }).click();
    await expect.poll(outputText).not.toContain('incoming three');
    await expect.poll(outputText).toContain('current three');
    // F7 steps from the output's cursor (at conflict 1 since it opened) to conflict 2, which
    // comes into view; take it from Current.
    await page.keyboard.press('F7');
    await expect(tool.locator('.merge-count')).toHaveText('Conflict 2 of 2');
    await current.getByRole('checkbox', { name: 'Take conflict 2 from Current' }).click();
    await expect.poll(outputText).toContain('current fifteen');
    await expect(tool.getByRole('checkbox', { name: 'Take all from this side' }).first()).toBeChecked();
    // A click puts the focus in the output editor (its hidden textarea isn't where keys go).
    await tool.getByRole('region', { name: 'Output' }).locator('.view-lines').click();
    await page.keyboard.press('Control+End');
    await page.keyboard.type('hand edit\n');
    await page.keyboard.press('Control+S');
    await expect.poll(() => git(repo, 'diff', '--name-only', '--diff-filter=U')).not.toContain('a.txt');
    const text = git(repo, 'show', ':0:a.txt');
    expect(text).toContain('current three');
    expect(text).toContain('current fifteen');
    expect(text).not.toContain('incoming three');
    expect(text).toContain('hand edit');
    // A resolved file moves the tool to the next conflicted one (gone.txt, then
    // logo.bin), and closes it once none is left.
    await expect(tool.getByText('Deleted in main (current), modified in feature/x (incoming)')).toBeVisible();
    await tool.getByRole('button', { name: 'Delete file' }).click();
    await confirmArmed(armedOverlay(page, 'Click again to delete the file'));
    await expect.poll(() => git(repo, 'diff', '--name-only', '--diff-filter=U')).not.toContain('gone.txt');
    await expect(tool.getByText('Changed in both main (current) and feature/x (incoming) (not text)')).toBeVisible();
    await tool.getByRole('button', { name: 'Take incoming' }).click();
    await expect.poll(() => git(repo, 'diff', '--name-only', '--diff-filter=U')).toBe('');
    await expect(tool).toBeHidden();
    await expect(box.getByRole('button', { name: 'Commit and merge' })).not.toHaveAttribute('aria-disabled', 'true');
    // Abort arms in place, saying what it undoes (a.txt and logo.bin:
    // gone.txt was resolved by deleting it); the second click runs it.
    await box.getByRole('button', { name: 'Abort merge' }).click();
    await confirmArmed(armedOverlay(page, 'Click again to abort: undoes 2 files resolved'));
    await expect(status).toBeHidden();
    expect(git(repo, 'status', '--porcelain')).toBe('');
    // Monaco's layout needs a real browser: a thumb wheel (deltaX) scrolls the pane under it
    // sideways, and the other editors follow, as they do down.
    await test.step('a horizontal wheel scrolls the merge tool\'s editors sideways, together', async () => {
      const wide = (tag: string) => `${tag} ${'wide '.repeat(120)}\n`.repeat(3);
      git(repo, 'switch', '-q', 'feature/x');
      writeFileSync(join(repo, 'wide.txt'), wide('incoming'));
      git(repo, 'add', 'wide.txt');
      git(repo, 'commit', '-qm', 'Wide incoming');
      git(repo, 'switch', '-q', 'main');
      writeFileSync(join(repo, 'wide.txt'), wide('current'));
      git(repo, 'add', 'wide.txt');
      git(repo, 'commit', '-qm', 'Wide current');
      stop(repo, 'merge', '--no-edit', 'feature/x');
      await fileRow(page, 'conflicted', 'wide.txt').click();
      await expect(current.locator('.view-lines')).toContainText('current wide', { timeout: 15_000 });
      await incoming.getByRole('checkbox', { name: 'Take conflict 1 from Incoming' }).click();
      // Each editor's horizontal scroll: Monaco shifts its lines' box left by it.
      const lefts = () => tool.locator('.lines-content').evaluateAll((els) => els.map((el) => -parseFloat((el as HTMLElement).style.left || '0')));
      // Monaco measures its lines' widths a moment after it draws them: until then nothing
      // scrolls sideways (its slider spans the whole track).
      const slider = current.locator('.scrollbar.horizontal');
      await expect.poll(() => slider.evaluate((el) => (el.querySelector<HTMLElement>('.slider')?.offsetWidth ?? 0) < (el as HTMLElement).offsetWidth)).toBe(true);
      await current.locator('.overflow-guard').hover();
      await page.mouse.wheel(300, 0);
      await expect.poll(async () => { const [c, i, o] = await lefts(); return c > 0 && i === c && o === c; }).toBe(true);
    });
    await test.step('a Conflicted folder\'s menu marks its files resolved as they are, arming first while one still has markers', async () => {
      git(repo, 'merge', '--abort');
      for (const [branch, side] of [['feature/x', 'incoming'], ['main', 'current']]) {
        git(repo, 'switch', '-q', branch);
        mkdirSync(join(repo, 'gen'), { recursive: true });
        for (const f of ['one', 'two']) writeFileSync(join(repo, `gen/${f}.ts`), `export const ${f} = '${side}';\n`);
        git(repo, 'add', 'gen');
        git(repo, 'commit', '-qm', `Generated, ${side}`);
      }
      stop(repo, 'merge', '--no-edit', 'feature/x');
      await expect(fileRow(page, 'conflicted', 'gen/two.ts')).toBeVisible({ timeout: 15_000 });
      // Regenerated: one.ts has no markers left; two.ts still has.
      writeFileSync(join(repo, 'gen/one.ts'), "export const one = 'regenerated';\n");
      await page.getByRole('button', { name: 'Tree', exact: true }).click();
      await section(page, 'conflicted').locator('.file-row[data-kind="folder"][data-path="gen"]').click({ button: 'right' });
      await page.getByRole('menu').getByRole('menuitem', { name: 'Mark 2 files resolved' }).click();
      await confirmArmed(page.getByRole('menu').getByRole('menuitem', { name: 'Click again: gen/two.ts still has conflict markers' }));
      await expect(section(page, 'conflicted').locator('.file-row[data-path^="gen"]')).toHaveCount(0);
      expect(git(repo, 'diff', '--name-only', '--diff-filter=U')).not.toContain('gen/');
      expect(git(repo, 'show', ':0:gen/one.ts')).toBe("export const one = 'regenerated';");
    });
  });
});
