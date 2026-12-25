import "./text.ts";
import { ApiError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";
import { heldRequest } from "#lib/session.svelte.ts";

const trashOf = (slug: string) => `/api/${slug}/trash`;
const one = (slug: string, id: string) => `${trashOf(slug)}/${encodeURIComponent(id)}`;

/** One trashed document, as a Trash row has it (S28). No `depth`, which S28 refuses, so its
 * links show by id (P27). */
export const readTrashed = (slug: string, id: string, signal?: AbortSignal): Promise<{ id: string } & Record<string, unknown>> =>
  heldRequest("GET", one(slug, id), { signal });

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
