import "./text.ts";
import { pathOf, type Target } from "#lib/edit/save.ts";
import { t } from "#lib/i18n/t.ts";
import { heldRequest } from "#lib/session.svelte.ts";
import type { Change } from "./diff.ts";

/** A version row as the server lists it (S22): who made it by name, never by email. */
export type Version = {
  id: string;
  kind: "draft" | "published";
  createdAt: string;
  createdBy: string | null;
  createdByName: string | null;
  createdByGone: boolean;
};
/** `totalDocs` comes only with `count=true` (S23). */
export type VersionPage = { docs: Version[]; limit: number; page: number; hasNextPage: boolean; totalDocs?: number };
/** One side of a comparison: a version id, `"draft"` or `"published"`. */
export type Side = string;

export const PAGE = 20;

const versionsOf = (t: Target) => `${pathOf(t)}/versions`;

/** Page `page` of the versions, newest first; page 1 also asks for the total. */
export const listVersions = (t: Target, page: number, signal?: AbortSignal): Promise<VersionPage> =>
  heldRequest("GET", versionsOf(t), { query: { limit: PAGE, page, ...(page === 1 ? { count: true } : {}) }, signal });

export const countVersions = async (t: Target, signal?: AbortSignal): Promise<number> =>
  (await heldRequest<VersionPage>("GET", versionsOf(t), { query: { limit: 1, count: true }, signal })).totalDocs ?? 0;

export const getVersion = (t: Target, vid: string, signal?: AbortSignal): Promise<Version & { data: Record<string, unknown> }> =>
  heldRequest("GET", `${versionsOf(t)}/${encodeURIComponent(vid)}`, { signal });

export const diffBetween = (t: Target, from: Side, to: Side, signal?: AbortSignal): Promise<{ from: Side; to: Side; changes: Change[] }> =>
  heldRequest("GET", `${pathOf(t)}/diff`, { query: { from, to }, signal });

/** Writes version `vid` back. History holds no lock, so the server refuses while someone else
 * edits rather than writing under them [B11]. */
export const restoreVersion = (t: Target, vid: string): Promise<Record<string, unknown>> =>
  heldRequest("POST", `${versionsOf(t)}/${encodeURIComponent(vid)}/restore`, { headers: { "tachyon-if-not-locked": "true" } });

/** Who made `v`, as History names them (D4, P18). `me` is the signed-in user's id. */
export function author(v: Version, me: string | undefined): string {
  const name = v.createdByName?.trim();
  if (me !== undefined && v.createdBy === me) return t("history.you");
  if (v.createdByGone) return name ? t("history.deletedName", { name }) : t("history.deletedUser");
  return name || t("history.someone");
}

/** The version just before row `i` of `page`: the next row, else the first of the next page
 * (`"load"` until `next` is loaded), else `null` for the oldest of all [B4]. */
export function before(page: VersionPage, i: number, next?: Version[]): Version | null | "load" {
  if (i + 1 < page.docs.length) return page.docs[i + 1];
  if (!page.hasNextPage) return null;
  return next ? (next[0] ?? null) : "load";
}
