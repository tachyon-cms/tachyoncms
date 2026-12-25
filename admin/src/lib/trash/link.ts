// What the list's Trash link needs, without the Trash's text: that loads with the tab itself.
import { heldRequest, can, type Schema } from "#lib/session.svelte.ts";
import { isUsers } from "#lib/users/users.ts";

/** Whether the caller sees the Trash (D2): the server's own test, `delete`, plus `readDrafts`
 * where there are drafts. Users have no trash. */
export const mayTrash = (slug: string, schema: Schema): boolean =>
  !isUsers(slug) && can(slug, "delete") && (!schema.versions?.drafts || can(slug, "readDrafts"));

export const trashCount = async (slug: string, signal?: AbortSignal): Promise<number> =>
  (await heldRequest<{ totalDocs?: number }>("GET", `/api/${slug}/trash`, { query: { limit: 1, count: true }, signal })).totalDocs ?? 0;
