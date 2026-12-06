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

/** A document's title, or "Untitled" and the start of its id when it has none. */
export function titleOf(schema: Schema, doc: { id: string } & Record<string, unknown>): string {
  const field = titleField(schema);
  const value = field ? doc[field] : undefined;
  if ((typeof value === "string" && value.trim()) || typeof value === "number") return String(value);
  // A file with no title of its own goes by its filename (D18).
  if (schema.upload && typeof doc.filename === "string" && doc.filename) return doc.filename;
  return t("doc.untitled", { id: doc.id.slice(0, 8) });
}
