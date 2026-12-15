import { request } from "#lib/api/client.ts";
import type { DocAccess } from "#lib/edit/save.ts";
import { session } from "#lib/session.svelte.ts";

/** Each row's own answer (S5), by ID, where the collection's update is "conditional" (an
 * Author's: their own only), so a row the caller can't change offers View. Elsewhere, and for a
 * row whose answer didn't come, nothing: the row offers Edit and the server judges. */
export async function rowAccess(slug: string, docs: { id: string }[], signal?: AbortSignal): Promise<Map<string, DocAccess>> {
  if (session.access?.collections[slug]?.update !== "conditional") return new Map();
  const path = (id: string) => `/api/${slug}/${encodeURIComponent(id)}/access`;
  const got = await Promise.all(
    docs.map((d) =>
      request<DocAccess>("GET", path(d.id), { signal }).then(
        (a) => [d.id, a] as const,
        (err: unknown) => {
          if (err instanceof DOMException && err.name === "AbortError") throw err;
          return null;
        },
      ),
    ),
  );
  return new Map(got.filter((e) => e !== null));
}
