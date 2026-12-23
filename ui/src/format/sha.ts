import type { GraphPayload } from '../api/gen/GraphPayload';

/** The one short-SHA length, app-wide: the graph's SHA column at its default
 * width, the details header and the compare header show this many hex characters. Any new
 * place that shows a short hash uses it too. */
export const SHORT_SHA_LEN = 6;

/** A commit id cut to SHORT_SHA_LEN characters. */
export const shortSha = (id: string): string => id.slice(0, SHORT_SHA_LEN);

const HEX = /^[0-9a-f]+$/;
/** The length of the repository's ids: 40 (SHA-1) or 64 (SHA-256), by a commit its graph holds. */
export function shaLengthOf(graph: Pick<GraphPayload, 'head' | 'rows'> | null | undefined): number {
  const id = graph?.head.target ?? graph?.rows.find((r) => HEX.test(r.id))?.id;
  return id?.length === 64 ? 64 : 40;
}
