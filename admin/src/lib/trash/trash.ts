import "./text.ts";
import { ApiError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";
import { can, heldRequest, type Schema } from "#lib/session.svelte.ts";
import { isUsers } from "#lib/users/users.ts";

const trashOf = (slug: string) => `/api/${slug}/trash`;
const one = (slug: string, id: string) => `${trashOf(slug)}/${encodeURIComponent(id)}`;

/** Whether the caller sees the Trash (D2): the server's own test, `delete`, plus `readDrafts`
 * where there are drafts. Users have no trash. */
export const mayTrash = (slug: string, schema: Schema): boolean =>
  !isUsers(slug) && can(slug, "delete") && (!schema.versions?.drafts || can(slug, "readDrafts"));

export const trashCount = async (slug: string, signal?: AbortSignal): Promise<number> =>
  (await heldRequest<{ totalDocs?: number }>("GET", trashOf(slug), { query: { limit: 1, count: true }, signal })).totalDocs ?? 0;

/** Takes `id` out of the Trash; a 422's `errors[]` say what stops it, for `refusals.ts`. */
export const restoreOne = (slug: string, id: string): Promise<Record<string, unknown>> =>
  heldRequest("POST", `${one(slug, id)}/restore`);

export async function purgeOne(slug: string, id: string): Promise<void> {
  try {
    await heldRequest("DELETE", one(slug, id));
  } catch (e) {
    // Already gone, by someone else or an earlier try: what was asked for is done.
    if (!(e instanceof ApiError && e.status === 404)) throw e;
  }
}

export const emptyTrash = (slug: string): Promise<{ deleted: number }> => heldRequest("DELETE", trashOf(slug));

/** Empty Trash's report: what went, and what changed between the count shown and the empty [B14]. */
export function emptied(shown: number, deleted: number): string[] {
  const words = [t("trash.emptied", { deleted })];
  if (deleted < shown) words.push(t("trash.emptiedLeft", { count: shown - deleted }));
  return words;
}
