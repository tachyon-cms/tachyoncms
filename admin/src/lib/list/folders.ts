import { request } from "#lib/api/client.ts";
import type { Where } from "#lib/api/where.ts";

/** The built-in folders collection (`tachyon-db/src/folders.rs`). */
export const FOLDERS = "folders";

/** The documents filed in `folder`, or at the top level for `null` (D11). */
export const folderWhere = (folder: string | null): Where =>
  folder ? { folder: { equals: folder } } : { folder: { exists: false } };

/** The folders in `folder` that may hold `slug`'s documents: those listing it, and those
 * listing no collection, which take any. */
export const subfolderWhere = (slug: string, folder: string | null): Where => ({
  and: [folderWhere(folder), { or: [{ collections: { contains: slug } }, { collections: { exists: false } }] }],
});

export type Crumb = { id: string; name: string };
type Folder = Crumb & { folder?: unknown };

/** A folder read with its parents populated, as a trail from the top, and the ID of the
 * first parent left unpopulated (past the depth, or one the caller can't read), if any. */
export function unroll(doc: Folder): { trail: Crumb[]; next: string | undefined } {
  const trail: Crumb[] = [];
  let at: unknown = doc;
  while (at && typeof at === "object") {
    const f = at as Folder;
    trail.unshift({ id: f.id, name: f.name });
    at = f.folder;
  }
  return { trail, next: typeof at === "string" ? at : undefined };
}

/** The trail from the top down to folder `id`. Its own 404 is thrown, so an unknown folder
 * and one the caller can't read look alike; above that the trail stops at a parent they
 * can't read. */
export async function trailTo(id: string, signal: AbortSignal): Promise<Crumb[]> {
  const out: Crumb[] = [];
  // Folders nest at most 64 deep (`tachyon-db`'s MAX_DEPTH), six to a read.
  for (let next: string | undefined = id; next && out.length <= 64; ) {
    const query = { depth: 5, select: { name: true, folder: true } };
    const doc = await request<Folder>("GET", `/api/${FOLDERS}/${encodeURIComponent(next)}`, { query, signal }).catch((e) => {
      if (next === id || signal.aborted) throw e;
      return undefined;
    });
    if (!doc) break;
    const part = unroll(doc);
    out.unshift(...part.trail);
    next = part.next;
  }
  return out;
}
