import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('../../api/client', () => ({
  api: { saveSettings: vi.fn(async () => null), saveProfile: vi.fn(async () => null), forgeAccounts: vi.fn(async () => []), listOpeners: vi.fn(async () => []) },
  errorMessage: String,
}));

await import('.');
const { SettingsOverlay } = await import('../frame/SettingsOverlay');
const { useSettingsUi } = await import('../schema');
const { DEFAULT_SETTINGS, useAppState } = await import('../../app/state');

const saved = () => useAppState.getState().settings.columnOrder;
const list = () => screen.getByRole('list', { name: 'Column order' });
const names = () => within(list()).getAllByRole('listitem').map((r) => r.textContent);
const grip = (name: string) => within(list()).getByRole('button', { name: `Reorder ${name}` });
const DEFAULT = ['Branch / Tag and Graph', 'Pipeline status', 'Commit message', 'Author', 'Commit date / time', 'SHA'];

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
  useAppState.setState({ settings: { ...DEFAULT_SETTINGS } });
  render(<SettingsOverlay />);
  act(() => useSettingsUi.getState().show('columnOrder'));
});
afterEach(() => act(() => useSettingsUi.getState().close()));

it('lists the columns, Branch / Tag and Graph as one row; Alt+↑/↓ moves one and the focus follows it', () => {
  expect(names()).toEqual(DEFAULT);
  expect(grip('Branch / Tag and Graph')).toHaveFocus();
  act(() => grip('Pipeline status').focus());
  fireEvent.keyDown(grip('Pipeline status'), { key: 'ArrowUp', altKey: true });
  expect(saved()).toEqual(['pipeline', 'labels', 'graph', 'message', 'author', 'date', 'sha']);
  expect(names().slice(0, 2)).toEqual(['Pipeline status', 'Branch / Tag and Graph']);
  expect(grip('Pipeline status')).toHaveFocus();
  expect(screen.getByText('Pipeline status moved to position 1 of 6')).toBeInTheDocument();
  // At the top there's nowhere further up.
  fireEvent.keyDown(grip('Pipeline status'), { key: 'ArrowUp', altKey: true });
  expect(saved()![0]).toBe('pipeline');
});

it('↺ puts the default order back; one that reads as the default has none', () => {
  const row = document.getElementById('setting-columnOrder')!;
  expect(row).not.toHaveAttribute('data-modified');
  act(() => useAppState.getState().setSettings({ columnOrder: ['labels', 'later'] }));
  expect(row).not.toHaveAttribute('data-modified');
  act(() => useAppState.getState().setSettings({ columnOrder: ['sha', 'graph'] }));
  expect(names()[0]).toBe('SHA');
  fireEvent.click(within(row).getByRole('button', { name: 'Restore the default' }));
  expect(saved()).toEqual([]);
  expect(names()).toEqual(DEFAULT);
});
