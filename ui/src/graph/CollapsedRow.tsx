import type { CollapsedRow } from '../api/gen/CollapsedRow';
import type { RowPayload } from '../api/gen/RowPayload';

/** A ⋮ row's texts: its Message cell, its Author cell and its accessible name. */
export function collapsedTexts(c: CollapsedRow): { message: string; authors: string; label: string } {
  const authors = c.authors === 1 ? '1 author' : `${c.authors} authors`;
  return {
    message: `⋮ ${c.count} more commits on ${c.branch}`,
    authors,
    label: `${c.count} more commits on ${c.branch}, ${authors}. Press Enter to show them.`,
  };
}

/** What the layout gives a `collapsed` row without its `collapsed` field (never, by contract). */
const NONE: CollapsedRow = { key: '', branch: '', count: 0, authors: 0 };

/**
 * A collapsed branch's ⋮ row's cell in one of the text columns: the commits it holds, dimmed (not
 * bold), and how many authors made them; Date and SHA are empty. It's no commit: no message
 * tooltip, no SHA to copy. `dim`: the row-dim classes, as a commit row's text cells take them.
 */
export function CollapsedCell({ col, row, width, dim }: { col: 'message' | 'author' | 'date' | 'sha'; row: RowPayload; width: number; dim: string }) {
  const t = collapsedTexts(row.collapsed ?? NONE);
  return (
    <span role="gridcell" data-col={col} className={`${col === 'message' ? 'col-msg' : `col-${col}`}${dim}`} style={{ width }}>
      {col === 'message' ? <span className="dim collapsed-msg">{t.message}</span> : col === 'author' ? t.authors : null}
    </span>
  );
}
