import { t } from "#lib/i18n/t.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";

/** The fields stored at the document's top level: rows, collapsibles and unnamed tabs only
 * lay fields out, so theirs count too. */
export const topLevel = (fields: Field[]): Field[] =>
  fields.flatMap((f) =>
    f.type === "row" || f.type === "collapsible"
      ? topLevel(f.fields ?? [])
      : f.type === "tabs"
        ? (f.tabs ?? []).filter((tab) => !tab.name).flatMap((tab) => topLevel(tab.fields))
        : [f],
  );

/** The field a document's title comes from (D8): `admin.useAsTitle`, else a top-level `title`
 * or `name` text field, else the slug field. */
export function titleField(schema: Schema): string | null {
  if (schema.admin?.useAsTitle) return schema.admin.useAsTitle;
  const fields = topLevel(schema.fields);
  const text = (name: string) => fields.find((f) => f.name === name && f.type === "text");
  return (text("title") ?? text("name") ?? fields.find((f) => f.type === "slug"))?.name ?? null;
}

/** A short form of `id` for where there's no title: its end, the random part of a UUIDv7 (the
 * start is the time, the same for ids made within a minute), longer while another of `among`
 * ends the same. */
export function shortId(id: string, among: string[] = []): string {
  const hex = id.replaceAll("-", "");
  const others = among.filter((o) => o !== id).map((o) => o.replaceAll("-", ""));
  for (let n = 8; n < hex.length; n++) if (!others.some((o) => o.endsWith(hex.slice(-n)))) return hex.slice(-n);
  return id;
}

/** A document's title, or "Untitled" and its short id when it has none. */
export function titleOf(schema: Schema, doc: { id: string } & Record<string, unknown>): string {
  const field = titleField(schema);
  const value = field ? doc[field] : undefined;
  if ((typeof value === "string" && value.trim()) || typeof value === "number") return String(value);
  // A file with no title of its own goes by its filename (D18).
  if (schema.upload && typeof doc.filename === "string" && doc.filename) return doc.filename;
  return t("doc.untitled", { id: shortId(doc.id) });
}
