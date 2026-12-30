import { api } from '../api/client';
import { tabStore } from '../app/tabStores';
import { shortSha } from '../format/sha';
import { openNameBoxOnRow, rowShows, type NameWrite } from '../names/store';
import { useToast } from '../ui/toastStore';
import { runWrite, type WriteCtx } from '../write/client';
import { tagCreateError } from './tagName';

/** The write: `message` null for a lightweight tag. Journaled: Undo removes it. */
export async function createTag(ctx: WriteCtx, sha: string, name: string, message: string | null, box?: NameWrite): Promise<void> {
  await runWrite(ctx, () => api.createTag(ctx.repoId, ctx.worktree, { name, target: sha, message }), {
    onSuccess: () => {
      box?.kept();
      useToast.getState().show(message === null ? `Created tag ${name}` : `Created annotated tag ${name}`);
    },
    handle: box?.handle,
  });
}

export const TAG_INPUT_HINT = 'Enter: create the tag · Esc: cancel';
export const TAG_NAME_NEXT_HINT = 'Enter: write its message · Esc: cancel';
export const TAG_MESSAGE_HINT = 'Enter: create the tag · Shift+Enter: new line · Esc: cancel';

/** Create tag here: its name typed on the commit's row, selected first (it scrolls into view); in a
 * panel where there's no row to put it in. An annotated one's message is the same box's
 * second step. */
export async function createTagAt(ctx: WriteCtx, sha: string, annotated: boolean): Promise<void> {
  if (rowShows(ctx.tabId, sha)) tabStore(ctx.tabId)?.getState().selectCommitById(sha);
  await openNameBoxOnRow(ctx.tabId, sha, {
    title: `Create a tag at ${shortSha(sha)}`,
    label: 'Tag name',
    placeholder: annotated ? 'enter annotated tag name' : 'enter tag name',
    hint: annotated ? TAG_NAME_NEXT_HINT : TAG_INPUT_HINT,
    message: annotated ? { label: 'Tag message', placeholder: 'tag message', hint: TAG_MESSAGE_HINT } : undefined,
    validate: (v) => tagCreateError(ctx.tabId, v),
    submit: (name, { message }, box) => createTag(ctx, sha, name, message, box),
    at: () => sha,
  });
}
