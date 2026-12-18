import { act, fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const deleteBranches = vi.fn();
vi.mock('../api/client', () => ({ api: { deleteBranches: (...a: unknown[]) => deleteBranches(...a) }, errorMessage: String, onEvent: () => () => {} }));

const { BulkDeleteDialog } = await import('./BulkDeleteDialog');
const { planOf, useBulkDelete } = await import('./bulkDelete');
const { PLAN } = await import('./bulkDelete.test');
const { useToast } = await import('../ui/toastStore');

const ctx = { tabId: 't', repoId: 4, worktree: '/r' };
const open = () => act(() => useBulkDelete.setState({ open: { id: Math.random(), ctx, plan: planOf(PLAN) } }));
const go = () => screen.getByRole('button', { name: /^Delete|^Nothing/ });

// GPUI: refs/bulk_delete/tests.rs.
describe('the bulk delete dialog', () => {
  beforeEach(() => {
    deleteBranches.mockReset();
    useBulkDelete.setState({ open: null });
  });

  it('lists what it will delete, the unmerged and skipped ones, with the counts in view', () => {
    render(<BulkDeleteDialog />);
    open();
    expect(screen.getByRole('dialog', { name: 'Delete branches' })).toBeTruthy();
    expect(screen.getByText('3 local branches, 1 on origin · 1 unmerged · 2 skipped')).toBeTruthy();
    expect(screen.getByText('unmerged: 2 commits not in main')).toBeTruthy();
    expect(screen.getByText('checked out')).toBeTruthy();
    expect(screen.getByText('default branch')).toBeTruthy();
    expect(screen.getByText("Deleting branches on a remote can't be undone from GitVolt.")).toBeTruthy();
  });

  it('the keyboard starts on Cancel; Esc and Cancel close it and delete nothing', () => {
    render(<BulkDeleteDialog />);
    open();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    open();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(deleteBranches).not.toHaveBeenCalled();
  });

  it('the boxes change the button and what it sends; a partial failure toasts', async () => {
    deleteBranches.mockResolvedValue({ outcome: { results: [
      { branch: 'feature/a', remote: 'origin', status: 'failed', message: 'hook declined' },
      { branch: 'feature/a', remote: null, status: 'deleted', message: null },
    ] } });
    render(<BulkDeleteDialog />);
    open();
    expect(go()).toHaveTextContent('Delete 2 branches');
    fireEvent.click(screen.getByRole('checkbox', { name: 'Also delete 1 unmerged branch' }));
    expect(go()).toHaveTextContent('Delete 3 branches');
    fireEvent.click(screen.getByRole('checkbox', { name: 'Also delete 1 branch on origin' }));
    expect(go()).toHaveTextContent('Delete 3 branches and 1 on origin');
    await act(async () => { fireEvent.click(go()); });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(deleteBranches).toHaveBeenCalledWith(4, '/r', {
      locals: [{ branch: 'feature/a', oid: 'a1' }, { branch: 'feature/b', oid: 'b1' }, { branch: 'old/x', oid: 'c1' }],
      remotes: [{ remote: 'origin', branch: 'feature/a', lease: 'e1' }],
      unmerged: true,
    });
    await vi.waitFor(() => expect(useToast.getState().message).toBe('Deleted 1 of 2 branches. Failed: origin/feature/a (hook declined).'));
  });
});
