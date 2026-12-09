// @vitest-environment happy-dom
import { describe, expect, it, vi } from 'vitest';

vi.mock('../diff/monaco/load', () => ({ loadMonacoHost: async () => ({ openFind: vi.fn() }) }));
const { getAction } = await import('../app/actions');
await import('./actions');

const editorIn = (panel: string) => {
  const root = document.createElement('section');
  root.className = panel;
  const editor = document.createElement('div');
  editor.className = 'monaco-editor';
  const input = document.createElement('textarea');
  editor.appendChild(input);
  root.appendChild(editor);
  return { root, input };
};

describe('edit.find', () => {
  it("leaves Ctrl+F in a merge tool's editor to that editor's own find widget", () => {
    const yields = getAction('edit.find')!.yieldsTo!;
    const merge = editorIn('merge-panel');
    expect(yields(merge.input)).toBe(true);
    expect(yields(merge.root), 'the panel itself, outside its editors').toBe(false);
    expect(yields(editorIn('diff-panel').input), "the diff's: the action opens its find").toBe(false);
    expect(yields(null)).toBe(false);
  });
});
