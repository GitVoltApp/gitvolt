import type { Page } from '@playwright/test';
import { addForgeAccount, E2E_GITLAB_TOKEN, forgeRequests, freshFixture, git, harnessHttp, openUrl } from './fixtures';
import { armedOverlay, confirmArmed, expect, test } from './test';

// The smoke path: the web UI over the real harness, what only a browser can show. Each behaviour
// has its tests a layer down: the core's writes and reads (crates/gitvolt-core, the harness's
// tests/it against the fake forge), the UI's components (vitest), the native app's (gitvolt-gpui).

const graph = (page: Page) => page.getByRole('grid', { name: 'Commit graph' });
const diff = (page: Page) => page.getByRole('region', { name: 'Diff' });
const wipRow = (page: Page, section: 'unstaged' | 'staged', path: string) => page.locator(`.wip-section[data-section="${section}"] .file-row[data-path="${path}"]`);
const commitBox = (page: Page) => page.getByTestId('commit-box');

test.describe('smoke', () => {
  test('open a repository, a commit and its diff, then stage and commit through git', async ({ page, request }) => {
    // The details fixture: "Rename guide and update assets" changes src/app.php; its WIP has
    // src/app.php staged, docs/manual.txt modified and notes.txt untracked.
    const repo = freshFixture('details');
    await test.step('the Open screen opens a repository through the system picker', async () => {
      await page.goto('/');
      await request.post(`${harnessHttp}/test/next-pick`, { data: { path: repo } });
      await page.getByRole('button', { name: 'Open directory…' }).click();
      await expect(graph(page)).toBeVisible();
    });
    await test.step('a commit shows its details, and a file its diff in the editor', async () => {
      await graph(page).getByRole('row').filter({ hasText: 'Rename guide and update assets' }).click();
      const details = page.getByRole('complementary', { name: 'Commit details' });
      await expect(details.getByTestId('details-summary')).toHaveText('Rename guide and update assets');
      await expect(details.getByTestId('author')).toContainText('Grace Hopper');
      await page.locator('[role="option"][data-path="src/app.php"]').click();
      await expect(diff(page).getByTestId('diff-path')).toContainText('app.php');
      // Monaco mounted and computed the diff: its inserted lines are drawn (a cold start loads its chunk).
      await expect(diff(page).locator('.editor.modified .line-insert').first()).toBeVisible({ timeout: 15_000 });
    });
    await test.step('a file staged from the WIP, then committed with the staged one', async () => {
      // The open diff takes the graph's place: closed first.
      await diff(page).getByRole('button', { name: 'Close diff' }).click();
      await graph(page).getByRole('row').filter({ hasText: '// WIP' }).first().locator('[data-col="message"]').click({ position: { x: 3, y: 3 } });
      await expect(page.getByTestId('wip-header')).toBeVisible();
      await wipRow(page, 'unstaged', 'notes.txt').hover();
      await page.getByRole('button', { name: 'Stage notes.txt' }).click();
      await expect(wipRow(page, 'staged', 'notes.txt')).toBeVisible();
      expect(git(repo, 'diff', '--cached', '--name-only').split('\n')).toEqual(['notes.txt', 'src/app.php']);
      await commitBox(page).getByRole('textbox', { name: 'Commit summary' }).fill('Add notes');
      await expect(commitBox(page).locator('.commit-button')).toHaveText('Commit changes to 2 files');
      await commitBox(page).getByRole('textbox', { name: 'Commit summary' }).press('Control+Enter');
      await expect(graph(page).getByText('Add notes')).toBeVisible();
      expect(git(repo, 'log', '-1', '--format=%s')).toBe('Add notes');
      expect(git(repo, 'show', '--name-only', '--format=', 'HEAD').split('\n')).toEqual(['notes.txt', 'src/app.php']);
      expect(git(repo, 'diff', '--name-only')).toBe('docs/manual.txt');
    });
  });

  test('a merge request from the fake GitLab: its view, a comment and an approval', async ({ page, request }) => {
    // The sync fixture's `dev` tracks origin/dev: the fake GitLab's !12 is from `dev`.
    const repo = freshFixture('sync');
    git(repo, 'remote', 'set-url', 'origin', 'https://gitlab.example.com/group/project.git');
    await addForgeAccount(request, 'gitlab.example.com', 'gitlab', E2E_GITLAB_TOKEN);
    await page.goto(openUrl(repo));
    const list = page.getByRole('complementary', { name: 'Sidebar', exact: true }).getByRole('region', { name: 'Merge requests', exact: true });
    await list.getByRole('treeitem', { name: '!12 Dev work' }).click();
    const view = page.getByRole('dialog', { name: 'Merge request !12' });
    await expect(view).toContainText('Adds the dev work.');
    await expect(view).toContainText('+Second line');
    await view.getByRole('textbox', { name: 'Write a comment' }).fill('Thanks, merging soon.');
    await view.getByRole('button', { name: 'Comment', exact: true }).click();
    await expect(view.getByRole('region', { name: 'Activity' })).toContainText('Thanks, merging soon.');
    // Approve arms in place first.
    await view.locator('.mr-fact[data-fact="reviews"]').getByRole('button', { name: 'Approve', exact: true }).click();
    await confirmArmed(armedOverlay(page, 'Click again to approve'));
    await expect(view.getByRole('button', { name: 'Approved', exact: true })).toBeVisible();
    const approvals = (await forgeRequests(request)).filter((r) => r.method === 'POST' && r.path === '/api/v4/projects/42/merge_requests/12/approve');
    expect(approvals.map((r) => r.authorized)).toEqual([true]);
    expect(await page.content()).not.toContain(E2E_GITLAB_TOKEN);
  });
});
