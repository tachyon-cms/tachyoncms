import { titleField, topLevel } from "#lib/schema/title.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { ListState } from "./query.ts";

/** Field kinds that hold one plain value, so they fit a column and sort. */
const SCALAR = new Set(["text", "textarea", "email", "url", "slug", "number", "date", "select", "radio", "boolean"]);

/** What every document has besides its fields. */
export const BUILT_INS = ["id", "createdAt", "updatedAt", "status"];

/** The top-level field called `name`, if there is one. */
export const fieldOf = (schema: Schema, name: string): Field | undefined => topLevel(schema.fields).find((f) => f.name === name);

const scalar = (f: Field | undefined) => !!f && SCALAR.has(f.type) && !f.hasMany;

/** The list's columns (D11): `admin.defaultColumns`, else the title, the first two other
 * top-level scalar fields, Status (with drafts, unless a stored field named `status` would
 * stand in for it, R28) and Updated. */
export function columnsFor(schema: Schema): string[] {
  if (schema.admin?.defaultColumns?.length) return schema.admin.defaultColumns;
  // A file with no title of its own goes by its filename.
  const title = titleField(schema) ?? (schema.upload ? "filename" : null);
  const fields = topLevel(schema.fields);
  const others = fields.filter((f) => f.name && f.name !== title && scalar(f)).slice(0, 2);
  const status = !!schema.versions?.drafts && !fields.some((f) => f.name === "status");
  return [...(title ? [title] : []), ...others.map((f) => f.name!), ...(status ? ["status"] : []), "updatedAt"];
}

/** Whether the list can sort by `column`: a top-level scalar field or one of the dates, with
 * `deletedAt` only in the Trash and `_publishAt` only on the Scheduled tab (P23). */
export const sortable = (schema: Schema, column: string, status?: ListState["status"]): boolean =>
  column === "createdAt" ||
  column === "updatedAt" ||
  (column === "deletedAt" && status === "trash") ||
  (column === "_publishAt" && status === "scheduled") ||
  scalar(fieldOf(schema, column));

/** The Scheduled tab's time columns (D11): Publishes, and Unpublishes when any row has one. */
export const scheduledColumns = (rows: Record<string, unknown>[]): ("_scheduled.publishAt" | "_scheduled.unpublishAt")[] => [
  "_scheduled.publishAt",
  ...(rows.some((r) => (r._scheduled as { unpublishAt?: string } | undefined)?.unpublishAt) ? (["_scheduled.unpublishAt"] as const) : []),
];

/** Rich text's first `max` characters as plain text, for a cell. */
export function plainText(value: unknown, max: number): string {
  const parts: string[] = [];
  const walk = (node: unknown) => {
    // Rich text stored before the JSON format is plain text already.
    if (typeof node === "string") return void parts.push(node);
    if (!node || typeof node !== "object") return;
    const n = node as { text?: unknown; content?: unknown };
    if (typeof n.text === "string") parts.push(n.text);
    // Blocks are separated by a space so their words don't run together.
    if (Array.isArray(n.content)) {
      n.content.forEach(walk);
      parts.push(" ");
    }
  };
  walk(value);
  const text = [...parts.join("").replace(/\s+/g, " ").trim()];
  return text.length > max ? `${text.slice(0, max).join("")}…` : text.join("");
}

/** A select or radio value as its option's label, else as stored. */
export function optionLabel(field: Field | undefined, v: unknown): string {
  const options = (field?.options ?? []) as (string | { label?: string; value: string })[];
  const o = options.find((o) => (typeof o === "string" ? o : o.value) === v);
  return typeof o === "object" ? (o.label ?? o.value) : String(v);
}
