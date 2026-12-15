import { request } from "#lib/api/client.ts";
import type { DocAccess } from "#lib/edit/save.ts";
import { session } from "#lib/session.svelte.ts";

type Own = Map<string, DocAccess> | undefined;

/** Each row's own answer (S5), by ID, in one request, where the collection's update, delete
 * or publish answer is "conditional" (an Author's: their own only). Elsewhere, and for a row
 * whose answer didn't come, nothing: the collection's answer stands, and the server judges. */
export async function rowAccess(slug: string, docs: { id: string }[], signal?: AbortSignal): Promise<Map<string, DocAccess>> {
  const e = session.access?.collections[slug];
  if (!docs.length || ![e?.update, e?.delete, e?.publish].includes("conditional")) return new Map();
  // A list goes as `ids=a,b,c`.
  const ids = docs.map((d) => d.id);
  const got = await request<Record<string, DocAccess>>("GET", `/api/${slug}/access`, { query: { ids }, signal }).catch((err: unknown) => {
    if (err instanceof DOMException && err.name === "AbortError") throw err;
    return {};
  });
  return new Map(Object.entries(got));
}

/** Whether the caller may `action` document `id` of `slug`: the collection's answer, or where
 * that's "conditional", the row's own unless it didn't come (then yes; the server judges). */
export function may(slug: string, action: "update" | "delete" | "publish", own: Own, id: string): boolean {
  const a = session.access?.collections[slug]?.[action];
  return a === true || (a === "conditional" && own?.get(id)?.[action] !== false);
}

/** Whether a row gets a checkbox: some bulk action on offer is one the caller may take on it. */
export const pickable = (slug: string, actions: { trash: boolean; publish: boolean; move: boolean }, own: Own, id: string) =>
  (actions.trash && may(slug, "delete", own, id)) || (actions.publish && may(slug, "publish", own, id)) || (actions.move && may(slug, "update", own, id));
