import { request } from "#lib/api/client.ts";
import { ApiError } from "#lib/api/errors.ts";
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

/** The trail from the top down to folder `id`, and whether it stops short of the top at a
 * parent the caller can't read. Its own 404 is thrown, so an unknown folder and one the
 * caller can't read look alike. */
export async function trailTo(id: string, signal: AbortSignal): Promise<{ crumbs: Crumb[]; cut: boolean }> {
  const out: Crumb[] = [];
  let cut = false;
  // Folders nest at most 64 deep (`tachyon-db`'s MAX_DEPTH), six to a read.
  for (let next: string | undefined = id; next && out.length <= 64; ) {
    const query = { depth: 5, select: { name: true, folder: true } };
    const doc = await request<Folder>("GET", `/api/${FOLDERS}/${encodeURIComponent(next)}`, { query, signal }).catch((e: unknown) => {
      if (next !== id && e instanceof ApiError && e.status === 404) return undefined;
      throw e;
    });
    if (!doc) {
      cut = true;
      break;
    }
    const part = unroll(doc);
    out.unshift(...part.trail);
    next = part.next;
  }
  return { crumbs: out, cut };
}

/** The folders of `fresh` not already in `had`, by ID. */
export const newOnes = <T extends { id: string }>(had: T[], fresh: T[]): T[] => {
  const seen = new Set(had.map((f) => f.id));
  return fresh.filter((f) => !seen.has(f.id));
};

/** `fn` over `items`, at most `n` at a time, the results in order. */
export async function limited<T, R>(items: T[], n: number, fn: (item: T) => Promise<R>): Promise<R[]> {
  const out: R[] = [];
  let i = 0;
  const worker = async () => {
    while (i < items.length) {
      const k = i++;
      out[k] = await fn(items[k]);
    }
  };
  await Promise.all(Array.from({ length: Math.min(n, items.length) }, worker));
  return out;
}
