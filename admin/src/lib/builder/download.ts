import { request } from "#lib/api/client.ts";
import type { Schema } from "#lib/session.svelte.ts";

// "Download … as JSON" before a delete (D16): a convenience, not a backup. It holds the live
// documents the caller can read now, drafts included where the type has them, with no files,
// old versions or trashed documents.

/** The server's largest page (`MAX_LIMIT` in params.rs); it clamps anything above. */
const LIMIT = 100;
type Page = { docs: unknown[]; hasNextPage: boolean; nextCursor?: string; page?: number };

/** Every live document of `schema` as one JSON file: a collection read page by page, a global
 * as its one document. Drafts are asked for only where the type has them, as the server
 * refuses `draft` on one without. */
export async function downloadAll(schema: Pick<Schema, "slug" | "kind" | "versions">, signal?: AbortSignal): Promise<Blob> {
  const draft = schema.versions?.drafts ? { draft: true } : {};
  const path = encodeURIComponent(schema.slug);
  // Each page kept as its own JSON text, so it's freed once written: no array of every
  // document, and no one string of them all, next to the Blob.
  const parts: string[] = [];
  if (schema.kind === "global") {
    parts.push(JSON.stringify(await request("GET", `/api/globals/${path}`, { query: { depth: 0, ...draft }, signal })));
  } else {
    // By cursor while the server gives one, so a write meanwhile can't skip or repeat a
    // document; else by page number.
    let next: { after: string } | { page: number } | Record<string, never> = {};
    for (;;) {
      const p: Page = await request<Page>("GET", `/api/${path}`, { query: { limit: LIMIT, depth: 0, ...draft, ...next }, signal });
      if (p.docs.length) parts.push(JSON.stringify(p.docs).slice(1, -1));
      if (!p.hasNextPage) break;
      next = p.nextCursor ? { after: p.nextCursor } : { page: (p.page ?? 1) + 1 };
    }
  }
  return new Blob(["[", ...parts.flatMap((part, i) => (i ? [",", part] : [part])), "]"], { type: "application/json" });
}

/** Saves `blob` as `name` through a `blob:` link. */
export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = Object.assign(document.createElement("a"), { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  // After the click has handed the file over.
  setTimeout(() => URL.revokeObjectURL(url), 0);
}
