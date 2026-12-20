import { request } from "#lib/api/client.ts";
import type { DocAccess } from "#lib/edit/save.ts";
import { session } from "#lib/session.svelte.ts";

type Own = Map<string, DocAccess> | undefined;

/** Whether `slug`'s update, delete or publish answer is "conditional" (an Author's: their own
 * only), so each document's own answer decides it. */
export const conditional = (slug: string) => {
  const e = session.access?.collections[slug];
  return [e?.update, e?.delete, e?.publish].includes("conditional");
};

/** Each row's own answer (S5), by ID, in one request, where an answer is `conditional`.
 * Elsewhere nothing: the collection's answer stands. A failure is thrown, for the caller to
 * show; rows go on read-only where their answer is missing (see `may`). */
export async function rowAccess(slug: string, docs: { id: string }[], signal?: AbortSignal): Promise<Map<string, DocAccess>> {
  if (!docs.length || !conditional(slug)) return new Map();
  // A list goes as `ids=a,b,c`.
  const ids = docs.map((d) => d.id);
  return new Map(Object.entries(await request<Record<string, DocAccess>>("GET", `/api/${slug}/access`, { query: { ids }, signal })));
}

/** Whether the caller may `action` document `id` of `slug`: the collection's answer, or where
 * that's "conditional", the row's own. Until that comes, or if it never does, no: a row offers
 * the safe side, and the server judges any write anyway. */
export function may(slug: string, action: "update" | "delete" | "publish", own: Own, id: string): boolean {
  const a = session.access?.collections[slug]?.[action];
  return a === true || (a === "conditional" && own?.get(id)?.[action] === true);
}

/** Whether a row gets a checkbox: some bulk action on offer is one the caller may take on it. */
export const pickable = (slug: string, actions: { trash: boolean; publish: boolean; move: boolean }, own: Own, id: string) =>
  (actions.trash && may(slug, "delete", own, id)) || (actions.publish && may(slug, "publish", own, id)) || (actions.move && may(slug, "update", own, id));
