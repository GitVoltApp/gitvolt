import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api/client';
import { useRuntime } from '../app/runtime';
import { AppSlot } from '../app/slots';
import { newUpstream, pickUpstream } from './upstream';

const remote = (name: string, ...branches: string[]) => ({ name, branches: branches.map((b) => ({ name: b, fullName: `refs/remotes/${name}/${b}` })) });
const ok = { outcome: null, journal: { undo: null, redo: null, undoBlocked: null, redoBlocked: null, banners: [], paused: null }, staging: { undo: null, redo: null, off: null }, wip: null };

afterEach(() => { cleanup(); vi.restoreAllMocks(); useRuntime.setState({ tabs: {} }); });

describe('newUpstream', () => {
  const remotes = [remote('origin', 'main'), remote('team'), remote('team/fork')];
  const at = (v: string) => newUpstream(v, remotes, 'origin');
  it('splits at the longest remote it starts with; without one it takes the default', () => {
    expect(at('origin/new-name')).toEqual({ remote: 'origin', branch: 'new-name' });
    expect(at(' lamps ')).toEqual({ remote: 'origin', branch: 'lamps' });
    expect(at('feature/lamps')).toEqual({ remote: 'origin', branch: 'feature/lamps' });
    expect(at('team/fork/x')).toEqual({ remote: 'team/fork', branch: 'x' });
    expect(at('team/x')).toEqual({ remote: 'team', branch: 'x' });
  });
  it('says why it can\'t be one', () => {
    expect(at('  ')).toEqual({ why: 'Type its name above' });
    expect(at('team/')).toEqual({ why: "Type the branch's name after team/" });
    expect(at('origin/main')).toEqual({ why: 'origin/main is in the list' });
    expect(at('main')).toEqual({ why: 'origin/main is in the list' });
    expect(at('origin/a..b')).toEqual({ why: "A branch name can't contain .." });
    expect(newUpstream('x', [], 'origin')).toEqual({ why: 'This repository has no remote to push to' });
  });
});

describe('Set upstream', () => {
  it('names a branch the next push creates in its search box, and closes on it', async () => {
    useRuntime.setState({ tabs: { t: { sidebar: { locals: [{ name: 'topic', upstream: null }], remotes: [remote('backup'), remote('origin', 'main')] } } as never } });
    const send = vi.spyOn(api, 'setUpstream').mockResolvedValue(ok as never);
    render(<AppSlot name="overlay" />);
    act(() => pickUpstream({ tabId: 't', repoId: 1, worktree: '/r' }, 'topic', new DOMRect(0, 0, 0, 0)));
    const last = () => screen.getAllByRole('option').at(-1)!;
    const input = screen.getByRole('combobox', { name: 'Upstream of topic' });
    expect(last()).toHaveTextContent('A branch the next push creates…');
    expect(last()).toHaveAttribute('aria-disabled', 'true');
    fireEvent.change(input, { target: { value: 'a..b' } });
    expect(last()).toHaveTextContent("A branch name can't contain ..");
    fireEvent.click(last());
    expect(send).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: 'lamps' } });
    expect(last()).toHaveTextContent('New branch "origin/lamps"');
    expect(last()).toHaveAttribute('aria-selected', 'true');
    await act(async () => { fireEvent.click(last()); });
    expect(send).toHaveBeenCalledWith(1, '/r', 'topic', { remote: 'origin', branch: 'lamps' });
    expect(screen.queryByRole('combobox')).toBeNull();
  });
});
