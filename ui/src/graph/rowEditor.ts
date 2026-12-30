import type { ReactNode } from 'react';

/**
 * An inline editor in a graph row's Branch/Tag cell, over the row's chips (the name of a branch or
 * a tag, `names/store.ts`): the graph only places it (the graph knows no feature).
 */
export interface RowEditor {
  /** The row's commit id. */
  rowId: string;
  render: () => ReactNode;
}
