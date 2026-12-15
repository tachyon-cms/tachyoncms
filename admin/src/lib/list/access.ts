import { request } from "#lib/api/client.ts";
import type { DocAccess } from "#lib/edit/save.ts";
import { session } from "#lib/session.svelte.ts";

/** Each row's own answer (S5), by ID, in one request, where the collection's update is
 * "conditional" (an Author's: their own only), so a row the caller can't change offers View.
 * Elsewhere, and for a row whose answer didn't come, nothing: it offers Edit, as before, and
 * the server judges. */
export async function rowAccess(slug: string, docs: { id: string }[], signal?: AbortSignal): Promise<Map<string, DocAccess>> {
  if (session.access?.collections[slug]?.update !== "conditional" || !docs.length) return new Map();
  // A list goes as `ids=a,b,c`.
  const ids = docs.map((d) => d.id);
  const got = await request<Record<string, DocAccess>>("GET", `/api/${slug}/access`, { query: { ids }, signal }).catch((err: unknown) => {
    if (err instanceof DOMException && err.name === "AbortError") throw err;
    return {};
  });
  return new Map(Object.entries(got));
}

/** Whether a row may be changed, so offered Edit and a checkbox: yes unless its answer says no. */
export const changeable = (own: Map<string, DocAccess> | undefined, id: string) => own?.get(id)?.update !== false;
