import { dataFields } from "#lib/schema/data-fields.ts";
import type { Schema } from "#lib/session.svelte.ts";

type Obj = Record<string, unknown>;

export type PublishState = "new" | "draft" | "published" | "changed" | "scheduled";
/** The answer of `GET …/schedule`: each side a time, or null. */
export type Schedule = { publishAt: string | null; unpublishAt: string | null };
/** `GET …/diff?from=published&to=draft`; only whether `changes` is empty matters here. */
export type Diff = { changes: unknown[] };
export type Button = "saveDraft" | "publish" | "schedule" | "update" | "publishChanges" | "publishNow" | "unpublish";

/** A stored field named `status` holds that key in reads, so the document's own state isn't
 * there (R28). */
export const legacyStatus = (schema: Schema): boolean => dataFields(schema.fields).some((f) => f.name === "status");

/** Where a document stands (D15). `doc` is the latest read or write answer, null on create.
 * A known schedule decides `scheduled`: it covers a live document with a publish queued,
 * which the server reads as `published` and the box labels by its live state, and it's
 * newer than a read taken before it changed.
 * With a legacy `status` field only `publishedAt` tells published from draft, and nothing
 * else (R28). */
export function publishState(doc: Obj | null, diff: Diff | null, schema: Schema, schedule?: Schedule | null): PublishState {
  if (!doc) return "new";
  if (legacyStatus(schema)) return typeof doc.publishedAt === "string" ? "published" : "draft";
  if (schedule ? schedule.publishAt : doc.status === "scheduled") return "scheduled";
  if (doc.status === "published") return diff?.changes.length ? "changed" : "published";
  return "draft";
}

/** The publish box's buttons for `state`, as D15's table has them. `future`: a publish time
 * ahead is picked, so the publish button schedules instead, as WordPress's does. `live`: a
 * scheduled document is published already, so it can still be taken down. */
export function buttons(
  state: PublishState,
  { publish, future = false, live = false }: { publish: boolean; future?: boolean; live?: boolean },
): Button[] {
  if (!publish) return ["saveDraft"];
  switch (state) {
    case "new":
    case "draft":
      return ["saveDraft", future ? "schedule" : "publish"];
    case "published":
      return ["saveDraft", "unpublish", "update"];
    case "changed":
      return ["saveDraft", "unpublish", "publishChanges"];
    case "scheduled":
      return ["saveDraft", ...(live ? (["unpublish"] as const) : []), future ? "schedule" : "publishNow"];
  }
}

/** `iso` as the publish box writes a time: "Dec 6, 2030, 9:00 AM GMT+13", in `timeZone`.
 * `dateStyle` can't take a zone name, so a second format gives it. */
export function zonedTime(iso: string, timeZone: string): string {
  const at = Date.parse(iso);
  const when = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short", timeZone }).format(at);
  const zone = new Intl.DateTimeFormat("en", { timeZone, timeZoneName: "short" }).formatToParts(at).find((p) => p.type === "timeZoneName");
  return zone ? `${when} ${zone.value}` : when;
}

/** Where the server's field answers (`/api/access`) hold the field at data path `path`: without
 * row indices, as a list's fields are, and a rich text node's fields under the rich text
 * field itself (`body.content.3.attrs.fields.caption` is `body.caption`). */
export const accessPath = (path: string): string => path.replace(/(\.content\.\d+)+\.attrs\.fields(?=\.)/g, "").replace(/\.\d+(?=\.|$)/g, "");
